//! The board's items and an issue as a lead session reads it: their sub-issues and the
//! issues they need.

use super::*;
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};

impl Tracker {
    /// Issue `n` of the tracker repository as a lead session reads it (see
    /// [`IssueDetail`]); none if there is no such issue.
    pub async fn issue_detail(&self, n: u64) -> Result<Option<IssueDetail>> {
        let (owner, name) = self.config.repo.split_once('/').unwrap_or_default();
        let query = |fields: &str| {
            format!(
                "query LeadIssue($owner: String!, $name: String!, $number: Int!) {{ repository(owner: $owner, name: $name) {{ issue(number: $number) {{ {fields} subIssues(first: {TREE_SUB_ISSUES}) {{ nodes {{ number title url state repository {{ nameWithOwner }} }} }} }} }} }}"
            )
        };
        let mut blocked_by = true;
        let mut notes = Vec::new();
        let data = self
            .ask_items(
                &query,
                json!({ "owner": owner, "name": name, "number": n }),
                &mut blocked_by,
                &mut notes,
            )
            .await?;
        let Some(v) = data.pointer("/repository/issue").filter(|v| !v.is_null()) else {
            return Ok(None);
        };
        let item = self.item(v, None, None, "Issue");
        let mut needs = self.needs(&item, v);
        let wanted: Vec<_> = needs
            .iter()
            .filter(|need| need.title.is_none())
            .map(|need| self.issue_key(need.repo.as_deref(), need.number))
            .take(NEED_LOOKUPS)
            .collect();
        if !wanted.is_empty() {
            match self.look_up(&wanted).await {
                Ok(found) => {
                    for need in &mut needs {
                        let key = self.issue_key(need.repo.as_deref(), need.number);
                        if let Some(v) = found.get(&key) {
                            need.fill(v);
                        }
                    }
                }
                Err(e) => notes.push(format!(
                    "Couldn't look up the issues \"Needs #N\" names: {e:#}"
                )),
            }
        }
        let listed: Vec<SubIssue> = v
            .pointer("/subIssues/nodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|s| {
                Some(SubIssue {
                    id: None,
                    number: s.get("number")?.as_u64()?,
                    title: text_of(s, "title").unwrap_or_default(),
                    state: state_of(s).unwrap_or_default(),
                    status: None,
                    url: text_of(s, "url"),
                    repo: self.other_repo(s),
                    labels: labels_of(s),
                    created: text_of(s, "createdAt"),
                    sub_issues: None,
                    children: Vec::new(),
                    more_children: 0,
                    more_closed: 0,
                })
            })
            .collect();
        let issue = self
            .parse_issue(&self.config.repo, v)
            .context("GitHub didn't give the issue's number")?;
        Ok(Some(IssueDetail {
            repo: self.config.repo.clone(),
            number: item.number.unwrap_or(n),
            title: item.title,
            state: state_of(v).unwrap_or_default(),
            url: issue.url.clone(),
            text: issue_text(&self.config.repo, &issue),
            labels: item.labels,
            parent: item.parent,
            sub_issues: item.sub_issues.unwrap_or_default(),
            more_sub_issues: item
                .sub_issues
                .map_or(0, |(_, total)| total.saturating_sub(listed.len() as u64)),
            listed_sub_issues: listed,
            needs,
            pull_requests: item.pull_requests,
            notes,
        }))
    }

    /// The board's items (or, without a board, the repository's open issues), each issue
    /// with its sub-issues to [`TREE_DEPTH`] levels and the issues it needs.
    pub async fn items(&self) -> Result<Items> {
        self.read_items(&ItemsRead::default()).await
    }

    /// Change the GitHub relationship, not the issue text. Resolve both numbers with
    /// this tracker's account before sending a mutation.
    pub async fn set_blocked_by(
        &self,
        number: u64,
        blocker: &NamedIssue,
        blocked: bool,
    ) -> Result<()> {
        let repo = blocker.repo().unwrap_or(&self.config.repo);
        if !crate::github::valid_repo_slug(repo) || number == 0 || blocker.number() == 0 {
            bail!("expected an issue and a blocking issue");
        }
        if repo.eq_ignore_ascii_case(&self.config.repo) && number == blocker.number() {
            bail!("an issue can't block itself");
        }
        let issues = self
            .issues_by_repo(
                [
                    (self.config.repo.as_str(), number),
                    (repo, blocker.number()),
                ]
                .into_iter(),
            )
            .await?;
        let id = &issues[self.config.repo.as_str()][&number].id;
        let blocking = &issues[repo][&blocker.number()].id;
        if id.is_empty() || blocking.is_empty() {
            bail!("GitHub didn't give both issue IDs");
        }
        let (field, input) = if blocked {
            ("addBlockedBy", "AddBlockedByInput")
        } else {
            ("removeBlockedBy", "RemoveBlockedByInput")
        };
        let change = op(
            field,
            input,
            json!({ "issueId": id, "blockingIssueId": blocking }),
        );
        self.run_ops("SetBlockedBy", vec![change])
            .await
            .pop()
            .context("GitHub didn't answer the blocked-by change")??;
        Ok(())
    }

    /// The backlog needs every open page, but not the sub-issue trees or dependencies
    /// inferred from prose. Never substitute all open issues for an unreadable board, nor
    /// a part of a board too long to read: a blocker could be on the pages left out.
    pub(crate) async fn backlog_items(&self) -> Result<Vec<Item>> {
        if self.config.project.is_some() && self.board.is_none() {
            bail!(
                "{}",
                self.board_problem
                    .as_deref()
                    .unwrap_or("can't read the board")
            );
        }
        let read = ItemsRead {
            state: Some(ItemState::Open),
            ..Default::default()
        };
        let mut cursor = Some(ItemsCursor::first(&read, self.board.is_some()));
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        let mut blocked_by = true;
        while let Some(at) = cursor {
            if !seen.insert(at.to_string()) {
                bail!("GitHub repeated a page of board items");
            }
            if seen.len() > super::cache::MAX_PAGES {
                bail!(
                    "the backlog reads at most {} open items, and {} has more",
                    super::cache::MAX_PAGES * ITEM_PAGE,
                    self.config.repo
                );
            }
            let mut page = Vec::new();
            cursor = self
                .items_page(&read, at, &mut page, &mut blocked_by, &mut Vec::new())
                .await?;
            if !blocked_by {
                bail!("{NO_BLOCKED_BY}");
            }
            for (mut item, mut issue) in page {
                // A combined plan can name another open board issue even when it
                // isn't Ready on its own. Its blockers still hold the whole plan.
                if item.repo.is_some() || item.kind != "issue" || !item.open {
                    continue;
                }
                let nodes = issue
                    .pointer("/blockedBy/nodes")
                    .and_then(Value::as_array)
                    .context("GitHub didn't return the blocked-by issues")?;
                // Board items shows at most MAX_NEEDS. Don't miss an open issue past
                // that cut, even if every one of the first page is closed.
                if nodes.len() == MAX_NEEDS {
                    let data = self
                        .api
                        .graphql(
                            "query Blockers($id: ID!) { node(id: $id) { ... on Issue { blockedBy(first: 100) { totalCount nodes { number title url state repository { nameWithOwner } } } } } }",
                            json!({ "id": item.id }),
                        )
                        .await?
                        .ok()?;
                    issue = data["node"].clone();
                }
                item.needs = self.blockers(&issue);
                if issue["blockedBy"]["totalCount"]
                    .as_u64()
                    .is_some_and(|n| n != item.needs.len() as u64)
                    || issue["blockedBy"]["nodes"]
                        .as_array()
                        .is_none_or(|nodes| nodes.len() != item.needs.len())
                {
                    bail!("GitHub didn't return all the blocked-by issues");
                }
                items.push(item);
            }
        }
        Ok(items)
    }

    /// The items `read` asks for, [`ITEM_PAGE`] to a page, up to `read.pages` pages from
    /// `read.after`, each issue with its sub-issues and the issues it needs. `next` says
    /// where the pages after them start.
    pub async fn read_items(&self, read: &ItemsRead) -> Result<Items> {
        let mut blocked_by = true;
        let mut notes = Vec::new();
        let mut found = Vec::new();
        let mut at = Some(match &read.after {
            Some(after) => ItemsCursor::parse(after)?,
            None => ItemsCursor::first(read, self.board.is_some()),
        });
        for _ in 0..read.pages {
            let Some(cursor) = at.take() else {
                break;
            };
            at = self
                .items_page(read, cursor, &mut found, &mut blocked_by, &mut notes)
                .await?;
        }
        let items = self.with_trees_and_needs(found, read, &mut notes).await;
        Ok(Items {
            items,
            notes,
            next: at.map(|cursor| cursor.to_string()),
        })
    }

    /// Reads the page of items at `cursor` into `found` (each with the issue it was read
    /// from), keeping those `read` asks for, and says where the next page starts. Where
    /// GitHub can't filter a board's items, it reads them all from the start, keeps those
    /// asked for, and `notes` say so.
    async fn items_page(
        &self,
        read: &ItemsRead,
        mut cursor: ItemsCursor,
        found: &mut Vec<(Item, Value)>,
        blocked_by: &mut bool,
        notes: &mut Vec<String>,
    ) -> Result<Option<ItemsCursor>> {
        let Some(board) = &self.board else {
            return self
                .issues_page(read, cursor, found, blocked_by, notes)
                .await;
        };
        let status = board
            .status
            .as_ref()
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "Status".into());
        let data = loop {
            let filter = cursor.phase.filter(read.since);
            let query = |fields: &str| {
                let filter = filter
                    .as_ref()
                    .map(|f| format!(", query: {}", Value::String(f.clone())))
                    .unwrap_or_default();
                format!(
                    "query Items($id: ID!, $after: String) {{ node(id: $id) {{ ... on ProjectV2 {{ items(first: {ITEM_PAGE}, after: $after{filter}) {{ pageInfo {{ hasNextPage endCursor }} nodes {{ isArchived updatedAt \
                     status: fieldValueByName(name: {}) {{ ... on ProjectV2ItemFieldSingleSelectValue {{ name }} }} \
                     agent: fieldValueByName(name: {}) {{ ... on ProjectV2ItemFieldTextValue {{ text }} }} \
                     content {{ __typename ... on Issue {{ {fields} }} ... on PullRequest {{ number title url state updatedAt repository {{ nameWithOwner }} assignees(first: 5) {{ nodes {{ login }} }} }} ... on DraftIssue {{ title updatedAt }} }} }} }} }} }} }}",
                    Value::String(status.clone()),
                    Value::String(AGENT_FIELD.into())
                )
            };
            let variables = json!({ "id": board.id, "after": cursor.after });
            match self.ask_items(&query, variables, blocked_by, notes).await {
                Err(e) if filter.is_some() && cant_filter_items(&e) => {
                    notes.push(NO_ITEM_FILTER.to_owned());
                    cursor = ItemsCursor {
                        phase: Phase::Every,
                        after: None,
                    };
                }
                reply => break reply?,
            }
        };
        let page = data.pointer("/node/items").cloned().unwrap_or_default();
        for node in page
            .get("nodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if node.get("isArchived").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let content = node.get("content").cloned().unwrap_or_default();
            let kind = content
                .get("__typename")
                .and_then(Value::as_str)
                .unwrap_or("DraftIssue")
                .to_owned();
            let mut item = self.item(
                &content,
                node.pointer("/status/name").and_then(Value::as_str),
                node.pointer("/agent/text").and_then(Value::as_str),
                &kind,
            );
            item.updated = later(
                item.updated.as_deref(),
                node.get("updatedAt").and_then(Value::as_str),
            );
            // GitHub filtered the other phases' items already.
            let asked =
                cursor.phase != Phase::Every || item.open || read.state != Some(ItemState::Open);
            if asked && read.wants(&item) {
                found.push((item, content));
            }
        }
        Ok(cursor.after_page(&page, read))
    }

    /// Reads the page of the repository's issues at `cursor` (the open ones, or in the
    /// `rest` phase the closed ones), for a tracker without a board, into `found`.
    async fn issues_page(
        &self,
        read: &ItemsRead,
        cursor: ItemsCursor,
        found: &mut Vec<(Item, Value)>,
        blocked_by: &mut bool,
        notes: &mut Vec<String>,
    ) -> Result<Option<ItemsCursor>> {
        let (owner, name) = self.config.repo.split_once('/').unwrap_or_default();
        let (label, states) = match cursor.phase {
            Phase::Rest => ("ClosedIssues", "CLOSED"),
            _ => ("OpenIssues", "OPEN"),
        };
        let (since_param, since_filter) = match read.since {
            Some(_) => (", $since: DateTime", " filterBy: { since: $since },"),
            None => ("", ""),
        };
        let query = |fields: &str| {
            format!(
                "query {label}($owner: String!, $name: String!, $after: String{since_param}) {{ repository(owner: $owner, name: $name) {{ issues(first: {ITEM_PAGE}, after: $after, states: {states},{since_filter} orderBy: {{ field: CREATED_AT, direction: ASC }}) {{ pageInfo {{ hasNextPage endCursor }} nodes {{ {fields} }} }} }} }}"
            )
        };
        let mut variables = json!({ "owner": owner, "name": name, "after": cursor.after });
        if let Some(since) = read.since {
            variables["since"] = json!(since.to_rfc3339_opts(SecondsFormat::Secs, true));
        }
        let data = self.ask_items(&query, variables, blocked_by, notes).await?;
        let page = data
            .pointer("/repository/issues")
            .cloned()
            .unwrap_or_default();
        for node in page
            .get("nodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let item = self.item(node, None, None, "Issue");
            if read.wants(&item) {
                found.push((item, node.clone()));
            }
        }
        Ok(cursor.after_page(&page, read))
    }

    /// Asks `query`, made with the fields [`Tracker::items`] reads of an issue. Those hold
    /// GitHub's blocked-by relationship until GitHub says it has none: then `blocked_by`
    /// turns false, `notes` say so, and the query is asked again without it.
    async fn ask_items(
        &self,
        query: &(dyn Fn(&str) -> String + Sync),
        variables: Value,
        blocked_by: &mut bool,
        notes: &mut Vec<String>,
    ) -> Result<Value> {
        if *blocked_by {
            let reply = self
                .api
                .graphql(&query(&item_issue(true)), variables.clone())
                .await?;
            if !lacks_blocked_by(&reply) {
                return reply.ok();
            }
            *blocked_by = false;
            notes.push(NO_BLOCKED_BY.to_owned());
        }
        self.api
            .graphql(&query(&item_issue(false)), variables)
            .await?
            .ok()
    }

    /// Issue `id`'s sub-issues and theirs, [`TREE_DEPTH`] levels down, as
    /// [`Tracker::read_items`] lists an item's (the closed ones only if `closed`): for an
    /// item read with fewer levels, when its tree is opened. Their status on the board isn't
    /// read.
    pub async fn sub_issue_tree(&self, id: &str, closed: bool) -> Result<SubIssueTree> {
        let mut notes = Vec::new();
        // How many it has, and of them closed, isn't known: every page is read until each
        // open one is.
        let root = (id.to_owned(), u64::MAX, 0);
        let fetched = self
            .sub_issue_levels(vec![root], closed, TREE_DEPTH, &mut notes)
            .await;
        let Some(&(_, total, _)) = fetched.get(id) else {
            match notes.first() {
                Some(note) => bail!("{note}"),
                None => bail!("GitHub has no issue with id {id}"),
            }
        };
        let (children, more_children, more_closed) =
            self.children(id, (0, total), 1, TREE_DEPTH, &fetched, &HashMap::new());
        Ok(SubIssueTree {
            children,
            more_children,
            more_closed,
            notes,
        })
    }

    /// `found`'s items (each with the issue it was read from) with their sub-issues, as
    /// `read` asks for them, and the issues they need. What can't be read of those leaves
    /// them out, and `notes` say why.
    async fn with_trees_and_needs(
        &self,
        mut found: Vec<(Item, Value)>,
        read: &ItemsRead,
        notes: &mut Vec<String>,
    ) -> Vec<Item> {
        let statuses: HashMap<(String, u64), String> = found
            .iter()
            .filter_map(|(item, _)| {
                Some((
                    self.issue_key(item.repo.as_deref(), item.number?),
                    item.status.clone()?,
                ))
            })
            .collect();
        let roots = found
            .iter()
            .filter(|(item, _)| item.kind == "issue")
            .filter_map(|(item, v)| {
                let (closed, total) = item.sub_issues?;
                Some((v.get("id")?.as_str()?.to_owned(), total, closed))
            })
            .collect();
        let fetched = self
            .sub_issue_levels(roots, read.closed, read.depth, notes)
            .await;
        for (item, v) in &mut found {
            if let (Some(id), Some(summary)) =
                (v.get("id").and_then(Value::as_str), item.sub_issues)
            {
                (item.children, item.more_children, item.more_closed) =
                    self.children(id, summary, 1, read.depth, &fetched, &statuses);
            }
        }

        // Titles and states of issues read already, for the needs that only name them.
        let mut known: HashMap<(String, u64), Value> = HashMap::new();
        for (item, v) in &found {
            if let Some(n) = item.number {
                known.insert(self.issue_key(item.repo.as_deref(), n), v.clone());
            }
        }
        for v in fetched.values().flat_map(|(list, _, _)| list) {
            if let Some(n) = v.get("number").and_then(Value::as_u64) {
                known.insert(self.issue_key(self.other_repo(v).as_deref(), n), v.clone());
            }
        }
        for (item, v) in &mut found {
            if item.kind == "issue" {
                item.needs = self.needs(item, v);
            }
        }
        let mut wanted = Vec::new();
        for need in found.iter_mut().flat_map(|(item, _)| &mut item.needs) {
            let key = self.issue_key(need.repo.as_deref(), need.number);
            match known.get(&key) {
                Some(v) => need.fill(v),
                None if need.title.is_none() && !wanted.contains(&key) => wanted.push(key),
                None => {}
            }
        }
        wanted.truncate(NEED_LOOKUPS);
        if !wanted.is_empty() {
            match self.look_up(&wanted).await {
                Ok(looked_up) => {
                    for need in found.iter_mut().flat_map(|(item, _)| &mut item.needs) {
                        let key = self.issue_key(need.repo.as_deref(), need.number);
                        if let Some(v) = looked_up.get(&key) {
                            need.fill(v);
                        }
                    }
                }
                Err(e) => notes.push(format!(
                    "Couldn't look up the issues \"Needs #N\" names: {e:#}"
                )),
            }
        }
        found.into_iter().map(|(item, _)| item).collect()
    }

    /// The sub-issues of the issues `roots` (`(id, how many sub-issues it has, how many of
    /// them are closed)`) and of theirs, `depth` levels down: each issue's listed
    /// sub-issues, how many it has and whether every open one is listed, by its id. Each
    /// issue's first [`TREE_SUB_ISSUES`] are read, then more until every open one is (the
    /// closed ones past the first are only counted). Unless `closed`, an issue with no open
    /// sub-issue isn't read, and a closed sub-issue is kept only while an open one is under
    /// it. At most [`TREE_LOOKUPS`] issues are read at each level, so the rest only say how
    /// many they have; what GitHub doesn't answer stops the reading, and `notes` say why.
    async fn sub_issue_levels(
        &self,
        roots: Vec<(String, u64, u64)>,
        closed: bool,
        depth: usize,
        notes: &mut Vec<String>,
    ) -> SubIssuesRead {
        let mut fetched: SubIssuesRead = HashMap::new();
        let mut level = roots;
        for _ in 0..depth {
            let mut seen = HashSet::new();
            let mut open_of = HashMap::new();
            let ids: Vec<String> = level
                .into_iter()
                .filter(|(id, total, done)| {
                    *total > 0
                        && (closed || total > done)
                        && !fetched.contains_key(id)
                        && seen.insert(id.clone())
                })
                .take(TREE_LOOKUPS)
                .map(|(id, total, closed)| {
                    open_of.insert(id.clone(), total.saturating_sub(closed));
                    id
                })
                .collect();
            let query = sub_issues_query();
            let mut next = Vec::new();
            // The issues with open sub-issues past those read, and the cursor after them.
            let mut pending: Vec<(String, String)> = Vec::new();
            let is_open = |s: &Value| state_of(s).as_deref() == Some("open");
            for batch in ids.chunks(TREE_BATCH) {
                let reply = match self.api.graphql(&query, json!({ "ids": batch })).await {
                    Ok(reply) => reply,
                    Err(e) => {
                        notes.push(format!("Couldn't read sub-issues: {e:#}"));
                        return fetched;
                    }
                };
                let Some(nodes) = reply.data.get("nodes").and_then(Value::as_array) else {
                    notes.push(format!(
                        "Couldn't read sub-issues: {}",
                        reply.error_for("nodes")
                    ));
                    return fetched;
                };
                for node in nodes {
                    let (Some(id), Some(subs)) = (
                        node.get("id").and_then(Value::as_str),
                        node.get("subIssues"),
                    ) else {
                        continue;
                    };
                    let mut list = subs
                        .get("nodes")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if !closed {
                        list.retain(|s| is_open(s) || open_below(s));
                    }
                    let total = subs
                        .get("totalCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(list.len() as u64);
                    next.extend(list.iter().filter_map(sub_issue_level));
                    let open = list.iter().filter(|s| is_open(s)).count() as u64;
                    let cursor = next_cursor(subs)
                        .filter(|_| open < open_of.get(id).copied().unwrap_or(u64::MAX));
                    fetched.insert(id.to_owned(), (list, total, cursor.is_none()));
                    if let Some(cursor) = cursor {
                        pending.push((id.to_owned(), cursor));
                    }
                }
            }
            for _ in 0..TREE_MORE_PAGES {
                if pending.is_empty() {
                    break;
                }
                let mut again = Vec::new();
                for batch in pending.chunks(TREE_BATCH) {
                    let mut variables = serde_json::Map::new();
                    for (k, (id, after)) in batch.iter().enumerate() {
                        variables.insert(format!("id{k}"), json!(id));
                        variables.insert(format!("after{k}"), json!(after));
                    }
                    let reply = match self
                        .api
                        .graphql(
                            &more_sub_issues_query(batch.len()),
                            Value::Object(variables),
                        )
                        .await
                    {
                        Ok(reply) => reply,
                        Err(e) => {
                            notes.push(format!("Couldn't read sub-issues: {e:#}"));
                            return fetched;
                        }
                    };
                    for (k, (id, _)) in batch.iter().enumerate() {
                        let alias = format!("i{k}");
                        let Some(subs) = reply.data.pointer(&format!("/{alias}/subIssues")) else {
                            notes.push(format!(
                                "Couldn't read sub-issues: {}",
                                reply.error_for(&alias)
                            ));
                            continue;
                        };
                        let Some((list, _, done)) = fetched.get_mut(id) else {
                            continue;
                        };
                        let opens: Vec<Value> = subs
                            .get("nodes")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter(|s| is_open(s))
                            .cloned()
                            .collect();
                        next.extend(opens.iter().filter_map(sub_issue_level));
                        list.extend(opens);
                        let open = list.iter().filter(|s| is_open(s)).count() as u64;
                        let cursor = next_cursor(subs)
                            .filter(|_| open < open_of.get(id).copied().unwrap_or(u64::MAX));
                        *done = cursor.is_none();
                        if let Some(cursor) = cursor {
                            again.push((id.clone(), cursor));
                        }
                    }
                }
                pending = again;
            }
            level = next;
        }
        fetched
    }

    /// The sub-issues of issue `id`, at level `depth` under an item (of at most
    /// `max_depth`), as `fetched` has them (with their status on the board, from
    /// `statuses`), how many of its `summary`'s (closed, all) it leaves out, and how many of
    /// those are known to be closed.
    fn children(
        &self,
        id: &str,
        summary: (u64, u64),
        depth: usize,
        max_depth: usize,
        fetched: &SubIssuesRead,
        statuses: &HashMap<(String, u64), String>,
    ) -> (Vec<SubIssue>, u64, u64) {
        let (closed, total) = summary;
        let Some((list, count, every_open)) = fetched.get(id).filter(|_| depth <= max_depth) else {
            return (Vec::new(), total, if closed >= total { total } else { 0 });
        };
        let subs: Vec<SubIssue> = list
            .iter()
            .map(|v| {
                let repo = self.other_repo(v);
                let number = v.get("number").and_then(Value::as_u64).unwrap_or(0);
                let id = text_of(v, "id");
                let summary = (
                    v.pointer("/subIssuesSummary/completed")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    v.pointer("/subIssuesSummary/total")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                );
                let (children, more_children, more_closed) = match &id {
                    Some(id) => self.children(id, summary, depth + 1, max_depth, fetched, statuses),
                    None => (Vec::new(), summary.1, 0),
                };
                SubIssue {
                    id,
                    number,
                    title: text_of(v, "title").unwrap_or_default(),
                    state: state_of(v).unwrap_or_default(),
                    status: statuses
                        .get(&self.issue_key(repo.as_deref(), number))
                        .cloned(),
                    url: text_of(v, "url"),
                    repo,
                    labels: labels_of(v),
                    created: text_of(v, "createdAt"),
                    sub_issues: (summary.1 > 0).then_some(summary),
                    children,
                    more_children,
                    more_closed,
                }
            })
            .collect();
        let more = count.saturating_sub(subs.len() as u64);
        (subs, more, if *every_open { more } else { 0 })
    }

    /// What issue `item`, read as `v`, needs: the issues GitHub says block it, then those
    /// "Needs #N" names in its body, each once and not itself, at most [`MAX_NEEDS`].
    fn needs(&self, item: &Item, v: &Value) -> Vec<Need> {
        let own = item.repo.as_deref().unwrap_or(&self.config.repo);
        let mut needs: Vec<Need> = Vec::new();
        let mut add = |need: Need| {
            let key = self.issue_key(need.repo.as_deref(), need.number);
            let itself = item
                .number
                .is_some_and(|n| key == self.issue_key(item.repo.as_deref(), n));
            if !itself
                && !needs
                    .iter()
                    .any(|n| self.issue_key(n.repo.as_deref(), n.number) == key)
            {
                needs.push(need);
            }
        };
        for need in self.blockers(v) {
            add(need);
        }
        let body = v.get("body").and_then(Value::as_str).unwrap_or_default();
        for (repo, number) in needs_in(body) {
            let repo = repo.unwrap_or_else(|| own.to_owned());
            let repo = (!repo.eq_ignore_ascii_case(&self.config.repo)).then_some(repo);
            add(Need::new(number, repo, "body"));
        }
        needs.truncate(MAX_NEEDS);
        needs
    }

    fn blockers(&self, v: &Value) -> Vec<Need> {
        v.pointer("/blockedBy/nodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|b| {
                let mut need =
                    Need::new(b.get("number")?.as_u64()?, self.other_repo(b), "blocked_by");
                need.fill(b);
                Some(need)
            })
            .collect()
    }

    /// The issues and pull requests `wanted` (`(repository, number)`, as
    /// [`Tracker::issue_key`] makes them) that GitHub has: their title, state and URL.
    async fn look_up(&self, wanted: &[(String, u64)]) -> Result<HashMap<(String, u64), Value>> {
        let mut repos: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
        for (repo, n) in wanted {
            repos.entry(repo.as_str()).or_default().push(*n);
        }
        let fields = "title state url";
        let query = format!(
            "query Needs {{ {} }}",
            repos
                .iter()
                .enumerate()
                .map(|(i, (repo, numbers))| {
                    let (owner, name) = repo.split_once('/').unwrap_or_default();
                    format!(
                        "r{i}: repository(owner: {}, name: {}) {{ {} }}",
                        Value::String(owner.to_owned()),
                        Value::String(name.to_owned()),
                        numbers
                            .iter()
                            .map(|n| format!(
                                "n{n}: issueOrPullRequest(number: {n}) {{ ... on Issue {{ {fields} }} ... on PullRequest {{ {fields} }} }}"
                            ))
                            .collect::<Vec<_>>()
                            .join(" ")
                    )
                })
                .collect::<Vec<_>>()
                .join(" ")
        );
        let reply = self.api.graphql(&query, json!({})).await?;
        // GitHub answers what it can: an issue it has not is null, with an error.
        if !reply.data.is_object() {
            bail!("{}", reply.error_for("r0"));
        }
        let mut found = HashMap::new();
        for (i, (repo, numbers)) in repos.iter().enumerate() {
            for n in numbers {
                if let Some(v) = reply
                    .data
                    .pointer(&format!("/r{i}/n{n}"))
                    .filter(|v| v.is_object())
                {
                    found.insert(((*repo).to_owned(), *n), v.clone());
                }
            }
        }
        Ok(found)
    }

    /// An issue's repository (the tracker's, if `repo` is none) and number, as a key.
    fn issue_key(&self, repo: Option<&str>, number: u64) -> (String, u64) {
        (
            repo.unwrap_or(&self.config.repo).to_ascii_lowercase(),
            number,
        )
    }

    /// The repository of issue `v`, when it isn't the tracker's.
    fn other_repo(&self, v: &Value) -> Option<String> {
        v.pointer("/repository/nameWithOwner")
            .and_then(Value::as_str)
            .filter(|r| !r.eq_ignore_ascii_case(&self.config.repo))
            .map(str::to_owned)
    }

    fn item(&self, v: &Value, status: Option<&str>, agent: Option<&str>, kind: &str) -> Item {
        let repo = self.other_repo(v);
        Item {
            kind: match kind {
                "Issue" => "issue",
                "PullRequest" => "pull_request",
                _ => "draft",
            },
            id: text_of(v, "id"),
            number: v.get("number").and_then(Value::as_u64),
            title: v
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            url: v.get("url").and_then(Value::as_str).map(str::to_owned),
            open: !matches!(
                v.get("state").and_then(Value::as_str),
                Some("CLOSED" | "MERGED")
            ),
            repo,
            status: status.map(str::to_owned),
            agent: agent.filter(|a| !a.is_empty()).map(str::to_owned),
            assignees: v
                .pointer("/assignees/nodes")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|n| n.get("login").and_then(Value::as_str))
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            parent: v.pointer("/parent/number").and_then(Value::as_u64),
            sub_issues: v
                .pointer("/subIssuesSummary/total")
                .and_then(Value::as_u64)
                .filter(|t| *t > 0)
                .map(|total| {
                    (
                        v.pointer("/subIssuesSummary/completed")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                        total,
                    )
                }),
            pull_requests: v
                .pointer("/closedByPullRequestsReferences/nodes")
                .and_then(Value::as_array)
                .map(|p| {
                    p.iter()
                        .filter_map(|n| n.get("number").and_then(Value::as_u64))
                        .collect()
                })
                .unwrap_or_default(),
            has_open_pull: v
                .pointer("/closedByPullRequestsReferences/nodes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|pr| pr["state"] == "OPEN"),
            labels: labels_of(v),
            children: Vec::new(),
            more_children: 0,
            more_closed: 0,
            needs: Vec::new(),
            created: text_of(v, "createdAt"),
            updated: text_of(v, "updatedAt"),
        }
    }
}

