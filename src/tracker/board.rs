//! The board's fields, and putting issues and pull requests on it.

use super::*;

impl Tracker {
    pub(super) fn status_op(&self, item: &str, status: Status) -> Option<Op> {
        let board = self.board.as_ref()?;
        let field = board.status.as_ref()?;
        let option = field.option(status)?;
        Some(Self::select_op(board, field, item, option))
    }

    pub(super) fn status_named_op(&self, item: &str, name: &str) -> Option<Op> {
        let board = self.board.as_ref()?;
        let field = board.status.as_ref()?;
        Some(Self::select_op(board, field, item, field.named(name)?))
    }

    /// Whether `name` is the board's status option for `status`.
    pub(super) fn status_is(&self, name: &str, status: Status) -> bool {
        let Some(field) = self.board.as_ref().and_then(|b| b.status.as_ref()) else {
            return false;
        };
        let option = field.option(status);
        option.is_some() && field.named(name) == option
    }

    fn select_op(board: &Board, field: &SelectField, item: &str, option: &str) -> Op {
        op(
            "updateProjectV2ItemFieldValue",
            "UpdateProjectV2ItemFieldValueInput",
            json!({ "projectId": board.id, "itemId": item, "fieldId": field.id, "value": { "singleSelectOptionId": option } }),
        )
    }

    pub(super) fn agent_op(&self, item: &str, agent: &str) -> Option<Op> {
        let board = self.board.as_ref()?;
        Some(op(
            "updateProjectV2ItemFieldValue",
            "UpdateProjectV2ItemFieldValueInput",
            json!({ "projectId": board.id, "itemId": item, "fieldId": board.agent.as_ref()?, "value": { "text": agent } }),
        ))
    }

    /// Clears item `item`'s Agent field: no one works on it.
    fn clear_agent_op(&self, item: &str) -> Option<Op> {
        let board = self.board.as_ref()?;
        Some(op(
            "clearProjectV2ItemFieldValue",
            "ClearProjectV2ItemFieldValueInput",
            json!({ "projectId": board.id, "itemId": item, "fieldId": board.agent.as_ref()? }),
        ))
    }

    /// The board status, by name, that an issue goes back to once no plan works on it
    /// (#2813): `earlier`, the one it had before a plan set it In progress, unless it had none,
    /// it was In progress already (no plan works on it now) or it was Done while the issue is
    /// `open` (the board's workflow would close it, #801); else to do (Ready). None if the
    /// board has no such status.
    pub(super) fn earlier_status(&self, earlier: Option<&str>, open: bool) -> Option<String> {
        let field = self.board.as_ref()?.status.as_ref()?;
        earlier
            .filter(|name| field.named(name).is_some())
            .filter(|name| !self.status_is(name, Status::InProgress))
            .filter(|name| !(open && self.status_is(name, Status::Done)))
            .map(str::to_owned)
            .or_else(|| field.option_name(Status::Todo))
    }

    /// The changes that take board item `item` back from In progress once no plan works on
    /// its issue: to its earlier status (see [`Tracker::earlier_status`]), with its Agent field
    /// cleared.
    pub(super) fn back_from_in_progress_ops(
        &self,
        item: &str,
        earlier: Option<&str>,
        open: bool,
    ) -> Vec<Op> {
        let status = self.earlier_status(earlier, open);
        let mut ops: Vec<Op> = status
            .and_then(|name| self.status_named_op(item, &name))
            .into_iter()
            .collect();
        ops.extend(self.clear_agent_op(item));
        ops
    }

    /// Takes issue `repo#number` (open or not, `open`), on the board as item `item`, back from
    /// In progress as a plan that ended leaves it (#2813): to `earlier`, the status it had
    /// before a plan set it In progress (see [`Tracker::earlier_status`]), with its Agent field
    /// cleared. Nothing changes while a run works on the issue: "In progress" means a plan
    /// works on it now. `said`, the issue's node id and a comment, is posted first, then the
    /// Agent field is cleared and the status changed last: a change GitHub refuses stops there,
    /// leaving the issue In progress for the next try to find again, not moved without its
    /// comment. Whether it changed it; an error if GitHub refused a change.
    pub async fn return_to_earlier_status(
        &self,
        repo: &str,
        number: u64,
        item: &str,
        earlier: Option<&str>,
        open: bool,
        said: Option<(&str, &str)>,
    ) -> Result<bool> {
        if self.api.working().runs(&self.config.host, repo, number) > 0
            || self
                .api
                .working()
                .step_in_use(&self.config.host, repo, number)
        {
            return Ok(false);
        }
        if let Some((id, body)) = said {
            let ops = vec![tracking_comment(id, body)];
            for result in self.run_ops("LeftComment", ops).await {
                result.with_context(|| format!("saying what is left on {repo}#{number}"))?;
            }
        }
        let status = self
            .earlier_status(earlier, open)
            .and_then(|name| self.status_named_op(item, &name));
        for op in [self.clear_agent_op(item), status].into_iter().flatten() {
            for result in self.run_ops("BackFromInProgress", vec![op]).await {
                result.with_context(|| format!("taking #{number} back from In progress"))?;
            }
        }
        Ok(true)
    }

