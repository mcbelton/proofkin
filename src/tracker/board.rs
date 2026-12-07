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
    async fn board_items(&self, board: &Board, contents: &[&String]) -> HashMap<String, String> {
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
    /// Every open issue and pull request.
    #[serde(default)]
    pub open: bool,
    /// Every closed issue and closed or merged pull request.
    #[serde(default)]
    pub closed: bool,
}

/// An issue or pull request [`Tracker::add_to_board`] put on the board, or found there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Added {
    pub number: u64,
    /// `issue` or `pull_request`.
    pub kind: &'static str,
    pub title: String,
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

    /// Puts issues and pull requests of the repository on the board (see
    /// [`AddItems`]). Those not on it are added, and those without a status get one
    /// from their state: open issues to do, open pull requests in review, closed and
    /// merged ones done. Statuses already set stay.
    pub async fn add_to_board(&self, which: &AddItems) -> Result<AddResult> {
        let board = self
            .board
            .as_ref()
            .with_context(|| match &self.board_problem {
                Some(problem) => format!("the board isn't used: {problem}"),
                None => "the tracker has no board: link it with a project (--project)".to_owned(),
            })?;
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
        let already: Vec<bool> = found.iter().map(|c| c.item.is_some()).collect();
        let mut result = AddResult::default();
        let missing: Vec<usize> = (0..found.len()).filter(|i| !already[*i]).collect();
        let ids: Vec<String> = missing.iter().map(|i| found[*i].id.clone()).collect();
        for (i, item) in missing.into_iter().zip(self.board_add(&ids).await) {
            match item {
                Ok(item) => found[i].item = Some(item),
                Err(e) => result.problems.push(format!("#{}: {e:#}", found[i].number)),
            }
        }
        let field = board.status.as_ref();
        let mut ops = Vec::new();
        for (i, c) in found.iter().enumerate() {
            let Some(item) = &c.item else {
                continue;
            };
            let mut status = c.status.clone();
            if status.is_none() {
                let wanted = match (c.kind, c.state.as_str()) {
                    ("issue", "OPEN") => Status::Todo,
                    ("pull_request", "OPEN") => Status::InReview,
                    _ => Status::Done,
                };
                if let Some(op) = self.status_op(item, wanted) {
                    ops.push((c.number, op));
                    status = field.and_then(|f| f.option_name(wanted));
                }
            }
            result.added.push(Added {
                number: c.number,
                kind: c.kind,
                title: c.title.clone(),
                status,
                already: already[i],
            });
        }
        let (numbers, ops): (Vec<u64>, Vec<Op>) = ops.into_iter().unzip();
        for (n, r) in numbers
            .into_iter()
            .zip(self.run_ops("BoardStatuses", ops).await)
        {
            if let Err(e) = r {
                result.problems.push(format!("#{n}'s status: {e:#}"));
            }
        }
        Ok(result)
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

        // Adds that keep failing are each a problem, once.
        let fake = Fake::with(&[issue(1, true, None), issue(2, false, None)]);
        fake.add_failures
            .lock()
            .unwrap()
            .extend([false, false, false]);
        let tracker = Tracker::connect(fake.clone(), config()).await.unwrap();
        let added = tracker.add_to_board(&every).await.unwrap();
        assert_eq!(added.problems.len(), 2, "{:?}", added.problems);
        assert!(added.problems[0].starts_with("#1: ") && added.problems[0].contains("HTTP 502"));
        assert!(added.added.is_empty());
        assert_eq!(*fake.add_requests.lock().unwrap(), [2, 2]);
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