const ITEM_ISSUE: &str = "id number title url state createdAt updatedAt body repository { nameWithOwner } assignees(first: 5) { nodes { login } } parent { number } subIssuesSummary { total completed } closedByPullRequestsReferences(first: 5) { nodes { number state } } labels(first: 20) { nodes { name } }";

/// The fields [`Tracker::items`] reads of an issue: with GitHub's blocked-by relationship
/// (`blocked_by`), or without it where GitHub has none.
fn item_issue(blocked_by: bool) -> String {
    if blocked_by {
        format!(
            "{ITEM_ISSUE} blockedBy(first: {MAX_NEEDS}) {{ nodes {{ number title url state repository {{ nameWithOwner }} }} }}"
        )
    } else {
        ITEM_ISSUE.to_owned()
    }
}

/// Whether GitHub answered that its issues have no blocked-by relationship (GitHub
/// Enterprise Server before issue dependencies).
fn lacks_blocked_by(reply: &Reply) -> bool {
    reply
        .errors
        .iter()
        .any(|e| e.message.contains("'blockedBy'") && e.message.contains("doesn't exist"))
}

/// What [`Tracker::items`] says, once, when GitHub has no blocked-by relationship.
const NO_BLOCKED_BY: &str = "This GitHub has no blocked-by relationship between issues, so \
                             what an item needs comes only from \"Needs #N\" in its text";