    /// Puts issues and pull requests (by node id) on the board; their item ids, in order.
    /// An add GitHub answers with an error is looked up on the board before it counts as
    /// failed: GitHub may have carried it out anyway (a 502 for a batch it did), or put it
    /// there itself (a board's Auto-add sub-issues workflow adds a run's sub-issues when
    /// the run's issue goes on it, and adding them then says "Content already exists in
    /// this project"). Those still missing are added again, a few to a request.
    pub(super) async fn board_add(&self, contents: &[String]) -> Vec<Result<String>> {
        let Some(board) = &self.board else {
            return contents
                .iter()
                .map(|_| Err(anyhow!("there is no board")))
                .collect();
        };
        let adds = |ids: &[&String]| -> Vec<Op> {
            ids.iter()
                .map(|id| Op {
                    field: "addProjectV2ItemById",
                    input_type: "AddProjectV2ItemByIdInput",
                    input: json!({ "projectId": board.id, "contentId": id }),
                    select: "item { id }",
                })
                .collect()
        };
        let item_id = |r: Result<Value>| -> Result<String> {
            r?.pointer("/item/id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .context("GitHub didn't return the board item")
        };
        let all: Vec<&String> = contents.iter().collect();
        let mut results: Vec<Result<String>> = self
            .run_ops("BoardAdd", adds(&all))
            .await
            .into_iter()
            .map(item_id)
            .collect();
        for add_again in [true, false] {
            let failed: Vec<usize> = (0..results.len())
                .filter(|i| results[*i].is_err())
                .collect();
            if failed.is_empty() {
                break;
            }
            tokio::time::sleep(LOOKUP_PAUSE).await;
            let ids: Vec<&String> = failed.iter().map(|i| &contents[*i]).collect();
            let on_board = self.board_items(board, &ids).await;
            let mut missing = Vec::new();
            for i in failed {
                match on_board.get(&contents[i]) {
                    Some(item) => results[i] = Ok(item.clone()),
                    None => missing.push(i),
                }
            }
            if !add_again || missing.is_empty() {
                break;
            }
            let ids: Vec<&String> = missing.iter().map(|i| &contents[*i]).collect();
            let again = self.run_ops_in("BoardAdd", adds(&ids), RETRY_BATCH).await;
            for (i, r) in missing.into_iter().zip(again) {
                results[i] = item_id(r);
            }
        }
        results
    }

    /// The board items of those of `contents` (issues and pull requests, by node id)
    /// that are on the board, by content id. None when GitHub can't say.
    pub(super) async fn board_items(
        &self,
        board: &Board,
        contents: &[&String],
    ) -> HashMap<String, String> {
        const QUERY: &str = "query BoardItems($ids: [ID!]!) { nodes(ids: $ids) { \
            ... on Issue { id projectItems(first: 50) { nodes { id project { id } } } } \
            ... on PullRequest { id projectItems(first: 50) { nodes { id project { id } } } } } }";
        let mut found = HashMap::new();
        for chunk in contents.chunks(100) {
            let Ok(reply) = self.api.graphql(QUERY, json!({ "ids": chunk })).await else {
                continue;
            };
            for node in reply.data["nodes"].as_array().into_iter().flatten() {
                let item = node
                    .pointer("/projectItems/nodes")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .find(|i| i.pointer("/project/id").and_then(Value::as_str) == Some(&board.id))
                    .and_then(|i| i.get("id").and_then(Value::as_str));
                if let (Some(id), Some(item)) = (node.get("id").and_then(Value::as_str), item) {
                    found.insert(id.to_owned(), item.to_owned());
                }
            }
        }
        found
    }
}

/// Which of the repository's issues and pull requests [`Tracker::add_to_board`] puts
/// on the board.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AddItems {
    /// These issues or pull requests, by number.
    #[serde(default)]
    pub numbers: Vec<u64>,
    /// Every open issue (no pull request): Add existing issues' default (#2814).
    #[serde(default)]
    pub open_issues: bool,
    /// Every open issue and pull request.
    #[serde(default)]
    pub open: bool,
    /// Every closed issue and closed or merged pull request.
    #[serde(default)]
    pub closed: bool,
}

impl AddItems {
    /// The most numbers one add takes.
    pub const MAX_NUMBERS: usize = 100;

    /// Why it can't be added: it names nothing, or too many numbers.
    pub fn check(&self) -> Result<()> {
        if self.numbers.is_empty() && !self.open_issues && !self.open && !self.closed {
            bail!(
                "say what to add: the open issues not on the board, issue numbers, or \
                 everything"
            );
        }
        if self.numbers.len() > Self::MAX_NUMBERS {
            bail!(
                "{} numbers are more than one add takes: give at most {}",
                self.numbers.len(),
                Self::MAX_NUMBERS
            );
        }
        Ok(())
    }

    /// What it adds, in words: "the open issues", "#2804 and #2805", "every issue and pull
    /// request".
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if !self.numbers.is_empty() {
            let mut numbers: Vec<u64> = self.numbers.clone();
            numbers.sort_unstable();
            numbers.dedup();
            let named: Vec<String> = numbers.iter().map(|n| format!("#{n}")).collect();
            parts.push(and_list(&named));
        }
        if self.open && self.closed {
            parts.push("every issue and pull request".to_owned());
        } else {
            if self.open {
                parts.push("the open issues and pull requests".to_owned());
            } else if self.open_issues {
                parts.push("the open issues".to_owned());
            }
            if self.closed {
                parts.push("the closed issues and pull requests".to_owned());
            }
        }
        and_list(&parts)
    }
}

