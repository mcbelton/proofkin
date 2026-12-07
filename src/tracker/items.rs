//! The board's items and an issue as a lead session reads it: their sub-issues and the
//! issues they need.

use super::*;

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
                    number: s.get("number")?.as_u64()?,
                    title: text_of(s, "title").unwrap_or_default(),
                    state: state_of(s).unwrap_or_default(),
                    status: None,
                    url: text_of(s, "url"),
                    repo: self.other_repo(s),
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
        let mut blocked_by = true;
        let mut notes = Vec::new();
        let mut found = Vec::new();
        let Some(board) = &self.board else {
            let (owner, name) = self.config.repo.split_once('/').unwrap_or_default();
            let query = |fields: &str| {
                format!(
                    "query OpenIssues($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ issues(first: 100, states: OPEN, orderBy: {{ field: CREATED_AT, direction: ASC }}) {{ nodes {{ {fields} }} }} }} }}"
                )
            };
            let data = self
                .ask_items(
                    &query,
                    json!({ "owner": owner, "name": name }),
                    &mut blocked_by,
                    &mut notes,
                )
                .await?;
            for node in data
                .pointer("/repository/issues/nodes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                found.push((self.item(node, None, None, "Issue"), node.clone()));
            }
            let items = self.with_trees_and_needs(found, &mut notes).await;
            return Ok(Items { items, notes });
        };
        let status = board
            .status
            .as_ref()
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "Status".into());
        let query = |fields: &str| {
            format!(
                "query Items($id: ID!, $after: String) {{ node(id: $id) {{ ... on ProjectV2 {{ items(first: 100, after: $after) {{ pageInfo {{ hasNextPage endCursor }} nodes {{ isArchived \
                 status: fieldValueByName(name: {}) {{ ... on ProjectV2ItemFieldSingleSelectValue {{ name }} }} \
                 agent: fieldValueByName(name: {}) {{ ... on ProjectV2ItemFieldTextValue {{ text }} }} \
                 content {{ __typename ... on Issue {{ {fields} }} ... on PullRequest {{ number title url state repository {{ nameWithOwner }} assignees(first: 5) {{ nodes {{ login }} }} }} ... on DraftIssue {{ title }} }} }} }} }} }} }}",
                Value::String(status.clone()),
                Value::String(AGENT_FIELD.into())
            )
        };
        let mut after = Value::Null;
        for _ in 0..10 {
            let data = self
                .ask_items(
                    &query,
                    json!({ "id": board.id, "after": after }),
                    &mut blocked_by,
                    &mut notes,
                )
                .await?;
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
                let item = self.item(
                    &content,
                    node.pointer("/status/name").and_then(Value::as_str),
                    node.pointer("/agent/text").and_then(Value::as_str),
                    &kind,
                );
                found.push((item, content));
            }
            match page
                .pointer("/pageInfo/hasNextPage")
                .and_then(Value::as_bool)
            {
                Some(true) => {
                    after = page
                        .pointer("/pageInfo/endCursor")
                        .cloned()
                        .unwrap_or_default()
                }
                _ => break,
            }
        }
        let items = self.with_trees_and_needs(found, &mut notes).await;
        Ok(Items { items, notes })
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

    /// `found`'s items (each with the issue it was read from) with their sub-issues and
    /// the issues they need. What can't be read of those leaves them out, and `notes` say
    /// why.
    async fn with_trees_and_needs(
        &self,
        mut found: Vec<(Item, Value)>,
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
        let fetched = self.sub_issue_levels(roots, notes).await;
        for (item, v) in &mut found {
            if let (Some(id), Some((_, total))) =
                (v.get("id").and_then(Value::as_str), item.sub_issues)
            {
                (item.children, item.more_children, item.more_closed) =
                    self.children(id, total, 1, &fetched, &statuses);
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
    /// them are closed)`) and of theirs, [`TREE_DEPTH`] levels down: each issue's listed
    /// sub-issues, how many it has and whether every open one is listed, by its id. Each
    /// issue's first [`TREE_SUB_ISSUES`] are read, then more until every open one is (the
    /// closed ones past the first are only counted). At most [`TREE_LOOKUPS`] issues are
    /// read at each level, so the rest only say how many they have; what GitHub doesn't
    /// answer stops the reading, and `notes` say why.
    async fn sub_issue_levels(
        &self,
        roots: Vec<(String, u64, u64)>,
        notes: &mut Vec<String>,
    ) -> SubIssuesRead {
        let mut fetched: SubIssuesRead = HashMap::new();
        let mut level = roots;
        for _ in 0..TREE_DEPTH {
            let mut seen = HashSet::new();
            let mut open_of = HashMap::new();
            let ids: Vec<String> = level
                .into_iter()
                .filter(|(id, total, _)| {
                    *total > 0 && !fetched.contains_key(id) && seen.insert(id.clone())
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
                    let list = subs
                        .get("nodes")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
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

    /// The sub-issues of issue `id`, at level `depth` under an item, as `fetched` has them
    /// (with their status on the board, from `statuses`), how many of its `total` it
    /// leaves out, and how many of those are known to be closed.
    fn children(
        &self,
        id: &str,
        total: u64,
        depth: usize,
        fetched: &SubIssuesRead,
        statuses: &HashMap<(String, u64), String>,
    ) -> (Vec<SubIssue>, u64, u64) {
        let Some((list, count, every_open)) = fetched.get(id).filter(|_| depth <= TREE_DEPTH)
        else {
            return (Vec::new(), total, 0);
        };
        let subs: Vec<SubIssue> = list
            .iter()
            .map(|v| {
                let repo = self.other_repo(v);
                let number = v.get("number").and_then(Value::as_u64).unwrap_or(0);
                let total = v
                    .pointer("/subIssuesSummary/total")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let (children, more_children, more_closed) =
                    match v.get("id").and_then(Value::as_str) {
                        Some(id) => self.children(id, total, depth + 1, fetched, statuses),
                        None => (Vec::new(), total, 0),
                    };
                SubIssue {
                    number,
                    title: text_of(v, "title").unwrap_or_default(),
                    state: state_of(v).unwrap_or_default(),
                    status: statuses
                        .get(&self.issue_key(repo.as_deref(), number))
                        .cloned(),
                    url: text_of(v, "url"),
                    repo,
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
        for b in v
            .pointer("/blockedBy/nodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(number) = b.get("number").and_then(Value::as_u64) {
                let mut need = Need::new(number, self.other_repo(b), "blocked_by");
                need.fill(b);
                add(need);
            }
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
            labels: v
                .pointer("/labels/nodes")
                .and_then(Value::as_array)
                .map(|l| {
                    l.iter()
                        .filter_map(|n| n.get("name").and_then(Value::as_str))
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            children: Vec::new(),
            more_children: 0,
            more_closed: 0,
            needs: Vec::new(),
        }
    }
}

const ITEM_ISSUE: &str = "id number title url state body repository { nameWithOwner } assignees(first: 5) { nodes { login } } parent { number } subIssuesSummary { total completed } closedByPullRequestsReferences(first: 5) { nodes { number } } labels(first: 20) { nodes { name } }";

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

/// How many levels of sub-issues [`Tracker::items`] lists under an item.
const TREE_DEPTH: usize = 3;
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
const SUB_ISSUE_PAGE: &str = "{ totalCount pageInfo { hasNextPage endCursor } nodes { id number title url state repository { nameWithOwner } subIssuesSummary { total completed } } }";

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
    /// Its labels (an issue's), so a plan for it can take its kind.
    pub labels: Vec<String>,
    /// An issue's sub-issues, [`TREE_DEPTH`] levels down.
    pub children: Vec<SubIssue>,
    /// How many of its sub-issues `children` leaves out.
    pub more_children: u64,
    /// How many of those it left out are closed: all of them once every open one is read
    /// (the closed ones past an issue's first [`TREE_SUB_ISSUES`] are only counted).
    pub more_closed: u64,
    /// The issues an issue needs done first.
    pub needs: Vec<Need>,
}

/// What [`Tracker::items`] found, and what it couldn't read (each said once).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Items {
    pub items: Vec<Item>,
    pub notes: Vec<String>,
}

/// A sub-issue under an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SubIssue {
    pub number: u64,
    pub title: String,
    /// `open` or `closed`.
    pub state: String,
    /// Its status on the board, when it is on it.
    pub status: Option<String>,
    pub url: Option<String>,
    /// Its repository, when it isn't the tracker's.
    pub repo: Option<String>,
    /// Its own sub-issues (none below the third level).
    pub children: Vec<SubIssue>,
    /// How many of its sub-issues `children` leaves out.
    pub more_children: u64,
    /// How many of those it left out are closed (as [`Item::more_closed`]).
    pub more_closed: u64,
}

/// An issue (or pull request) an item needs done first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Need {
    pub number: u64,
    /// Its repository, when it isn't the tracker's.
    pub repo: Option<String>,
    /// `blocked_by` (GitHub's relationship) or `body` ("Needs #N" in the item's text).
    pub source: &'static str,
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
            source,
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
}