/// What [`Tracker::read_items`] says, once, when GitHub can't filter a board's items.
const NO_ITEM_FILTER: &str = "This GitHub can't filter a board's items, so every page of \
                              them was read";

/// Whether GitHub answered that a board's items take no filter (`query`).
fn cant_filter_items(e: &anyhow::Error) -> bool {
    let said = e.to_string();
    said.contains("argument 'query'") && said.contains("doesn't accept")
}

/// How many items [`Tracker::read_items`] reads a page.
const ITEM_PAGE: usize = 100;
/// How many pages of items [`Tracker::items`] reads.
const ITEM_PAGES: usize = 10;

/// Which items [`Tracker::read_items`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemState {
    /// The open ones.
    Open,
    /// The open ones first, then the rest: closed and merged (without a board, the closed
    /// issues).
    All,
}

/// What [`Tracker::read_items`] reads. The default is what [`Tracker::items`] lists: a
/// board's every item (without a board, the open issues), with their sub-issues
/// [`TREE_DEPTH`] levels down, closed ones too, in at most [`ITEM_PAGES`] pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemsRead {
    /// Which items; none for the default's.
    pub state: Option<ItemState>,
    /// Whether closed sub-issues are read. Without them, an issue with no open sub-issue
    /// isn't read, and a closed sub-issue is listed only while an open one is under it; the
    /// others are counted (`more_children`, `more_closed`).
    pub closed: bool,
    /// How many levels of sub-issues are read under an item, 1 to [`TREE_DEPTH`].
    pub depth: usize,
    /// Only the items changed since then, on GitHub or on the board.
    pub since: Option<DateTime<Utc>>,
    /// Where to start: an earlier read's `next`, asked with the same `state` and `since`.
    pub after: Option<String>,
    /// How many pages to read at most.
    pub pages: usize,
}

impl Default for ItemsRead {
    fn default() -> Self {
        ItemsRead {
            state: None,
            closed: true,
            depth: TREE_DEPTH,
            since: None,
            after: None,
            pages: ITEM_PAGES,
        }
    }
}

impl ItemsRead {
    /// Whether it reads `item`, by when it changed.
    fn wants(&self, item: &Item) -> bool {
        match (self.since, item.updated.as_deref().and_then(time_of)) {
            (Some(since), Some(updated)) => updated >= since,
            _ => true,
        }
    }
}

/// The part of the items [`Tracker::read_items`] is reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// The open items.
    Open,
    /// The rest, after the open ones.
    Rest,
    /// Every item of the board.
    All,
    /// Every item of the board, as GitHub gives them unfiltered: it can't filter them.
    Every,
}

impl Phase {
    const EACH: [Phase; 4] = [Phase::Open, Phase::Rest, Phase::All, Phase::Every];

    fn name(self) -> &'static str {
        match self {
            Phase::Open => "open",
            Phase::Rest => "rest",
            Phase::All => "all",
            Phase::Every => "every",
        }
    }

    /// The filter GitHub reads a board's items with in this phase, for those changed since
    /// `since`; none for every item. GitHub's filter takes a day, so it starts the day
    /// before and [`ItemsRead::wants`] keeps those after the time.
    fn filter(self, since: Option<DateTime<Utc>>) -> Option<String> {
        let state = match self {
            Phase::Open => Some("is:open".to_owned()),
            Phase::Rest => Some("-is:open".to_owned()),
            Phase::All => None,
            Phase::Every => return None,
        };
        let since =
            since.map(|t| format!("updated:>={}", (t - TimeDelta::days(1)).format("%Y-%m-%d")));
        let filter: Vec<String> = state.into_iter().chain(since).collect();
        (!filter.is_empty()).then(|| filter.join(" "))
    }
}

/// Where [`Tracker::read_items`] goes on: its phase and GitHub's cursor in it (none for
/// its first page). As text, `<phase>:<cursor>`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ItemsCursor {
    phase: Phase,
    after: Option<String>,
}

impl ItemsCursor {
    /// Where reading `read` starts, on a board or not.
    fn first(read: &ItemsRead, board: bool) -> Self {
        let phase = if board && read.state.is_none() {
            Phase::All
        } else {
            Phase::Open
        };
        ItemsCursor { phase, after: None }
    }

    fn parse(text: &str) -> Result<Self> {
        let not_one = || format!("{text:?} isn't where a read of the items stopped");
        let (name, after) = text.split_once(':').with_context(not_one)?;
        let phase = Phase::EACH
            .into_iter()
            .find(|p| p.name() == name)
            .with_context(not_one)?;
        Ok(ItemsCursor {
            phase,
            after: (!after.is_empty()).then(|| after.to_owned()),
        })
    }