/// `items` as "a", "a and b" or "a, b and c".
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// `n` `word`s: "1 item", "7 items".
fn count(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// How many of the issues and pull requests (kind, open, status) go to each status, in words:
/// "7 open issues to Ready, 403 closed ones to Done".
fn grouped<'a>(items: impl Iterator<Item = (&'a str, bool, Option<&'a str>)>) -> String {
    const ORDER: [&str; 3] = ["open issue", "open pull request", "closed one"];
    let mut groups: Vec<(&str, Option<&str>, usize)> = Vec::new();
    for (kind, open, status) in items {
        let what = match (kind, open) {
            ("issue", true) => ORDER[0],
            (_, true) => ORDER[1],
            _ => ORDER[2],
        };
        match groups.iter_mut().find(|g| g.0 == what && g.1 == status) {
            Some(group) => group.2 += 1,
            None => groups.push((what, status, 1)),
        }
    }
    groups.sort_by_key(|g| ORDER.iter().position(|o| *o == g.0));
    groups
        .iter()
        .map(|(what, status, n)| match status {
            Some(status) => format!("{} to {status}", count(*n, what)),
            None => count(*n, what),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// " 3 are on the board already.", or nothing for none.
fn on_board_already(n: usize) -> String {
    match n {
        0 => String::new(),
        1 => " 1 is on the board already.".to_owned(),
        n => format!(" {n} are on the board already."),
    }
}

/// An issue or pull request [`Tracker::add_to_board`] put on the board, or found there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Added {
    pub number: u64,
    /// `issue` or `pull_request`.
    pub kind: &'static str,
    pub title: String,
    /// It is open (closed, or merged, when not).
    pub open: bool,
    /// Its status on the board: the one it had, else the one it was given.
    pub status: Option<String>,
    /// It was on the board already.
    pub already: bool,
}

/// What [`Tracker::add_to_board`] did, and what it couldn't do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct AddResult {
    pub added: Vec<Added>,
    pub problems: Vec<String>,
    /// It was stopped before it added them all (see [`Tracker::add_to_board_with`]).
    pub stopped: bool,
}

impl AddResult {
    /// What it did, in words: "Added 410 items: 7 open issues to Ready, 403 closed ones to
    /// Done. 2 are on the board already."
    pub fn summary(&self) -> String {
        let new: Vec<&Added> = self.added.iter().filter(|a| !a.already).collect();
        let what = grouped(new.iter().map(|a| (a.kind, a.open, a.status.as_deref())));
        let mut text = match (new.len(), self.stopped) {
            (0, false) => "Added nothing.".to_owned(),
            (0, true) => "Stopped before adding any.".to_owned(),
            (n, false) => format!("Added {}: {what}.", count(n, "item")),
            (n, true) => format!("Stopped after adding {}: {what}.", count(n, "item")),
        };
        text.push_str(&on_board_already(self.added.len() - new.len()));
        if !self.problems.is_empty() {
            text.push_str(&format!(" {}.", count(self.problems.len(), "problem")));
        }
        text
    }
}

/// What [`Tracker::preview_board_add`] found [`Tracker::add_to_board`] would do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct AddPreview {
    /// How many it would put on the board.
    pub adding: usize,
    /// How many are on it already.
    pub on_board: usize,
    /// In words: "Adds 7 items: 7 open issues to Ready. 2 are on the board already."
    pub text: String,
}

/// An issue or pull request as [`Tracker::add_to_board`] reads it.
struct Candidate {
    id: String,
    number: u64,
    kind: &'static str,
    title: String,
    state: String,
    item: Option<String>,
    status: Option<String>,
}

impl Tracker {
    /// The fields [`Tracker::add_to_board`] reads of an issue or pull request.
    fn candidate_fields(board: &Board) -> String {
        let status = board
            .status
            .as_ref()
            .map(|s| s.name.as_str())
            .unwrap_or("Status");
        format!(
            "id number title state projectItems(first: 20) {{ nodes {{ id project {{ id }} fieldValueByName(name: {}) {{ ... on ProjectV2ItemFieldSingleSelectValue {{ name }} }} }} }}",
            Value::String(status.to_owned())
        )
    }

    fn candidate(v: &Value, board: &Board) -> Option<Candidate> {
        let text = |key: &str| {
            v.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let item = v
            .pointer("/projectItems/nodes")
            .and_then(Value::as_array)?
            .iter()
            .find(|i| i.pointer("/project/id").and_then(Value::as_str) == Some(&board.id))
            .cloned();
        Some(Candidate {
            id: text("id"),
            number: v.get("number")?.as_u64()?,
            kind: match v.get("__typename").and_then(Value::as_str) {
                Some("PullRequest") => "pull_request",
                _ => "issue",
            },
            title: text("title"),
            state: text("state"),
            item: item
                .as_ref()
                .and_then(|i| i.get("id").and_then(Value::as_str).map(str::to_owned)),
            status: item.as_ref().and_then(|i| {
                i.pointer("/fieldValueByName/name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            }),
        })
    }

    /// The board issues and pull requests go on, or why there is none.
    fn add_board(&self) -> Result<&Board> {
        self.board
            .as_ref()
            .with_context(|| match &self.board_problem {
                Some(problem) => format!("the board isn't used: {problem}"),
                None => "the tracker has no board: link it with a project (--project)".to_owned(),
            })
    }

    /// Whether issues can be put on the board: why not.
    pub fn can_add_to_board(&self) -> Result<()> {
        self.add_board().map(|_| ())
    }

    /// The status an issue or pull request without one gets from its state: open issues to
    /// do, open pull requests in review, closed and merged ones done.
    fn status_for(c: &Candidate) -> Status {
        match (c.kind, c.state.as_str()) {
            ("issue", "OPEN") => Status::Todo,
            ("pull_request", "OPEN") => Status::InReview,
            _ => Status::Done,
        }
    }

    /// Says what [`Tracker::add_to_board`] would do with `which` now, without doing it: how
    /// many it would add, to which statuses, and how many are on the board already (#2814).
    pub async fn preview_board_add(&self, which: &AddItems) -> Result<AddPreview> {
        let board = self.add_board()?;
        let found = self.add_candidates(board, which).await?;
        let field = board.status.as_ref();
        let new: Vec<(&str, bool, Option<String>)> = found
            .iter()
            .filter(|c| c.item.is_none())
            .map(|c| {
                let status = field.and_then(|f| f.option_name(Self::status_for(c)));
                (c.kind, c.state == "OPEN", status)
            })
            .collect();
        let adding = new.len();
        let mut text = match adding {
            0 => "Nothing to add.".to_owned(),
            n => format!(
                "Adds {}: {}.",
                count(n, "item"),
                grouped(new.iter().map(|(k, o, s)| (*k, *o, s.as_deref())))
            ),
        };
        let on_board = found.len() - adding;
        text.push_str(&on_board_already(on_board));
        Ok(AddPreview {
            adding,
            on_board,
            text,
        })
    }

    /// Puts issues and pull requests of the repository on the board (see
    /// [`AddItems`]). Those not on it are added, and those without a status get one
    /// from their state: open issues to do, open pull requests in review, closed and
    /// merged ones done. Statuses already set stay, and so do those on the board when only
    /// the open issues not on it are chosen.
    pub async fn add_to_board(&self, which: &AddItems) -> Result<AddResult> {
        self.add_to_board_with(which, &|_, _| true).await
    }

    /// As [`Tracker::add_to_board`], a batch at a time (#2814): before each batch, and once
    /// all are added, `progress` gets how many it has added and of how many. When it answers
    /// false the add stops there, `stopped`, with what it did kept.
    pub async fn add_to_board_with(
        &self,
        which: &AddItems,
        progress: &(dyn Fn(usize, usize) -> bool + Send + Sync),
    ) -> Result<AddResult> {
        let board = self.add_board()?;
        let mut found = self.add_candidates(board, which).await?;
        let already: Vec<bool> = found.iter().map(|c| c.item.is_some()).collect();
        let mut status: Vec<Option<String>> = found.iter().map(|c| c.status.clone()).collect();
        let mut result = AddResult::default();
        // The open issues not on the board leave those on it as they are, as counted.
        let only_new =
            which.open_issues && !which.open && !which.closed && which.numbers.is_empty();
        let unset: Vec<usize> = (0..found.len())
            .filter(|i| !only_new && already[*i] && status[*i].is_none())
            .collect();
        self.give_statuses(&found, &unset, &mut status, &mut result.problems)
            .await;
        let missing: Vec<usize> = (0..found.len()).filter(|i| !already[*i]).collect();
        let total = missing.len();
        let mut done = 0;
        for batch in missing.chunks(BATCH) {
            if !progress(done, total) {
                result.stopped = true;
                break;
            }
            let ids: Vec<String> = batch.iter().map(|i| found[*i].id.clone()).collect();
            let mut put = Vec::new();
            for (&i, item) in batch.iter().zip(self.board_add(&ids).await) {
                match item {
                    Ok(item) => {
                        found[i].item = Some(item);
                        put.push(i);
                    }
                    Err(e) => result.problems.push(format!("#{}: {e:#}", found[i].number)),
                }
            }
            self.give_statuses(&found, &put, &mut status, &mut result.problems)
                .await;
            done += put.len();
        }
        if !result.stopped {
            progress(done, total);
        }
        for (i, c) in found.iter().enumerate() {
            if c.item.is_none() {
                continue;
            }
            result.added.push(Added {
                number: c.number,
                kind: c.kind,
                title: c.title.clone(),
                open: c.state == "OPEN",
                status: status[i].clone(),
                already: already[i],
            });
        }
        Ok(result)
    }

    /// Gives the items of `found` at `indices` the status their state calls for (see
    /// [`Tracker::status_for`]), noting it in `status`, and what failed in `problems`.
    async fn give_statuses(
        &self,
        found: &[Candidate],
        indices: &[usize],
        status: &mut [Option<String>],
        problems: &mut Vec<String>,
    ) {
        let field = self.board.as_ref().and_then(|b| b.status.as_ref());
        let mut ops = Vec::new();
        for &i in indices {
            let c = &found[i];
            let Some(item) = &c.item else {
                continue;
            };
            let wanted = Self::status_for(c);
            if let Some(op) = self.status_op(item, wanted) {
                ops.push(((i, wanted), op));
            }
        }
        if ops.is_empty() {
            return;
        }
        let (given, ops): (Vec<(usize, Status)>, Vec<Op>) = ops.into_iter().unzip();
        for ((i, wanted), r) in given
            .into_iter()
            .zip(self.run_ops("BoardStatuses", ops).await)
        {
            match r {
                Ok(_) => status[i] = field.and_then(|f| f.option_name(wanted)),
                Err(e) => problems.push(format!("#{}'s status: {e:#}", found[i].number)),
            }
        }
    }

    /// The issues and pull requests `which` names, by number, as they are now.
    async fn add_candidates(&self, board: &Board, which: &AddItems) -> Result<Vec<Candidate>> {
        let fields = Self::candidate_fields(board);
        let (owner, name) = self.config.repo.split_once('/').unwrap_or_default();
        let mut found: Vec<Candidate> = Vec::new();
        if !which.numbers.is_empty() {
            let wanted: std::collections::BTreeSet<u64> = which.numbers.iter().copied().collect();
            let query = format!(
                "query ItemsByNumber($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ {} }} }}",
                wanted
                    .iter()
                    .map(|n| format!(
                        "n{n}: issueOrPullRequest(number: {n}) {{ __typename ... on Issue {{ {fields} }} ... on PullRequest {{ {fields} }} }}"
                    ))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            let reply = self
                .api
                .graphql(&query, json!({ "owner": owner, "name": name }))
                .await?;
            for n in &wanted {
                let candidate = reply
                    .data
                    .pointer(&format!("/repository/n{n}"))
                    .and_then(|v| Self::candidate(v, board))
                    .with_context(|| {
                        format!(
                            "there is no issue or pull request #{n} in {} ({})",
                            self.config.repo,
                            reply.error_for(&format!("n{n}"))
                        )
                    })?;
                found.push(candidate);
            }
        }
        let mut lists = Vec::new();
        if which.open {
            lists.extend([("issues", "OPEN"), ("pullRequests", "OPEN")]);
        } else if which.open_issues {
            lists.push(("issues", "OPEN"));
        }
        if which.closed {
            lists.extend([("issues", "CLOSED"), ("pullRequests", "CLOSED, MERGED")]);
        }
        for (connection, states) in lists {
            let query = format!(
                "query RepoItems($owner: String!, $name: String!, $after: String) {{ repository(owner: $owner, name: $name) {{ list: {connection}(first: 100, after: $after, states: [{states}], orderBy: {{ field: CREATED_AT, direction: ASC }}) {{ pageInfo {{ hasNextPage endCursor }} nodes {{ __typename {fields} }} }} }} }}"
            );
            let mut after = Value::Null;
            for _ in 0..10 {
                let data = self
                    .api
                    .graphql(
                        &query,
                        json!({ "owner": owner, "name": name, "after": after }),
                    )
                    .await?
                    .ok()?;
                let list = data
                    .pointer("/repository/list")
                    .cloned()
                    .unwrap_or_default();
                for node in list
                    .get("nodes")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(c) = Self::candidate(node, board)
                        && !found.iter().any(|f| f.number == c.number)
                    {
                        found.push(c);
                    }
                }
                match list
                    .pointer("/pageInfo/hasNextPage")
                    .and_then(Value::as_bool)
                {
                    Some(true) => {
                        after = list
                            .pointer("/pageInfo/endCursor")
                            .cloned()
                            .unwrap_or_default()
                    }
                    _ => break,
                }
            }
        }
        found.sort_by_key(|c| c.number);
        Ok(found)
    }
}

/// Add existing issues as it runs in the agent (#2814): one at a time, going on when the page
/// that started it is left or reloaded, with its progress while it runs and its result once
/// it ends, until the next one starts.
#[derive(Default)]
pub struct BoardAdds {
    now: std::sync::Mutex<Option<BoardAdd>>,
}

/// An add of [`BoardAdds`], as the page shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoardAdd {
    /// The repository whose issues it adds.
    pub repo: String,
    /// What it adds, in words (see [`AddItems::describe`]).
    pub what: String,
    /// `running`, `done`, `stopped` or `failed`.
    pub state: &'static str,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    /// How many it has added, of how many: none while it reads what to add.
    pub done: usize,
    pub total: Option<usize>,
    /// Stop was asked for: it stops before its next batch.
    pub stopping: bool,
    /// What it did, once it ended (see [`AddResult::summary`]).
    pub summary: Option<String>,
    /// What it couldn't do.
    pub problems: Vec<String>,
    /// Why it failed.
    pub error: Option<String>,
}

impl BoardAdds {
    /// The add running now, else the last one.
    pub fn get(&self) -> Option<BoardAdd> {
        self.now.lock().unwrap().clone()
    }

    /// Starts an add of `which` to `repo`'s board at `now_ms`; refused while another runs.
    pub fn begin(&self, repo: &str, which: &AddItems, now_ms: u64) -> Result<BoardAdd> {
        let mut now = self.now.lock().unwrap();
        if now.as_ref().is_some_and(|a| a.state == "running") {
            bail!(
                "issues are being put on the board already: wait for that add to end, or stop it"
            );
        }
        let add = BoardAdd {
            repo: repo.to_owned(),
            what: which.describe(),
            state: "running",
            started_ms: now_ms,
            ended_ms: None,
            done: 0,
            total: None,
            stopping: false,
            summary: None,
            problems: Vec::new(),
            error: None,
        };
        *now = Some(add.clone());
        Ok(add)
    }

    /// Notes how far the running add is: whether it goes on (not once Stop was asked for).
    pub fn progress(&self, done: usize, total: usize) -> bool {
        let mut now = self.now.lock().unwrap();
        let Some(add) = now.as_mut().filter(|a| a.state == "running") else {
            return false;
        };
        add.done = done;
        add.total = Some(total);
        !add.stopping
    }

    /// Asks the running add to stop before its next batch; refused when none runs.
    pub fn stop(&self) -> Result<BoardAdd> {
        let mut now = self.now.lock().unwrap();
        let Some(add) = now.as_mut().filter(|a| a.state == "running") else {
            bail!("no issues are being put on the board now");
        };
        add.stopping = true;
        Ok(add.clone())
    }

    /// Ends the running add at `now_ms` with what it did, or why it failed.
    pub fn end(&self, result: Result<AddResult>, now_ms: u64) -> Option<BoardAdd> {
        let mut now = self.now.lock().unwrap();
        let add = now.as_mut().filter(|a| a.state == "running")?;
        add.ended_ms = Some(now_ms);
        add.stopping = false;
        match result {
            Ok(result) => {
                add.state = if result.stopped { "stopped" } else { "done" };
                add.summary = Some(result.summary());
                add.problems = result.problems;
            }
            Err(e) => {
                add.state = "failed";
                add.error = Some(format!("{e:#}"));
            }
        }
        Some(add.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{Fake, FakeIssue, PLAN, config};
    use crate::tracker::tracking::start_with;
    use std::sync::Mutex;

    #[tokio::test]
    async fn existing_issues_and_pull_requests_go_on_the_board_with_a_status_from_their_state() {
        let issue = |number, open| FakeIssue {
            number,
            open,
            body: format!("Item {number}"),
            ..FakeIssue::default()
        };
        let fake = Fake::with(&[
            FakeIssue {
                pr: true,
                merged: true,
                ..issue(1, false)
            },
            issue(2, true),
            FakeIssue {
                item: Some("PVTI3".into()),
                status: Some("🏗 In progress".into()),
                ..issue(3, true)
            },
            issue(4, false),
            FakeIssue {
                pr: true,
                ..issue(5, true)
            },
        ]);
        let tracker = Tracker::connect(fake.clone(), config()).await.unwrap();
        let open = tracker
            .add_to_board(&AddItems {
                open: true,
                ..AddItems::default()
            })
            .await
            .unwrap();
        let summary = |r: &AddResult| {
            r.added
                .iter()
                .map(|a| {
                    (
                        a.number,
                        a.kind,
                        a.status.clone().unwrap_or_default(),
                        a.already,
                    )
                })
                .collect::<Vec<_>>()
        };
        // Open issues are to do and open pull requests in review; a status set stays.
        assert_eq!(
            summary(&open),
            [
                (2, "issue", "Todo".to_owned(), false),
                (3, "issue", "🏗 In progress".to_owned(), true),
                (5, "pull_request", "👀 In review".to_owned(), false),
            ]
        );
        assert!(open.problems.is_empty(), "{:?}", open.problems);
        assert_eq!(fake.status(2).as_deref(), Some("Todo"));
        assert_eq!(fake.status(3).as_deref(), Some("🏗 In progress"));
        // Closed issues and merged pull requests are done; numbers add to the lists.
        let closed = tracker
            .add_to_board(&AddItems {
                closed: true,
                numbers: vec![2],
                ..AddItems::default()
            })
            .await
            .unwrap();
        assert_eq!(
            summary(&closed),
            [
                (1, "pull_request", "Done".to_owned(), false),
                (2, "issue", "Todo".to_owned(), true),
                (4, "issue", "Done".to_owned(), false),
            ]
        );
        assert_eq!(fake.calls("addProjectV2ItemById").len(), 4);
        // An unknown number says so; without the board it says why.
        let err = tracker
            .add_to_board(&AddItems {
                numbers: vec![9],
                ..AddItems::default()
            })
            .await;
        assert!(err.is_err());
        let no_board = Tracker::connect(
            Arc::new(Fake {
                no_project_scope: true,
                ..Fake::default()
            }),
            config(),
        )
        .await
        .unwrap();
        let err = no_board
            .add_to_board(&AddItems {
                open: true,
                ..AddItems::default()
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("the board isn't used") && err.contains("--scopes project"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn adds_github_answers_with_an_error_are_found_on_the_board_or_made_again() {
        let issue = |number, open, parent| FakeIssue {
            number,
            open,
            parent,
            body: format!("Item {number}"),
            ..FakeIssue::default()
        };
        let every = AddItems {
            open: true,
            closed: true,
            ..AddItems::default()
        };
        let statuses = |fake: &Fake, numbers: std::ops::RangeInclusive<u64>| {
            numbers
                .map(|n| fake.status(n).unwrap_or_default())
                .collect::<Vec<_>>()
        };
        // GitHub carries out the adds but answers with a 502, and the board puts a run's
        // sub-issues on it by itself (so adding them says they're there already): all
        // are on the board, with the statuses their state gives them.
        let fake = Arc::new(Fake {
            issues: Mutex::new(
                [
                    issue(1, true, None),
                    issue(2, true, Some(1)),
                    issue(3, true, Some(1)),
                    issue(4, false, None),
                ]
                .into_iter()
                .map(|i| (i.number, i))
                .collect(),
            ),
            review_column: true,
            auto_add_sub_issues: true,
            add_failures: Mutex::new([true].into()),
            ..Fake::default()
        });
        let tracker = Tracker::connect(fake.clone(), config()).await.unwrap();
        let added = tracker.add_to_board(&every).await.unwrap();
        assert!(added.problems.is_empty(), "{:?}", added.problems);
        assert!(added.added.iter().all(|a| !a.already));
        assert_eq!(statuses(&fake, 1..=4), ["Todo", "Todo", "Todo", "Done"]);
        assert_eq!(
            *fake.add_requests.lock().unwrap(),
            [4],
            "found, not made again"
        );

        // A 502 for adds GitHub didn't carry out: made again, a few to a request.
        let fake = Fake::with(&(1..=7).map(|n| issue(n, true, None)).collect::<Vec<_>>());
        fake.add_failures.lock().unwrap().push_back(false);
        let tracker = Tracker::connect(fake.clone(), config()).await.unwrap();
        let added = tracker.add_to_board(&every).await.unwrap();
        assert!(added.problems.is_empty(), "{:?}", added.problems);
        assert_eq!(statuses(&fake, 1..=7), ["Todo"; 7]);
        assert_eq!(*fake.add_requests.lock().unwrap(), [7, 5, 2]);

        // Adds that keep failing are each a problem, once, and none counts as added.
        let fake = Fake::with(&[issue(1, true, None), issue(2, false, None)]);
        fake.add_failures
            .lock()
            .unwrap()
            .extend([false, false, false]);
        let tracker = Tracker::connect(fake.clone(), config()).await.unwrap();
        let seen = Mutex::new(Vec::new());
        let added = tracker
            .add_to_board_with(&every, &|done, total| {
                seen.lock().unwrap().push((done, total));
                true
            })
            .await
            .unwrap();
        assert_eq!(*seen.lock().unwrap(), [(0, 2), (0, 2)]);
        assert_eq!(added.problems.len(), 2, "{:?}", added.problems);
        assert!(added.problems[0].starts_with("#1: ") && added.problems[0].contains("HTTP 502"));
        assert!(added.added.is_empty());
        assert_eq!(*fake.add_requests.lock().unwrap(), [2, 2]);
    }

    #[tokio::test]
    async fn add_existing_issues_counts_first_and_adds_only_the_open_issues_or_numbers_chosen() {
        let issue = |number, open| FakeIssue {
            number,
            open,
            body: format!("Item {number}"),
            ..FakeIssue::default()
        };
        let fake = Fake::with(&[
            issue(1, true),
            FakeIssue {
                item: Some("PVTI2".into()),
                status: Some("Todo".into()),
                ..issue(2, true)
            },
            issue(3, false),
            FakeIssue {
                pr: true,
                ..issue(4, true)
            },
            issue(2804, true),
            issue(2805, false),
            FakeIssue {
                item: Some("PVTI6".into()),
                ..issue(6, true)
            },
        ]);
        let tracker = Tracker::connect(fake.clone(), config()).await.unwrap();
        let adds = || fake.calls("addProjectV2ItemById").len();

        // The default: the open issues not on the board, counted before anything is added.
        let open_issues = AddItems {
            open_issues: true,
            ..AddItems::default()
        };
        assert_eq!(open_issues.describe(), "the open issues");
        let preview = tracker.preview_board_add(&open_issues).await.unwrap();
        assert_eq!(
            preview,
            AddPreview {
                adding: 2,
                on_board: 2,
                text: "Adds 2 items: 2 open issues to Todo. 2 are on the board already.".into(),
            }
        );
        assert_eq!(adds(), 0, "counting adds nothing");
        let added = tracker.add_to_board(&open_issues).await.unwrap();
        let numbers = |r: &AddResult| r.added.iter().map(|a| a.number).collect::<Vec<_>>();
        assert_eq!(numbers(&added), [1, 2, 6, 2804]);
        assert_eq!(
            added.summary(),
            "Added 2 items: 2 open issues to Todo. 2 are on the board already."
        );
        assert_eq!(adds(), 2);
        // No closed issue and no pull request, and one on the board without a status keeps
        // none, as counted.
        assert_eq!((fake.status(3), fake.status(4)), (None, None));
        assert_eq!(fake.status(6), None);

        // Typed numbers: those only, each once.
        let typed = AddItems {
            numbers: vec![2805, 2804, 2805],
            ..AddItems::default()
        };
        assert_eq!(typed.describe(), "#2804 and #2805");
        assert_eq!(
            tracker.preview_board_add(&typed).await.unwrap().text,
            "Adds 1 item: 1 closed one to Done. 1 is on the board already."
        );
        let added = tracker.add_to_board(&typed).await.unwrap();
        assert_eq!(numbers(&added), [2804, 2805]);
        assert_eq!(fake.status(2805).as_deref(), Some("Done"));
        assert_eq!(adds(), 3);
        assert_eq!(
            tracker.preview_board_add(&typed).await.unwrap().text,
            "Nothing to add. 2 are on the board already."
        );

        // Nothing chosen, or more numbers than one add takes, is refused.
        assert!(AddItems::default().check().is_err());
        let many = AddItems {
            numbers: (1..=101).collect(),
            ..AddItems::default()
        };
        assert!(
            many.check()
                .unwrap_err()
                .to_string()
                .contains("at most 100")
        );
        assert!(typed.check().is_ok());
    }

    #[tokio::test]
    async fn add_existing_issues_says_its_progress_by_batch_and_stops_when_asked() {
        // 45 issues, every ninth closed.
        let fake = Fake::with(
            &(1..=45)
                .map(|number| FakeIssue {
                    number,
                    open: number % 9 != 0,
                    body: format!("Item {number}"),
                    ..FakeIssue::default()
                })
                .collect::<Vec<_>>(),
        );
        let tracker = Tracker::connect(fake.clone(), config()).await.unwrap();
        let every = AddItems {
            open: true,
            closed: true,
            ..AddItems::default()
        };
        // Asked to stop once 20 are added: the next batch isn't added.
        let seen = Mutex::new(Vec::new());
        let stopped = tracker
            .add_to_board_with(&every, &|done, total| {
                seen.lock().unwrap().push((done, total));
                done < 20
            })
            .await
            .unwrap();
        assert_eq!(*seen.lock().unwrap(), [(0, 45), (20, 45)]);
        assert!(stopped.stopped);
        assert_eq!(stopped.added.len(), 20);
        assert_eq!(fake.calls("addProjectV2ItemById").len(), 20);
        assert_eq!(fake.status(21), None);
        assert_eq!(
            stopped.summary(),
            "Stopped after adding 20 items: 18 open issues to Todo, 2 closed ones to Done."
        );

        // Again: the rest, batch by batch, to the end.
        assert_eq!(
            tracker.preview_board_add(&every).await.unwrap().text,
            "Adds 25 items: 22 open issues to Todo, 3 closed ones to Done. 20 are on the board \
             already."
        );
        let seen = Mutex::new(Vec::new());
        let rest = tracker
            .add_to_board_with(&every, &|done, total| {
                seen.lock().unwrap().push((done, total));
                true
            })
            .await
            .unwrap();
        assert_eq!(*seen.lock().unwrap(), [(0, 25), (20, 25), (25, 25)]);
        assert!(!rest.stopped);
        assert_eq!(
            rest.summary(),
            "Added 25 items: 22 open issues to Todo, 3 closed ones to Done. 20 are on the board \
             already."
        );
        assert_eq!(fake.status(45).as_deref(), Some("Done"));
    }

    #[test]
    fn one_board_add_runs_at_a_time_and_keeps_its_result_once_it_ends() {
        let adds = BoardAdds::default();
        let every = AddItems {
            open: true,
            closed: true,
            ..AddItems::default()
        };
        assert_eq!(adds.get(), None);
        assert!(adds.stop().is_err(), "none runs");
        let add = adds.begin("acme/app", &every, 1_000).unwrap();
        assert_eq!(
            (add.state, add.what.as_str(), add.total),
            ("running", "every issue and pull request", None)
        );
        assert!(
            adds.begin("acme/app", &every, 2_000).is_err(),
            "one at a time"
        );
        assert!(adds.progress(20, 410));
        assert_eq!(adds.get().map(|a| (a.done, a.total)), Some((20, Some(410))));
        // Stop: the add hears it at its next batch, and ends stopped with what it did.
        assert!(adds.stop().unwrap().stopping);
        assert!(!adds.progress(40, 410));
        let result = AddResult {
            added: vec![Added {
                number: 7,
                kind: "issue",
                title: "Seven".into(),
                open: true,
                status: Some("Todo".into()),
                already: false,
            }],
            problems: vec!["#8: HTTP 502".into()],
            stopped: true,
        };
        let ended = adds.end(Ok(result), 3_000).unwrap();
        assert_eq!(
            (ended.state, ended.ended_ms, ended.stopping),
            ("stopped", Some(3_000), false)
        );
        assert_eq!(
            ended.summary.as_deref(),
            Some("Stopped after adding 1 item: 1 open issue to Todo. 1 problem.")
        );
        assert_eq!(ended.problems, ["#8: HTTP 502"]);
        // Kept until the next one starts, which may start now.
        assert_eq!(adds.get(), Some(ended));
        assert!(adds.stop().is_err());
        adds.begin("acme/app", &every, 4_000).unwrap();
        let failed = adds
            .end(Err(anyhow::anyhow!("GitHub is down")), 5_000)
            .unwrap();
        assert_eq!(
            (failed.state, failed.error.as_deref()),
            ("failed", Some("GitHub is down"))
        );
    }

    #[tokio::test]
    async fn a_board_that_puts_sub_issues_on_itself_still_gets_the_steps_fields() {
        let fake = Arc::new(Fake {
            review_column: true,
            auto_add_sub_issues: true,
            ..Fake::default()
        });
        let plan = Plan::parse(PLAN).unwrap();
        let tracking = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        assert!(
            tracking.tracked.problems.is_empty(),
            "{:?}",
            tracking.tracked.problems
        );
        assert_eq!(fake.status(1).as_deref(), Some("🏗 In progress"));
        for step in 2..=4 {
            assert_eq!(
                fake.status(step).as_deref(),
                Some("Todo"),
                "step issue #{step}"
            );
        }
        let agents = fake
            .calls("updateProjectV2ItemFieldValue")
            .iter()
            .filter(|c| c.pointer("/value/text").is_some())
            .count();
        assert_eq!(agents, 4, "the run's agent and each step's");
    }
}