    /// Where reading `read` goes on after `page` (as GitHub gave it): its next page, else
    /// the next phase's first, else nowhere.
    fn after_page(&self, page: &Value, read: &ItemsRead) -> Option<Self> {
        if let Some(after) = next_cursor(page) {
            return Some(ItemsCursor {
                phase: self.phase,
                after: Some(after),
            });
        }
        (self.phase == Phase::Open && read.state == Some(ItemState::All)).then_some(ItemsCursor {
            phase: Phase::Rest,
            after: None,
        })
    }
}

impl std::fmt::Display for ItemsCursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}:{}",
            self.phase.name(),
            self.after.as_deref().unwrap_or_default()
        )
    }
}

/// Time `text` (RFC 3339), if it is one.
fn time_of(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

/// The later of times `a` and `b` (RFC 3339), as GitHub gave it.
fn later(a: Option<&str>, b: Option<&str>) -> Option<String> {
    [a, b]
        .into_iter()
        .flatten()
        .filter_map(|text| Some((time_of(text)?, text)))
        .max_by_key(|(at, _)| *at)
        .map(|(_, text)| text.to_owned())
}

/// Whether issue `s` has open sub-issues, by its sub-issue summary.
fn open_below(s: &Value) -> bool {
    let count = |key: &str| {
        s.pointer(&format!("/subIssuesSummary/{key}"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    count("total") > count("completed")
}

/// How many levels of sub-issues [`Tracker::items`] lists under an item.
pub const TREE_DEPTH: usize = 3;
/// What [`Tracker::sub_issue_levels`] read, by issue id: its listed sub-issues, how many it
/// has, and whether every open one is listed.
type SubIssuesRead = HashMap<String, (Vec<Value>, u64, bool)>;
/// How many sub-issues of an issue it reads at a time: the first ones, then more until
/// every open one is read (the closed ones past the first it counts).
const TREE_SUB_ISSUES: usize = 50;
/// The most pages of an issue's sub-issues it reads after the first (GitHub keeps
/// [`MAX_SUB_ISSUES`] an issue).
const TREE_MORE_PAGES: usize = MAX_SUB_ISSUES as usize / TREE_SUB_ISSUES;
/// How many issues' sub-issues it reads at each level (the rest it counts).
const TREE_LOOKUPS: usize = 200;
/// How many issues' sub-issues one query reads.
const TREE_BATCH: usize = 50;
/// How many issues an item needs that it lists.
const MAX_NEEDS: usize = 20;
/// How many issues that only "Needs #N" names it looks up.
const NEED_LOOKUPS: usize = 100;

/// What [`sub_issues_query`] and [`more_sub_issues_query`] read of a page of sub-issues.
const SUB_ISSUE_PAGE: &str = "{ totalCount pageInfo { hasNextPage endCursor } nodes { id number title url state createdAt repository { nameWithOwner } subIssuesSummary { total completed } labels(first: 20) { nodes { name } } } }";

/// The query for issues' sub-issues, by the issues' ids.
fn sub_issues_query() -> String {
    format!(
        "query SubIssues($ids: [ID!]!) {{ nodes(ids: $ids) {{ ... on Issue {{ id subIssues(first: {TREE_SUB_ISSUES}) {SUB_ISSUE_PAGE} }} }} }}"
    )
}

/// The query for the next page of `count` issues' sub-issues: issue `$idK`'s after its
/// cursor `$afterK`, as `iK`.
fn more_sub_issues_query(count: usize) -> String {
    let params: Vec<String> = (0..count)
        .map(|k| format!("$id{k}: ID!, $after{k}: String!"))
        .collect();
    let fields: Vec<String> = (0..count)
        .map(|k| {
            format!(
                "i{k}: node(id: $id{k}) {{ ... on Issue {{ subIssues(first: {TREE_SUB_ISSUES}, after: $after{k}) {SUB_ISSUE_PAGE} }} }}"
            )
        })
        .collect();
    format!(
        "query MoreSubIssues({}) {{ {} }}",
        params.join(", "),
        fields.join(" ")
    )
}

/// The issue at the next level of [`Tracker::sub_issue_levels`] that sub-issue `s` is:
/// its id, how many sub-issues it has and how many of them are closed.
fn sub_issue_level(s: &Value) -> Option<(String, u64, u64)> {
    Some((
        s.get("id")?.as_str()?.to_owned(),
        s.pointer("/subIssuesSummary/total")?.as_u64()?,
        s.pointer("/subIssuesSummary/completed")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    ))
}

/// The cursor after page `subs` of an issue's sub-issues, if GitHub has more.
fn next_cursor(subs: &Value) -> Option<String> {
    if subs.pointer("/pageInfo/hasNextPage") != Some(&Value::Bool(true)) {
        return None;
    }
    subs.pointer("/pageInfo/endCursor")?
        .as_str()
        .map(str::to_owned)
}

/// The names of the labels of issue `v`, as GitHub lists them.
fn labels_of(v: &Value) -> Vec<String> {
    v.pointer("/labels/nodes")
        .and_then(Value::as_array)
        .map(|l| {
            l.iter()
                .filter_map(|n| n.get("name").and_then(Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn text_of(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// An issue's or pull request's state, as `open`, `closed` or `merged`.
fn state_of(v: &Value) -> Option<String> {
    v.get("state")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
}

/// The issues "Needs #N" or "Needs owner/repo#N" names in `body`, in order: the
/// repository when it names one, and the number. "Needs" may take a colon and a list
/// ("Needs: #3, #4 and acme/lib#5"), in any case; code doesn't count.
fn needs_in(body: &str) -> Vec<(Option<String>, u64)> {
    let mut found = Vec::new();
    let mut fence: Option<&str> = None;
    for line in body.lines() {
        let trimmed = line.trim_start();
        if let Some(mark) = fence {
            if trimmed.starts_with(mark) {
                fence = None;
            }
            continue;
        }
        if let Some(mark) = ["```", "~~~"].into_iter().find(|m| trimmed.starts_with(m)) {
            fence = Some(mark);
            continue;
        }
        // Inline code is left out.
        let text = line.split('`').step_by(2).collect::<Vec<_>>().join(" ");
        let lower = text.to_ascii_lowercase();
        let mut from = 0;
        while let Some(at) = lower[from..].find("needs") {
            let start = from + at;
            from = start + "needs".len();
            let word = !lower[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
            let mut rest = &text[from..];
            if !word || !rest.starts_with([':', ' ', '\t']) {
                continue;
            }
            rest = rest.strip_prefix(':').unwrap_or(rest);
            while let Some((reference, after)) = issue_ref(rest.trim_start()) {
                found.push(reference);
                let next = after.trim_start();
                let next = next.strip_prefix(',').map_or(next, str::trim_start);
                rest = match next.get(..4) {
                    Some(and) if and.eq_ignore_ascii_case("and ") => &next[4..],
                    _ => next.strip_prefix("& ").unwrap_or(next),
                };
            }
        }
    }
    found
}

/// The issue reference `#N` or `owner/repo#N` that `s` starts with, and what follows it.
fn issue_ref(s: &str) -> Option<((Option<String>, u64), &str)> {
    let (repo, rest) = match s.strip_prefix('#') {
        Some(rest) => (None, rest),
        None => {
            let end = s.find(|c: char| c.is_whitespace() || c == '#')?;
            let slug = &s[..end];
            let rest = s[end..].strip_prefix('#')?;
            if !crate::github::valid_repo_slug(slug) {
                return None;
            }
            (Some(slug.to_owned()), rest)
        }
    };
    let digits = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let number: u64 = rest[..digits].parse().ok()?;
    let after = &rest[digits..];
    if number == 0 || after.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some(((repo, number), after))
}

/// An issue as a lead session reads it (see [`Tracker::issue_detail`]): its title, state,
/// text (as a step reads it: redacted and cut), labels, parent, sub-issues and the issues it
/// needs, with notes on what couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IssueDetail {
    pub repo: String,
    pub number: u64,
    pub title: String,
    /// `open` or `closed`.
    pub state: String,
    pub url: String,
    pub text: String,
    pub labels: Vec<String>,
    pub parent: Option<u64>,
    /// Its sub-issues: (closed, all).
    pub sub_issues: (u64, u64),
    pub listed_sub_issues: Vec<SubIssue>,
    /// How many of its sub-issues `listed_sub_issues` leaves out.
    pub more_sub_issues: u64,
    pub needs: Vec<Need>,
    /// Pull requests that close it.
    pub pull_requests: Vec<u64>,
    pub notes: Vec<String>,
}

/// An item on the board (or an open issue, without a board).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Item {
    /// `issue`, `pull_request` or `draft`.
    pub kind: &'static str,
    /// An issue's GitHub id, which [`Tracker::sub_issue_tree`] reads its tree by.
    pub id: Option<String>,
    pub number: Option<u64>,
    pub title: String,
    pub url: Option<String>,
    pub open: bool,
    /// Its repository, when it isn't the tracker's.
    pub repo: Option<String>,
    pub status: Option<String>,
    pub agent: Option<String>,
    pub assignees: Vec<String>,
    pub parent: Option<u64>,
    /// Closed and all of its sub-issues.
    pub sub_issues: Option<(u64, u64)>,
    /// Pull requests that close it.
    pub pull_requests: Vec<u64>,
    /// An open pull request closes this issue, even if another boss opened it.
    #[serde(skip)]
    pub has_open_pull: bool,
    /// Its labels (an issue's), so a plan for it can take its kind.
    pub labels: Vec<String>,
    /// An issue's sub-issues, as many levels down as it was read with ([`TREE_DEPTH`]).
    pub children: Vec<SubIssue>,
    /// How many of its sub-issues `children` leaves out.
    pub more_children: u64,
    /// How many of those it left out are closed: all of them once every open one is read
    /// (the closed ones past an issue's first [`TREE_SUB_ISSUES`] are only counted).
    pub more_closed: u64,
    /// The issues an issue needs done first.
    pub needs: Vec<Need>,
    /// When an issue was opened (RFC 3339), when GitHub said: how long it has waited.
    pub created: Option<String>,
    /// When it last changed, on GitHub or on the board (RFC 3339), when GitHub said.
    pub updated: Option<String>,
}

/// What [`Tracker::items`] found, and what it couldn't read (each said once).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Items {
    pub items: Vec<Item>,
    pub notes: Vec<String>,
    /// Where the items after them start ([`ItemsRead::after`]); none after the last.
    pub next: Option<String>,
}

/// An issue's sub-issue tree, as [`Tracker::sub_issue_tree`] reads it: its sub-issues,
/// how many of them it leaves out and how many of those are closed (as an [`Item`]'s), and
/// what it couldn't read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SubIssueTree {
    pub children: Vec<SubIssue>,
    pub more_children: u64,
    pub more_closed: u64,
    pub notes: Vec<String>,
}

/// A sub-issue under an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SubIssue {
    /// Its GitHub id, when it was read with it.
    pub id: Option<String>,
    pub number: u64,
    pub title: String,
    /// `open` or `closed`.
    pub state: String,
    /// Its status on the board, when it is on it.
    pub status: Option<String>,
    pub url: Option<String>,
    /// Its repository, when it isn't the tracker's.
    pub repo: Option<String>,
    /// Its labels, so Board items can show and order it by them.
    pub labels: Vec<String>,
    /// When it was opened (RFC 3339), when GitHub said.
    pub created: Option<String>,
    /// Closed and all of its own sub-issues, when it has any and GitHub said.
    pub sub_issues: Option<(u64, u64)>,
    /// Its own sub-issues (none below the third level).
    pub children: Vec<SubIssue>,
    /// How many of its sub-issues `children` leaves out.
    pub more_children: u64,
    /// How many of those it left out are closed (as [`Item::more_closed`]).
    pub more_closed: u64,
}

/// An issue (or pull request) an item needs done first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Need {
    pub number: u64,
    /// Its repository, when it isn't the tracker's.
    pub repo: Option<String>,
    /// `blocked_by` (GitHub's relationship) or `body` ("Needs #N" in the item's text).
    pub source: std::borrow::Cow<'static, str>,
    /// Its title, state (`open`, `closed` or `merged`) and URL, when GitHub gave them.
    pub title: Option<String>,
    pub state: Option<String>,
    pub url: Option<String>,
}

impl Need {
    fn new(number: u64, repo: Option<String>, source: &'static str) -> Self {
        Need {
            number,
            repo,
            source: source.into(),
            title: None,
            state: None,
            url: None,
        }
    }

    /// Takes its title, state and URL from `v`, as GitHub answered for it.
    fn fill(&mut self, v: &Value) {
        self.title = text_of(v, "title").or_else(|| self.title.take());
        self.state = state_of(v).or_else(|| self.state.take());
        self.url = text_of(v, "url").or_else(|| self.url.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backlog::{
        Action, Backlogs, Order, Outcome, ReadyPlan, Settings, Wait as BacklogWait,
    };
    use crate::plan::waits::Running;
    use crate::tracker::testing::{Fake, config};
    use std::sync::Mutex;

    /// A board item (or an open issue) says its labels, so a plan for it can take its kind.
    #[tokio::test]
    async fn board_items_say_their_labels() {
        let tracker = Tracker::connect(Fake::with(&[]), config()).await.unwrap();
        let issue = json!({ "number": 7, "title": "Crash on start", "state": "OPEN",
                            "labels": { "nodes": [{ "name": "bug" }, { "name": "p1" }] } });
        assert_eq!(
            tracker.item(&issue, None, None, "Issue").labels,
            ["bug", "p1"]
        );
        let draft = json!({ "title": "An idea" });
        assert!(
            tracker
                .item(&draft, None, None, "DraftIssue")
                .labels
                .is_empty()
        );
    }

    /// GitHub answering with canned replies: `answer` gets each query's name, text and
    /// variables and gives the whole reply (`data` and `errors`). [`Fake`] answers those
    /// that open the tracker.
    struct Canned<F> {
        answer: F,
        /// Each query asked: its name, text and variables.
        asked: Mutex<Vec<(String, String, Value)>>,
    }

    #[async_trait]
    impl<F> Api for Canned<F>
    where
        F: Fn(&str, &str, &Value) -> Value + Send + Sync,
    {
        async fn graphql(&self, query: &str, variables: Value) -> Result<Reply> {
            let name = query
                .split(['(', '{'])
                .next()
                .unwrap()
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_owned();
            self.asked
                .lock()
                .unwrap()
                .push((name.clone(), query.to_owned(), variables.clone()));
            if matches!(name.as_str(), "Repo" | "Board" | "AgentField") {
                return Fake::default().graphql(query, variables).await;
            }
            Ok(Reply::from_value((self.answer)(&name, query, &variables)))
        }
    }

    impl<F> Canned<F> {
        /// The queries named `name` that were asked: their text and variables.
        fn asked(&self, name: &str) -> Vec<(String, Value)> {
            self.asked
                .lock()
                .unwrap()
                .iter()
                .filter(|(n, _, _)| n == name)
                .map(|(_, q, v)| (q.clone(), v.clone()))
                .collect()
        }
    }

    /// A tracker of acme/app, with alice's board 4 if `board`, on GitHub answering `answer`.
    async fn canned<F>(board: bool, answer: F) -> (Arc<Canned<F>>, Tracker)
    where
        F: Fn(&str, &str, &Value) -> Value + Send + Sync + 'static,
    {
        let api = Arc::new(Canned {
            answer,
            asked: Mutex::new(Vec::new()),
        });
        let mut config = config();
        if !board {
            config.project = None;
        }
        let tracker = Tracker::connect(api.clone(), config).await.unwrap();
        (api, tracker)
    }

    /// Issue `repo#number` as GitHub answers it, with `subs` sub-issues and text `body`.
    fn gh_issue(repo: &str, number: u64, open: bool, subs: u64, body: &str) -> Value {
        json!({ "__typename": "Issue", "id": format!("I-{repo}-{number}"), "number": number,
            "title": format!("Issue {number}"), "body": body,
            "url": format!("https://github.com/{repo}/issues/{number}"),
            "state": if open { "OPEN" } else { "CLOSED" }, "repository": { "nameWithOwner": repo },
            "subIssuesSummary": { "total": subs, "completed": 0 } })
    }

    /// Issue `v` (as [`gh_issue`] gives it) with `closed` of its sub-issues closed.
    fn with_closed(mut v: Value, closed: u64) -> Value {
        v["subIssuesSummary"]["completed"] = json!(closed);
        v
    }

    /// A page of the board's items, each with its status.
    fn board_page(items: Vec<(Option<&str>, Value)>, next: Option<&str>) -> Value {
        let nodes: Vec<Value> = items
            .into_iter()
            .map(|(status, content)| {
                json!({ "isArchived": false, "status": status.map(|s| json!({ "name": s })),
                    "agent": null, "content": content })
            })
            .collect();
        json!({ "data": { "node": { "items": {
            "pageInfo": { "hasNextPage": next.is_some(), "endCursor": next }, "nodes": nodes } } } })
    }

    fn ready(number: u64) -> Value {
        let mut issue = gh_issue("acme/app", number, true, 0, "");
        issue["blockedBy"] = json!({ "nodes": [] });
        issue
    }

    async fn backlog_board(numbers: &[u64]) -> Tracker {
        let items: Vec<_> = numbers.iter().map(|&n| (Some("Ready"), ready(n))).collect();
        canned(true, move |name, _, _| {
            assert_eq!(name, "Items");
            board_page(items.clone(), None)
        })
        .await
        .1
    }

    #[tokio::test]
    async fn backlog_refuses_invalid_set_sizes_and_keeps_repositories_separate() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let mut config = backlog_board(&[1]).await.config;
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.set_size, 5);
        for size in [1, 10, 0, 11] {
            let valid = matches!(size, 1 | 10);
            let parsed = serde_json::from_value::<Settings>(json!({ "set_size": size }));
            assert_eq!(parsed.is_ok(), valid);
            let result = Backlogs::update(&profile, &config, |run| {
                run.settings.set_size = size;
                Ok(())
            });
            assert_eq!(result.is_ok(), valid);
        }
        config.repo = "acme/other".into();
        Backlogs::update(&profile, &config, |run| {
            run.settings.enabled = true;
            Ok(())
        })
        .unwrap();
        let saved = Backlogs::load(&profile).unwrap();
        assert!(saved.get(&config).unwrap().settings.enabled);
        config.repo = "Acme/App".into();
        let app = saved.get(&config).unwrap();
        assert!(!app.settings.enabled);
        assert_eq!(app.settings.set_size, 10);
        config.host = "git.example.org".into();
        assert!(saved.get(&config).is_none());
    }

    #[tokio::test]
    async fn backlog_orders_ready_items_across_pages_and_promotes_next_once() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let (_, tracker) = canned(true, |name, _, vars| {
            assert_eq!(name, "Items");
            let labeled = |n, day, labels: &[&str]| {
                let mut issue = ready(n);
                issue["createdAt"] = json!(format!("2026-02-{day:02}T00:00:00Z"));
                issue["labels"] = json!({ "nodes": labels.iter().map(|name| json!({ "name": name })).collect::<Vec<_>>() });
                (Some("Ready"), issue)
            };
            if vars["after"].is_null() {
                board_page(vec![
                    labeled(11, 5, &["P1", "Sev4", "bug"]),
                    labeled(12, 4, &["p0", "enhancement"]),
                    (Some("Todo"), ready(17)),
                    (Some("Ready"), gh_issue("acme/other", 12, true, 0, "")),
                    (Some("Ready"), ready(18)),
                ], Some("more"))
            } else {
                assert_eq!(vars["after"], "more");
                board_page(vec![
                    labeled(13, 1, &["Sev-1", "documentation"]),
                    labeled(14, 2, &["P1", "Sev 2", "enhancement"]),
                    labeled(15, 3, &["bug"]),
                    labeled(16, 6, &[]),
                ], None)
            }
        }).await;
        let running = [Running {
            repo: Some("acme/app".into()),
            issues: vec![NamedIssue::Local(18)],
            ..Default::default()
        }];
        for (order, expected) in [
            (Order::Priority, [12, 14, 11, 13, 15]),
            (Order::Severity, [13, 14, 11, 15, 12]),
            (Order::Kind, [15, 11, 14, 12, 13]),
            (Order::Age, [13, 14, 15, 12, 11]),
            (Order::Manual, [11, 12, 13, 14, 15]),
        ] {
            Backlogs::update(&profile, &tracker.config, |run| {
                run.settings = Settings {
                    enabled: true,
                    order,
                    manual: vec![11, 12],
                    grace_secs: 0,
                    ..Default::default()
                };
                Ok(())
            })
            .unwrap();
            let status = tracker
                .backlog_status(&profile, &running, 100)
                .await
                .unwrap();
            assert_eq!(
                status.next.iter().map(|i| i.number).collect::<Vec<_>>(),
                expected
            );
            assert_eq!(status.waiting.len(), 1);
            assert_eq!(status.waiting[0].number, 16);
            assert_eq!(status.waiting[0].reason, BacklogWait::Set);
        }
        Backlogs::update(&profile, &tracker.config, |run| {
            run.settings.next = vec![17, 16, 15, 16, 18];
            Ok(())
        })
        .unwrap();
        let status = tracker
            .backlog_status(&profile, &running, 100)
            .await
            .unwrap();
        assert_eq!(
            status.next.iter().map(|i| i.number).collect::<Vec<_>>(),
            [16, 15, 11, 12, 13]
        );
    }

    #[tokio::test]
    async fn backlog_waits_only_for_github_blockers_and_changes_them_by_issue_id() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let blocked = Mutex::new(false);
        let (_, mut tracker) = canned(true, move |name, query, vars| match name {
            "Issues" => {
                let issue = match vars["name"].as_str().unwrap() {
                    "app" => gh_issue("acme/app", 7, true, 0, ""),
                    "lib" => gh_issue("acme/lib", 7, true, 0, ""),
                    other => panic!("{other}"),
                };
                json!({ "data": { "repository": { "n7": issue } } })
            }
            "SetBlockedBy" => {
                let mut linked = blocked.lock().unwrap();
                let field = if *linked {
                    "removeBlockedBy"
                } else {
                    "addBlockedBy"
                };
                assert!(query.contains(&format!("{field}(input: $m0)")));
                assert_eq!(
                    vars["m0"],
                    json!({ "issueId": "I-acme/app-7", "blockingIssueId": "I-acme/lib-7" })
                );
                *linked = !*linked;
                json!({ "data": { "m0": { "clientMutationId": null } } })
            }
            "Items" => {
                assert!(query.contains("blockedBy("));
                let mut issue = gh_issue("acme/app", 7, true, 0, "Needs #20");
                let mut needs = vec![gh_issue("acme/app", 8, false, 0, "")];
                if *blocked.lock().unwrap() {
                    needs.push(gh_issue("acme/lib", 7, true, 0, ""));
                    needs.push(gh_issue("acme/app", 9, true, 0, ""));
                }
                issue["blockedBy"] = json!({ "nodes": needs });
                board_page(
                    vec![(Some("Ready"), issue), (Some("Ready"), ready(10))],
                    None,
                )
            }
            other => panic!("{other}"),
        })
        .await;
        // Don't schedule refreshes of another test's global item cache on this runtime.
        tracker.config.host = "backlog.example.org".into();
        Backlogs::update(&profile, &tracker.config, |run| {
            run.settings.enabled = true;
            run.settings.next = vec![7];
            run.settings.set_size = 1;
            Ok(())
        })
        .unwrap();
        let blocker = NamedIssue::parse("acme/lib#7").unwrap();
        tracker.set_blocked_by(7, &blocker, true).await.unwrap();
        let status = tracker.backlog_status(&profile, &[], 100).await.unwrap();
        let BacklogWait::BlockedBy { issues } = &status.waiting[0].reason else {
            panic!("{status:?}")
        };
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].repo.as_deref(), Some("acme/lib"));
        assert_eq!(issues[0].number, 7);
        assert_eq!(issues[1].number, 9);
        assert_eq!(
            status.waiting[1].reason,
            BacklogWait::Person {
                until_unix: Some(2800)
            }
        );
        tracker.set_blocked_by(7, &blocker, false).await.unwrap();
        let status = tracker.backlog_status(&profile, &[], 5000).await.unwrap();
        assert_eq!(status.waiting[0].number, 7);
        assert_eq!(
            status.waiting[0].reason,
            BacklogWait::Person {
                until_unix: Some(7700)
            }
        );
    }

    #[tokio::test]
    async fn a_combined_backlog_plan_waits_for_a_folded_issues_blocker_to_close() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let open = Arc::new(Mutex::new(true));
        let blocked = open.clone();
        let (_, tracker) = canned(true, move |name, _, _| {
            assert_eq!(name, "Items");
            let mut folded = ready(2);
            let blocker = gh_issue("acme/lib", 9, *blocked.lock().unwrap(), 0, "");
            folded["blockedBy"] = json!({ "nodes": [blocker] });
            board_page(
                vec![(Some("Ready"), ready(1)), (Some("Todo"), folded)],
                None,
            )
        })
        .await;
        let text = "track: acme/app#1\nwork @worker issue=acme/app#2 Fix both";
        Backlogs::update(&profile, &tracker.config, |run| {
            run.settings.enabled = true;
            run.save_plan(1, ReadyPlan::checked(text.into(), &[])?, false);
            run.approve(1, text)
        })
        .unwrap();
        let status = tracker.backlog_status(&profile, &[], 100).await.unwrap();
        assert!(status.next.is_empty());
        assert_eq!(status.waiting.len(), 1);
        assert!(
            matches!(&status.waiting[0].reason, BacklogWait::BlockedBy { issues } if issues[0].number == 9)
        );
        *open.lock().unwrap() = false;
        assert_eq!(
            tracker
                .reserve_backlog_plan(&profile, &[], 101)
                .await
                .unwrap(),
            Some((1, text.to_owned()))
        );
        let status = tracker.backlog_status(&profile, &[], 102).await.unwrap();
        assert_eq!(status.current, [1, 2]);
    }

    #[tokio::test]
    async fn backlog_does_not_miss_a_blocker_past_the_board_display_limit() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let (_, tracker) = canned(true, |name, _, _| {
            let mut issues: Vec<_> = (1..=20).map(|n| gh_issue("acme/app", n, false, 0, "")).collect();
            if name == "Blockers" {
                issues.push(ready(21));
                return json!({ "data": { "node": { "blockedBy": { "totalCount": 21, "nodes": issues } } } });
            }
            assert_eq!(name, "Items");
            let mut issue = ready(22);
            issue["blockedBy"] = json!({ "nodes": issues });
            board_page(vec![(Some("Ready"), issue)], None)
        }).await;
        Backlogs::update(&profile, &tracker.config, |run| {
            run.settings.enabled = true;
            run.settings.grace_secs = 0;
            Ok(())
        })
        .unwrap();
        let status = tracker.backlog_status(&profile, &[], 0).await.unwrap();
        assert!(status.next.is_empty());
        assert!(
            matches!(&status.waiting[0].reason, BacklogWait::BlockedBy { issues } if issues.len() == 1 && issues[0].number == 21)
        );
    }

    #[tokio::test]
    async fn a_backlog_longer_than_it_reads_is_refused_not_read_in_part() {
        let pages = crate::tracker::cache::MAX_PAGES as u64;
        for (last, read) in [(pages, true), (pages + 1, false)] {
            let (api, tracker) = canned(true, move |name, _, vars| {
                assert_eq!(name, "Items");
                let page = vars["after"].as_str().map_or(1, |n| n.parse().unwrap());
                let next = (page < last).then(|| (page + 1).to_string());
                board_page(vec![(Some("Ready"), ready(page))], next.as_deref())
            })
            .await;
            let items = tracker.backlog_items().await;
            assert_eq!(api.asked("Items").len() as u64, pages);
            match items {
                Ok(items) => assert!(read && items.len() as u64 == pages),
                Err(error) => assert!(!read && error.to_string().contains("at most"), "{error}"),
            }
        }
    }

    #[tokio::test]
    async fn backlog_grace_survives_restart_and_a_refused_draft_is_flagged_not_retried() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let tracker = backlog_board(&[1, 2]).await;
        let status = tracker.backlog_status(&profile, &[], 0).await.unwrap();
        assert_eq!(status.waiting[0].reason, BacklogWait::Off);
        Backlogs::update(&profile, &tracker.config, |run| {
            run.settings.enabled = true;
            run.settings.set_size = 1;
            Ok(())
        })
        .unwrap();
        let status = tracker.backlog_status(&profile, &[], 100).await.unwrap();
        assert_eq!(
            status.waiting[0].reason,
            BacklogWait::Person {
                until_unix: Some(2800)
            }
        );
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let tracker = backlog_board(&[1, 2]).await;
        for (paused, auto, now, reason) in [
            (true, true, 2798, BacklogWait::Paused),
            (
                false,
                true,
                2799,
                BacklogWait::Person {
                    until_unix: Some(2800),
                },
            ),
            (false, false, 2800, BacklogWait::Person { until_unix: None }),
        ] {
            Backlogs::update(&profile, &tracker.config, |run| {
                run.settings.paused = paused;
                run.settings.auto_draft = auto;
                Ok(())
            })
            .unwrap();
            let status = tracker.backlog_status(&profile, &[], now).await.unwrap();
            assert_eq!(status.waiting[0].reason, reason);
        }
        Backlogs::update(&profile, &tracker.config, |run| {
            run.settings.auto_draft = true;
            Ok(())
        })
        .unwrap();
        let status = tracker.backlog_status(&profile, &[], 2800).await.unwrap();
        assert_eq!(status.next[0].action, Action::Draft);
        let why = "Nothing proves C-1, so it will end unverified.";
        let problem = Problem {
            error: false,
            code: Some("unproven-claim"),
            message: why.into(),
            step: None,
            claim: Some("C-1".into()),
            info: false,
            details: Vec::new(),
            fixes: Vec::new(),
        };
        Backlogs::update(&profile, &tracker.config, |run| {
            run.save_plan(
                1,
                ReadyPlan::checked("claim C-1: work".into(), &[problem])?,
                true,
            );
            Ok(())
        })
        .unwrap();
        let status = tracker.backlog_status(&profile, &[], 9000).await.unwrap();
        assert!(status.next.is_empty());
        assert_eq!(
            status.waiting[0].reason,
            BacklogWait::DraftRefused { why: why.into() }
        );
        assert_eq!(
            status.waiting[1].reason,
            BacklogWait::Person {
                until_unix: Some(11700)
            }
        );
        let saved = Backlogs::load(&profile).unwrap();
        let plan = saved.get(&tracker.config).unwrap().plan(1).unwrap();
        assert_eq!(plan.check[0].message, why);
        assert!(!plan.approved);
    }

    #[tokio::test]
    async fn backlog_reuses_a_failed_items_slot_without_starting_it_again() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let tracker = backlog_board(&[1, 2]).await;
        Backlogs::update(&profile, &tracker.config, |run| {
            run.settings.enabled = true;
            run.settings.set_size = 1;
            run.settings.gap_secs = 0;
            for n in [1, 2] {
                run.save_plan(
                    n,
                    ReadyPlan::checked(format!("do @worker Item {n}"), &[])?,
                    true,
                );
            }
            Ok(())
        })
        .unwrap();
        let first = tracker
            .reserve_backlog_plan(&profile, &[], 100)
            .await
            .unwrap();
        assert_eq!(first.unwrap().0, 1);
        assert!(
            tracker
                .reserve_backlog_plan(&profile, &[], 100)
                .await
                .unwrap()
                .is_none()
        );
        Backlogs::update(&profile, &tracker.config, |run| {
            run.finish(1, Outcome::Failed("checks".into()))
        })
        .unwrap();
        let second = tracker
            .reserve_backlog_plan(&profile, &[], 101)
            .await
            .unwrap();
        assert_eq!(second.unwrap().0, 2);
        let saved = Backlogs::load(&profile).unwrap();
        assert_eq!(
            saved.get(&tracker.config).unwrap().outcome(1),
            Some(&Outcome::Failed("checks".into()))
        );
    }

    #[tokio::test]
    async fn backlog_reserves_saved_text_and_keeps_the_gap_set_and_release_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let tracker = backlog_board(&[1, 2, 3]).await;
        let text = "track: #1\r\ndo @worker Work on it\r\n";
        Backlogs::update(&profile, &tracker.config, |run| {
            run.settings.enabled = true;
            run.settings.set_size = 2;
            run.settings.wait_for_release = true;
            run.save_plan(1, ReadyPlan::checked(text.into(), &[])?, false);
            assert!(run.approve(1, text.trim()).is_err());
            run.approve(1, text)?;
            for n in [2, 3] {
                run.save_plan(
                    n,
                    ReadyPlan::checked(format!("do @worker Item {n}"), &[])?,
                    true,
                );
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(
            tracker
                .reserve_backlog_plan(&profile, &[], 100)
                .await
                .unwrap(),
            Some((1, text.into()))
        );
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let tracker = backlog_board(&[2, 3]).await;
        let status = tracker.backlog_status(&profile, &[], 159).await.unwrap();
        assert_eq!(status.current, [1]);
        assert_eq!(
            status.waiting[0].reason,
            BacklogWait::Gap { until_unix: 160 }
        );
        assert_eq!(
            tracker
                .reserve_backlog_plan(&profile, &[], 160)
                .await
                .unwrap()
                .unwrap()
                .0,
            2
        );
        Backlogs::update(&profile, &tracker.config, |run| {
            run.finish(1, Outcome::Failed("checks".into()))
        })
        .unwrap();
        let status = tracker.backlog_status(&profile, &[], 220).await.unwrap();
        assert_eq!(status.current, [1, 2]);
        assert_eq!(status.waiting[0].reason, BacklogWait::Set);
        Backlogs::update(&profile, &tracker.config, |run| {
            run.finish(2, Outcome::Passed)
        })
        .unwrap();
        let status = tracker.backlog_status(&profile, &[], 221).await.unwrap();
        assert!(status.awaiting_release);
        assert_eq!(status.waiting[0].reason, BacklogWait::Release);
        Backlogs::update(&profile, &tracker.config, |run| run.released("1.2.4")).unwrap();
        let status = tracker.backlog_status(&profile, &[], 222).await.unwrap();
        assert!(status.current.is_empty());
        assert_eq!(status.next[0].number, 3);
    }

    /// How many sub-issues a page of `query` asks for.
    fn page_size(query: &str) -> usize {
        query
            .split("subIssues(first: ")
            .nth(1)
            .and_then(|s| s.split([',', ')']).next())
            .unwrap()
            .parse()
            .unwrap()
    }

    /// A page of sub-issues from `all`, from the `start`th, as many as `first`; the cursor
    /// after it is where the next starts.
    fn sub_issues_page(all: &[Value], start: usize, first: usize) -> Value {
        let end = (start + first).min(all.len());
        json!({ "totalCount": all.len(),
            "pageInfo": { "hasNextPage": end < all.len(), "endCursor": end.to_string() },
            "nodes": all[start.min(end)..end].to_vec() })
    }

    /// The answer to the sub-issues query: for each issue asked, the first of its
    /// sub-issues (as many as the query asks for) and how many it has, from `subs`.
    fn sub_issues_reply(
        query: &str,
        variables: &Value,
        subs: impl Fn(&str) -> Vec<Value>,
    ) -> Value {
        let first = page_size(query);
        let nodes: Vec<Value> = variables["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| {
                let all = subs(id.as_str().unwrap());
                json!({ "id": id, "subIssues": sub_issues_page(&all, 0, first) })
            })
            .collect();
        json!({ "data": { "nodes": nodes } })
    }

    /// The answer to the query for more sub-issues: for each issue `$idK` asked, those of
    /// `subs` after its cursor `$afterK`, as `iK`.
    fn more_sub_issues_reply(
        query: &str,
        variables: &Value,
        subs: impl Fn(&str) -> Vec<Value>,
    ) -> Value {
        let first = page_size(query);
        let mut data = serde_json::Map::new();
        for k in 0.. {
            let Some(id) = variables[format!("id{k}")].as_str() else {
                break;
            };
            let start: usize = variables[format!("after{k}")]
                .as_str()
                .unwrap()
                .parse()
                .unwrap();
            data.insert(
                format!("i{k}"),
                json!({ "subIssues": sub_issues_page(&subs(id), start, first) }),
            );
        }
        json!({ "data": data })
    }

    /// Sub-issues as a line: `repo#N state status`, their own in brackets, and `+N` for
    /// those left out.
    fn outline(subs: &[SubIssue], more: u64) -> String {
        let mut parts: Vec<String> = subs
            .iter()
            .map(|s| {
                let inner = outline(&s.children, s.more_children);
                format!(
                    "{}#{} {} {}{}",
                    s.repo.as_deref().unwrap_or_default(),
                    s.number,
                    s.state,
                    s.status.as_deref().unwrap_or("-"),
                    if inner.is_empty() {
                        String::new()
                    } else {
                        format!(" [{inner}]")
                    }
                )
            })
            .collect();
        if more > 0 {
            parts.push(format!("+{more}"));
        }
        parts.join(", ")
    }

    /// Needs as a line: `repo#N source title state`.
    fn needs_line(item: &Item) -> String {
        item.needs
            .iter()
            .map(|n| {
                format!(
                    "{}#{} {} {} {}",
                    n.repo.as_deref().unwrap_or_default(),
                    n.number,
                    n.source,
                    n.title.as_deref().unwrap_or("?"),
                    n.state.as_deref().unwrap_or("?")
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    #[tokio::test]
    async fn board_items_list_their_sub_issues_three_levels_deep_with_board_statuses() {
        // #1 has #2 (on the board too) and acme/lib#3; #2 has #4, #4 has #5, #5 has #6.
        let tree = |id: &str| -> Vec<Value> {
            match id {
                "I-acme/app-1" => vec![
                    gh_issue("acme/app", 2, true, 1, ""),
                    gh_issue("acme/lib", 3, false, 0, ""),
                ],
                "I-acme/app-2" => vec![gh_issue("acme/app", 4, true, 1, "")],
                "I-acme/app-4" => vec![gh_issue("acme/app", 5, true, 1, "")],
                "I-acme/app-5" => vec![gh_issue("acme/app", 6, false, 0, "")],
                _ => Vec::new(),
            }
        };
        let (api, tracker) = canned(true, move |name, query, variables| match name {
            "Items" => board_page(
                vec![
                    (Some("Todo"), gh_issue("acme/app", 1, true, 2, "")),
                    (Some("In progress"), gh_issue("acme/app", 2, true, 1, "")),
                    (
                        None,
                        json!({ "__typename": "DraftIssue", "title": "An idea" }),
                    ),
                ],
                None,
            ),
            "SubIssues" => sub_issues_reply(query, variables, tree),
            other => panic!("unexpected query {other}"),
        })
        .await;
        let found = tracker.items().await.unwrap();
        assert!(found.notes.is_empty(), "{:?}", found.notes);
        let [epic, part, draft] = &found.items[..] else {
            panic!("{:?}", found.items);
        };
        // Three levels under each item, the third saying how many it leaves out; a
        // sub-issue on the board has its status, one in another repository says which.
        assert_eq!(
            outline(&epic.children, epic.more_children),
            "#2 open In progress [#4 open - [#5 open - [+1]]], acme/lib#3 closed -"
        );
        assert_eq!(
            outline(&part.children, part.more_children),
            "#4 open - [#5 open - [#6 closed -]]"
        );
        assert_eq!(epic.children[0].title, "Issue 2");
        assert_eq!(
            epic.children[1].url.as_deref(),
            Some("https://github.com/acme/lib/issues/3")
        );
        assert!(draft.children.is_empty() && draft.needs.is_empty());
        // Today's fields stay.
        assert_eq!(epic.sub_issues, Some((0, 2)));
        assert_eq!(epic.status.as_deref(), Some("Todo"));
        // One query a level, each issue's sub-issues read once.
        let asked: Vec<Value> = api
            .asked("SubIssues")
            .into_iter()
            .map(|(_, v)| v["ids"].clone())
            .collect();
        assert_eq!(
            asked,
            [
                json!(["I-acme/app-1", "I-acme/app-2"]),
                json!(["I-acme/app-4"]),
                json!(["I-acme/app-5"]),
            ]
        );
    }

    /// A sub-issue that isn't on the board says its own labels, when it was opened and how
    /// many of its sub-issues are closed, so Board items can show, order and close it.
    #[tokio::test]
    async fn sub_issues_off_the_board_say_their_labels_age_and_sub_issues() {
        let tree = |id: &str| -> Vec<Value> {
            match id {
                "I-acme/app-1" => {
                    let mut sub = with_closed(gh_issue("acme/app", 2, true, 2, ""), 2);
                    sub["labels"] = json!({ "nodes": [{ "name": "P0" }, { "name": "bug" }] });
                    sub["createdAt"] = json!("2024-01-02T03:04:05Z");
                    vec![sub, gh_issue("acme/app", 3, true, 0, "")]
                }
                _ => Vec::new(),
            }
        };
        let (api, tracker) = canned(true, move |name, query, variables| match name {
            "Items" => board_page(
                vec![(Some("Todo"), gh_issue("acme/app", 1, true, 2, ""))],
                None,
            ),
            "SubIssues" => sub_issues_reply(query, variables, tree),
            other => panic!("unexpected query {other}"),
        })
        .await;
        let found = tracker.items().await.unwrap();
        let [done, plain] = &found.items[0].children[..] else {
            panic!("{:?}", found.items);
        };
        assert_eq!(done.labels, ["P0", "bug"]);
        assert_eq!(done.created.as_deref(), Some("2024-01-02T03:04:05Z"));
        assert_eq!(done.sub_issues, Some((2, 2)));
        assert!(plain.labels.is_empty() && plain.created.is_none() && plain.sub_issues.is_none());
        let (query, _) = &api.asked("SubIssues")[0];
        assert!(query.contains("createdAt") && query.contains("labels(first: 20)"));
    }

    #[tokio::test]
    async fn an_items_needs_come_from_blocked_by_and_needs_lines_in_its_text() {
        let body = "Needs #2 and acme/lib#7.\n\
                    This also needs: #4, #1\n\
                    Then `Needs #98` is code, and kneeds #97 isn't a word.\n\
                    ```text\nNeeds #99\n```\n\
                    Needs acme/lib#8";
        let mut epic = gh_issue("acme/app", 1, true, 0, body);
        epic["blockedBy"] = json!({ "nodes": [gh_issue("acme/app", 4, false, 0, "")] });
        let (api, tracker) = canned(true, move |name, query, _| match name {
            "Items" => {
                assert!(query.contains("blockedBy(first: 20)"), "{query}");
                board_page(
                    vec![
                        (Some("Todo"), epic.clone()),
                        (Some("Todo"), gh_issue("acme/app", 2, true, 0, "")),
                    ],
                    None,
                )
            }
            // acme/lib#8 isn't there (or the account can't see it).
            "Needs" => json!({
                "data": { "r0": { "n7": { "title": "Lib fix", "state": "OPEN", "url": "https://github.com/acme/lib/issues/7" }, "n8": null } },
                "errors": [{ "message": "Could not resolve to an issue or pull request with the number of 8.", "path": ["r0", "n8"] }],
            }),
            other => panic!("unexpected query {other}"),
        })
        .await;
        let found = tracker.items().await.unwrap();
        assert!(found.notes.is_empty(), "{:?}", found.notes);
        // Blocked-by first, then the text's in order, each once and never the item itself;
        // titles come from the board or are looked up.
        assert_eq!(
            needs_line(&found.items[0]),
            "#4 blocked_by Issue 4 closed, #2 body Issue 2 open, \
             acme/lib#7 body Lib fix open, acme/lib#8 body ? ?"
        );
        assert_eq!(
            found.items[0].needs[2].url.as_deref(),
            Some("https://github.com/acme/lib/issues/7")
        );
        assert!(found.items[1].needs.is_empty());
        // Only what the board didn't have is looked up, in one query.
        let needs = api.asked("Needs");
        assert_eq!(needs.len(), 1);
        assert!(
            needs[0]
                .0
                .contains(r#"repository(owner: "acme", name: "lib")"#)
        );
        assert!(needs[0].0.contains("n7: ") && needs[0].0.contains("n8: "));
        assert!(!needs[0].0.contains("n2: ") && !needs[0].0.contains("n4: "));
    }

    #[tokio::test]
    async fn without_blocked_by_on_github_needs_come_from_the_text_and_it_says_so_once() {
        let missing = json!({ "errors": [{
            "message": "Field 'blockedBy' doesn't exist on type 'Issue'",
            "path": ["query Items", "node", "items", "nodes", "content", "blockedBy"] }] });
        let answer = move |name: &str, query: &str, variables: &Value| {
            if query.contains("blockedBy") {
                return missing.clone();
            }
            match name {
                "Items" if variables["after"].is_null() => board_page(
                    vec![(None, gh_issue("acme/app", 1, true, 0, "Needs #2"))],
                    Some("c1"),
                ),
                "Items" => board_page(
                    vec![(None, gh_issue("acme/app", 2, true, 0, "Needs #1"))],
                    None,
                ),
                "OpenIssues" => json!({ "data": { "repository": { "issues": { "nodes": [
                    gh_issue("acme/app", 1, true, 0, "Needs #2"),
                    gh_issue("acme/app", 2, true, 0, ""),
                ] } } } }),
                other => panic!("unexpected query {other}"),
            }
        };
        let (api, tracker) = canned(true, answer.clone()).await;
        let found = tracker.items().await.unwrap();
        assert_eq!(found.notes, [NO_BLOCKED_BY]);
        assert_eq!(needs_line(&found.items[0]), "#2 body Issue 2 open");
        assert_eq!(needs_line(&found.items[1]), "#1 body Issue 1 open");
        // Asked with blocked-by once, then without it for every page.
        let asked: Vec<bool> = api
            .asked("Items")
            .iter()
            .map(|(q, _)| q.contains("blockedBy"))
            .collect();
        assert_eq!(asked, [true, false, false]);

        // Without a board too.
        let (_, tracker) = canned(false, answer).await;
        let found = tracker.items().await.unwrap();
        assert_eq!(found.notes, [NO_BLOCKED_BY]);
        assert_eq!(needs_line(&found.items[0]), "#2 body Issue 2 open");
    }

    #[tokio::test]
    async fn item_sub_issues_and_needs_stop_at_their_limits() {
        // Every sub-issue has 60 of its own, the last 10 closed; six items each need 25
        // issues no one has.
        let subs = |id: &str| -> Vec<Value> {
            let n: u64 = id.rsplit('-').next().unwrap().parse().unwrap();
            (0..60)
                .map(|k| with_closed(gh_issue("acme/app", n * 100 + k, k < 50, 60, ""), 10))
                .collect()
        };
        let items: Vec<(Option<&str>, Value)> = (1..=6u64)
            .map(|i| {
                let body = (0..25)
                    .map(|k| format!("Needs #{}", 1000 + i * 100 + k))
                    .collect::<Vec<_>>()
                    .join("\n");
                let issue = gh_issue("acme/app", i, true, if i == 1 { 60 } else { 0 }, &body);
                (None, with_closed(issue, if i == 1 { 10 } else { 0 }))
            })
            .collect();
        let (api, tracker) = canned(true, move |name, query, variables| match name {
            "Items" => board_page(items.clone(), None),
            "SubIssues" => sub_issues_reply(query, variables, subs),
            "Needs" => json!({ "data": {} }),
            other => panic!("unexpected query {other}"),
        })
        .await;
        let found = tracker.items().await.unwrap();
        let epic = &found.items[0];
        // 50 sub-issues an issue, the closed rest counted, three levels down.
        assert_eq!((epic.children.len(), epic.more_children), (50, 10));
        assert_eq!(epic.more_closed, 10);
        let second = &epic.children[0];
        assert_eq!((second.children.len(), second.more_children), (50, 10));
        let third = &second.children[0];
        assert_eq!((third.children.len(), third.more_children), (50, 10));
        assert_eq!(
            (
                third.children[0].children.len(),
                third.children[0].more_children,
                third.children[0].more_closed,
            ),
            (0, 60, 0)
        );
        // 200 issues' sub-issues a level, 50 to a query: the rest are only counted.
        let late = &epic.children[4].children[0];
        assert_eq!((late.children.len(), late.more_children), (0, 60));
        let batches: Vec<usize> = api
            .asked("SubIssues")
            .iter()
            .map(|(_, v)| v["ids"].as_array().unwrap().len())
            .collect();
        assert_eq!(batches, [1, 50, 50, 50, 50, 50]);
        // Every open one was in the first 50, so no more were read.
        assert!(api.asked("MoreSubIssues").is_empty());
        // 20 needs an item, and 100 of them looked up.
        assert!(found.items.iter().all(|i| i.needs.len() == 20));
        let needs = api.asked("Needs");
        assert_eq!(needs.len(), 1);
        assert_eq!(needs[0].0.matches("issueOrPullRequest").count(), 100);
    }

    #[tokio::test]
    async fn open_sub_issues_after_the_first_50_are_all_read() {
        // #1 has 100 sub-issues, open only #110, #160 and #199; #160 has #1600 (open) and
        // #1601. #2 has 100, every one closed.
        let subs = |id: &str| -> Vec<Value> {
            match id {
                "I-acme/app-1" => (0..100)
                    .map(|k| {
                        let open = [10, 60, 99].contains(&k);
                        gh_issue("acme/app", 100 + k, open, if k == 60 { 2 } else { 0 }, "")
                    })
                    .collect(),
                "I-acme/app-2" => (0..100)
                    .map(|k| gh_issue("acme/app", 200 + k, false, 0, ""))
                    .collect(),
                "I-acme/app-160" => vec![
                    gh_issue("acme/app", 1600, true, 0, ""),
                    gh_issue("acme/app", 1601, false, 0, ""),
                ],
                _ => Vec::new(),
            }
        };
        let (api, tracker) = canned(true, move |name, query, variables| match name {
            "Items" => board_page(
                vec![
                    (
                        Some("Todo"),
                        with_closed(gh_issue("acme/app", 1, true, 100, ""), 97),
                    ),
                    (
                        Some("Todo"),
                        with_closed(gh_issue("acme/app", 2, true, 100, ""), 100),
                    ),
                ],
                None,
            ),
            "SubIssues" => sub_issues_reply(query, variables, subs),
            "MoreSubIssues" => more_sub_issues_reply(query, variables, subs),
            other => panic!("unexpected query {other}"),
        })
        .await;
        let found = tracker.items().await.unwrap();
        assert!(found.notes.is_empty(), "{:?}", found.notes);
        let [epic, done] = &found.items[..] else {
            panic!("{:?}", found.items);
        };
        // The first 50, then the open ones after them; the 48 closed ones left are counted.
        let numbers: Vec<u64> = epic.children.iter().map(|s| s.number).collect();
        let expected: Vec<u64> = (100..150).chain([160, 199]).collect();
        assert_eq!(numbers, expected);
        assert_eq!((epic.more_children, epic.more_closed), (48, 48));
        // A later open one's own sub-issues are read too.
        assert_eq!(
            outline(&epic.children[50].children, epic.children[50].more_children),
            "#1600 open -, #1601 closed -"
        );
        // Every sub-issue closed: the first 50 read, the rest counted as closed.
        assert_eq!(
            (done.children.len(), done.more_children, done.more_closed),
            (50, 50, 50)
        );
        // One more page, for #1 only, after its first 50.
        let more = api.asked("MoreSubIssues");
        assert_eq!(more.len(), 1);
        assert_eq!(more[0].1, json!({ "id0": "I-acme/app-1", "after0": "50" }));
        assert!(more[0].0.contains("subIssues(first: 50, after: $after0)"));
        let asked: Vec<Value> = api
            .asked("SubIssues")
            .into_iter()
            .map(|(_, v)| v["ids"].clone())
            .collect();
        assert_eq!(
            asked,
            [
                json!(["I-acme/app-1", "I-acme/app-2"]),
                json!(["I-acme/app-160"])
            ]
        );
    }

    /// Board item #1's sub-issues: #2 open, #3 closed, #4 closed with open #5 under it, and
    /// #6 closed with closed #8 under it; item #7's are #9 and #10, both closed.
    fn closed_and_open_tree(id: &str) -> Vec<Value> {
        match id {
            "I-acme/app-1" => vec![
                gh_issue("acme/app", 2, true, 0, ""),
                gh_issue("acme/app", 3, false, 0, ""),
                gh_issue("acme/app", 4, false, 1, ""),
                with_closed(gh_issue("acme/app", 6, false, 1, ""), 1),
            ],
            "I-acme/app-4" => vec![gh_issue("acme/app", 5, true, 0, "")],
            "I-acme/app-6" => vec![gh_issue("acme/app", 8, false, 0, "")],
            "I-acme/app-7" => vec![
                gh_issue("acme/app", 9, false, 0, ""),
                gh_issue("acme/app", 10, false, 0, ""),
            ],
            _ => Vec::new(),
        }
    }

    #[tokio::test]
    async fn closed_sub_issues_are_read_only_when_show_closed_is_on() {
        let answer = |name: &str, query: &str, variables: &Value| match name {
            "Items" => board_page(
                vec![
                    (
                        Some("Todo"),
                        with_closed(gh_issue("acme/app", 1, true, 4, ""), 2),
                    ),
                    (
                        Some("Todo"),
                        with_closed(gh_issue("acme/app", 7, true, 2, ""), 2),
                    ),
                ],
                None,
            ),
            "SubIssues" => sub_issues_reply(query, variables, closed_and_open_tree),
            other => panic!("unexpected query {other}"),
        };
        let ids = |asked: Vec<(String, Value)>| -> Vec<Value> {
            asked.into_iter().map(|(_, v)| v["ids"].clone()).collect()
        };

        // Off: an issue whose sub-issues are all closed isn't read, and a closed sub-issue
        // stays only while an open one is under it; the others are counted as closed.
        let (api, tracker) = canned(true, answer).await;
        let off = ItemsRead {
            closed: false,
            ..ItemsRead::default()
        };
        let found = tracker.read_items(&off).await.unwrap();
        assert!(found.notes.is_empty(), "{:?}", found.notes);
        let [epic, done] = &found.items[..] else {
            panic!("{:?}", found.items);
        };
        assert_eq!(
            outline(&epic.children, epic.more_children),
            "#2 open -, #4 closed - [#5 open -], +2"
        );
        assert_eq!(epic.more_closed, 2);
        assert_eq!(
            (done.children.len(), done.more_children, done.more_closed),
            (0, 2, 2)
        );
        assert_eq!(
            ids(api.asked("SubIssues")),
            [json!(["I-acme/app-1"]), json!(["I-acme/app-4"])]
        );

        // On: every sub-issue, and theirs.
        let (api, tracker) = canned(true, answer).await;
        let found = tracker.read_items(&ItemsRead::default()).await.unwrap();
        let [epic, done] = &found.items[..] else {
            panic!("{:?}", found.items);
        };
        assert_eq!(
            outline(&epic.children, epic.more_children),
            "#2 open -, #3 closed -, #4 closed - [#5 open -], #6 closed - [#8 closed -]"
        );
        assert_eq!(
            outline(&done.children, done.more_children),
            "#9 closed -, #10 closed -"
        );
        assert_eq!(
            ids(api.asked("SubIssues")),
            [
                json!(["I-acme/app-1", "I-acme/app-7"]),
                json!(["I-acme/app-4", "I-acme/app-6"])
            ]
        );
    }

    #[tokio::test]
    async fn an_items_tree_past_the_first_level_is_read_when_it_is_opened() {
        let (api, tracker) = canned(true, |name, query, variables| match name {
            "Items" => board_page(
                vec![(
                    Some("Todo"),
                    with_closed(gh_issue("acme/app", 1, true, 4, ""), 2),
                )],
                None,
            ),
            "SubIssues" if variables["ids"] == json!(["nothing"]) => json!({
                "data": { "nodes": [null] },
                "errors": [{ "message": "Could not resolve to a node with the global id of 'nothing'" }],
            }),
            "SubIssues" => sub_issues_reply(query, variables, closed_and_open_tree),
            other => panic!("unexpected query {other}"),
        })
        .await;
        let one = ItemsRead {
            depth: 1,
            closed: false,
            ..ItemsRead::default()
        };
        let found = tracker.read_items(&one).await.unwrap();
        let epic = &found.items[0];
        // One level: #4 says how many it has, and the item its id, to read the rest by.
        assert_eq!(
            outline(&epic.children, epic.more_children),
            "#2 open -, #4 closed - [+1], +2"
        );
        assert_eq!(epic.id.as_deref(), Some("I-acme/app-1"));
        assert_eq!(epic.children[1].id.as_deref(), Some("I-acme/app-4"));
        assert_eq!(api.asked("SubIssues").len(), 1);

        let tree = tracker.sub_issue_tree("I-acme/app-1", false).await.unwrap();
        assert_eq!(
            outline(&tree.children, tree.more_children),
            "#2 open -, #4 closed - [#5 open -], +2"
        );
        assert_eq!(tree.more_closed, 2);
        let tree = tracker.sub_issue_tree("I-acme/app-1", true).await.unwrap();
        assert_eq!(
            outline(&tree.children, tree.more_children),
            "#2 open -, #3 closed -, #4 closed - [#5 open -], #6 closed - [#8 closed -]"
        );
        // An id GitHub has no issue for says so.
        let err = tracker.sub_issue_tree("nothing", true).await.unwrap_err();
        assert!(err.to_string().contains("no issue"), "{err:#}");
    }

    #[tokio::test]
    async fn board_items_are_read_open_first_a_page_at_a_time_and_since_a_time() {
        let changed = |mut v: Value, at: &str| {
            v["updatedAt"] = json!(at);
            v
        };
        let (api, tracker) = canned(true, move |name, _, variables| {
            let after = variables["after"].as_str().unwrap_or_default();
            match name {
                // The open ones, on two pages.
                "Items" => board_page(
                    match after {
                        "" => vec![(None, gh_issue("acme/app", 1, true, 0, ""))],
                        "o2" => vec![(
                            None,
                            changed(gh_issue("acme/app", 2, true, 0, ""), "2026-12-08T09:00:00Z"),
                        )],
                        other => panic!("unexpected cursor {other}"),
                    },
                    after.is_empty().then_some("o2"),
                ),
                other => panic!("unexpected query {other}"),
            }
        })
        .await;
        let all = ItemsRead {
            state: Some(ItemState::All),
            pages: 1,
            ..ItemsRead::default()
        };
        let first = tracker.read_items(&all).await.unwrap();
        assert_eq!(first.items[0].number, Some(1));
        assert_eq!(first.next.as_deref(), Some("open:o2"));
        let second = tracker
            .read_items(&ItemsRead {
                after: first.next.clone(),
                ..all.clone()
            })
            .await
            .unwrap();
        assert_eq!(second.items[0].number, Some(2));
        // The open ones done, the rest come next.
        assert_eq!(second.next.as_deref(), Some("rest:"));
        let asked = api.asked("Items");
        assert!(
            asked[0].0.contains(r#"after: $after, query: "is:open")"#),
            "{}",
            asked[0].0
        );

        let (api, tracker) = canned(true, move |name, query, _| match name {
            "Items" => {
                assert!(
                    query.contains(r#"query: "-is:open updated:>=2026-12-07")"#),
                    "{query}"
                );
                board_page(
                    vec![
                        (
                            None,
                            changed(
                                gh_issue("acme/app", 3, false, 0, ""),
                                "2026-12-08T09:00:00Z",
                            ),
                        ),
                        (
                            None,
                            changed(
                                gh_issue("acme/app", 4, false, 0, ""),
                                "2026-12-07T23:00:00Z",
                            ),
                        ),
                    ],
                    None,
                )
            }
            other => panic!("unexpected query {other}"),
        })
        .await;
        let since = ItemsRead {
            state: Some(ItemState::All),
            since: time_of("2026-12-08T08:00:00Z"),
            after: Some("rest:".into()),
            ..ItemsRead::default()
        };
        let found = tracker.read_items(&since).await.unwrap();
        // GitHub filters by the day; the items changed before the time are left out.
        let numbers: Vec<_> = found.items.iter().map(|i| i.number).collect();
        assert_eq!(numbers, [Some(3)]);
        assert_eq!(
            found.items[0].updated.as_deref(),
            Some("2026-12-08T09:00:00Z")
        );
        assert_eq!(found.next, None);
        assert_eq!(api.asked("Items").len(), 1);

        // A GitHub that can't filter a board's items: every page, keeping the open ones.
        let (api, tracker) = canned(true, |name, query, _| match name {
            "Items" if query.contains("query:") => json!({ "errors": [{
                "message": "Field 'items' doesn't accept argument 'query'" }] }),
            "Items" => board_page(
                vec![
                    (None, gh_issue("acme/app", 5, true, 0, "")),
                    (None, gh_issue("acme/app", 6, false, 0, "")),
                ],
                None,
            ),
            other => panic!("unexpected query {other}"),
        })
        .await;
        let open = ItemsRead {
            state: Some(ItemState::Open),
            ..ItemsRead::default()
        };
        let found = tracker.read_items(&open).await.unwrap();
        let numbers: Vec<_> = found.items.iter().map(|i| i.number).collect();
        assert_eq!(numbers, [Some(5)]);
        assert_eq!(found.notes, [NO_ITEM_FILTER]);
        assert_eq!(api.asked("Items").len(), 2);
    }
}
