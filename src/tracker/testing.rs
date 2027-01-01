//! Helpers the tests of the tracker's modules share: a fake GitHub, a plan and step states.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::guard::{Place, Readers, Visibility};
use super::*;

/// Who can read each tracker and repository (by `host/owner/repo`, or `ado:<org>/<project>`
/// for Azure DevOps), as the privacy guard reads it, and how often it was asked.
#[derive(Default)]
pub(super) struct Seen {
    readers: Mutex<HashMap<String, Readers>>,
    asked: AtomicUsize,
}

impl Seen {
    pub(super) fn new(known: &[(&str, Readers)]) -> Self {
        let seen = Self::default();
        for (name, readers) in known {
            seen.set(name, *readers);
        }
        seen
    }

    /// Changes who can read `name` from now on.
    pub(super) fn set(&self, name: &str, readers: Readers) {
        self.readers
            .lock()
            .unwrap()
            .insert(name.to_owned(), readers);
    }

    pub(super) fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Visibility for Seen {
    async fn place(&self, place: &Place) -> Result<Readers> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.readers
            .lock()
            .unwrap()
            .get(&place.to_string())
            .copied()
            .with_context(|| format!("{place} can't be read"))
    }
}

/// The repositories of a run whose folders are all in `repo`.
pub(super) fn known(repo: &crate::repo_account::RepoRef) -> WorkRepos {
    WorkRepos {
        known: vec![repo.clone()],
        ..WorkRepos::default()
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct FakeIssue {
    pub(super) number: u64,
    pub(super) title: String,
    pub(super) open: bool,
    /// Why it was closed, as closeIssue's stateReason (none, if closed: completed).
    pub(super) reason: Option<String>,
    /// How many times it was reopened, each an event of its own.
    pub(super) reopens: u64,
    pub(super) body: String,
    pub(super) parent: Option<u64>,
    pub(super) parent_repo: Option<&'static str>,
    pub(super) item: Option<String>,
    pub(super) status: Option<String>,
    /// Its item's Agent field.
    pub(super) agent: Option<String>,
    /// A pull request (merged, if closed and `merged`).
    pub(super) pr: bool,
    pub(super) merged: bool,
    /// The pull requests that will close it.
    pub(super) closed_by: Vec<u64>,
    /// The ids of its labels and issue type.
    pub(super) labels: Vec<String>,
    pub(super) issue_type: Option<String>,
    /// Its comments: their text, and whether the account wrote them (else someone
    /// who can't push to the repository did).
    pub(super) comments: Vec<(String, bool)>,
    /// Its plan records, as last edited, and the comments saying a step started on it
    /// (neither is in `comments`).
    pub(super) records: Vec<String>,
    pub(super) starts: Vec<String>,
    /// Who filed it, and their association with the repository; none: the account, its
    /// owner.
    pub(super) author: Option<(&'static str, &'static str)>,
}

/// GitHub as far as tracking uses it: issues, sub-issues and a board, with every
/// mutation recorded as `field input`.
#[derive(Default)]
pub(super) struct Fake {
    pub(super) issues: Mutex<BTreeMap<u64, FakeIssue>>,
    pub(super) calls: Mutex<Vec<(String, Value)>>,
    pub(super) no_project_scope: bool,
    pub(super) review_column: bool,
    /// The board's statuses are Proofkin's: Backlog, Ready, In Progress, In review and Done
    /// (else Todo, In progress, In review and Done).
    pub(super) ready_board: bool,
    /// The issues its runs work on now (runs in other tests have their own).
    pub(super) working: WorkingIssues,
    /// The next requests that add to the board fail with a 502, having carried out
    /// their adds (true) or not (false).
    pub(super) add_failures: Mutex<std::collections::VecDeque<bool>>,
    /// How many adds each request to add to the board had.
    pub(super) add_requests: Mutex<Vec<usize>>,
    /// The board puts an issue's sub-issues on it when the issue goes on it, and
    /// adding one that is on it then fails (GitHub's Auto-add sub-issues workflow).
    pub(super) auto_add_sub_issues: bool,
    /// The board closes an issue whose status is set to Done (GitHub's Auto-close
    /// issue workflow).
    pub(super) auto_close_done: bool,
    /// The repository's labels, `(id, name)`.
    pub(super) labels: Mutex<Vec<(String, String)>>,
    /// Its issue types' names (none: it has no issue types).
    pub(super) issue_types: Option<Vec<&'static str>>,
    /// Making a label fails.
    pub(super) label_fails: bool,
    /// Creating an issue with a label or an issue type fails.
    pub(super) refuse_marks: bool,
    /// Issues GitHub refuses comments on, by number.
    pub(super) refuse_comments: Vec<u64>,
    /// Each listed close fails once, before it changes the issue.
    pub(super) fail_closes: Mutex<Vec<u64>>,
    /// Issues whose board status GitHub refuses to set, by number.
    pub(super) refuse_statuses: Mutex<Vec<u64>>,
    /// Issues GitHub refuses to make, by title: why, and it answers `issue: null`.
    pub(super) refuse_titles: Vec<(&'static str, &'static str)>,
    /// Issues GitHub makes, by title, but answers with an error of their own saying it failed
    /// (`.1`) and `issue: null`, as when it fails while making them.
    pub(super) failed_titles: Vec<(&'static str, &'static str)>,
    pub(super) foreign: Option<(&'static str, u64, u64)>,
    pub(super) refuse_foreign_link: bool,
    /// Each edit of a plan record: when, and its text.
    pub(super) edits: Mutex<Vec<(tokio::time::Instant, String)>>,
    /// The account's pacer (none: what the tracker creates isn't spaced).
    pub(super) pacer: Option<Arc<Pacer>>,
    /// Each request that creates content (issues, sub-issue and blocked-by links, comments,
    /// labels), refused or not: when it came, and how much it creates.
    pub(super) content: Mutex<Vec<(tokio::time::Instant, usize)>>,
    /// GitHub refuses the next requests that create content as submitted too quickly: it
    /// makes their first `.0` mutations and refuses the next (those after it get no data
    /// and no error), or the whole request when `.0` is 0, asking to wait `.1` (none: it
    /// doesn't say).
    pub(super) too_quick: Mutex<std::collections::VecDeque<(usize, Option<Duration>)>>,
    /// Issues GitHub doesn't make the first time it is asked to, by title: it refuses them as
    /// submitted too quickly (true), or answers them with no data and no error (false), as it
    /// may beside such a refusal, asking to wait `quick_wait` (none: it doesn't say).
    pub(super) quick_titles: Mutex<Vec<(String, bool)>>,
    pub(super) quick_wait: Option<Duration>,
    /// The next requests that create issues: each goes through (none), or fails as a whole as
    /// [`CreateFailure`] says, as GitHub may fail one it carried out in part.
    pub(super) create_failures: Mutex<std::collections::VecDeque<Option<CreateFailure>>>,
    /// Whether each of the next reads of issues fails (true), GitHub not answering it, or not.
    pub(super) read_failures: Mutex<std::collections::VecDeque<bool>>,
    /// GitHub refuses to make an issue assigned to someone, refusing the assignee.
    pub(super) refuse_assignee: bool,
    /// GitHub makes and links the issue that gives a parent its 100th sub-issue, but answers
    /// it as refused, the parent being full, with no issue (#1774).
    pub(super) refuse_filling: bool,
    /// GitHub makes the issues it refuses as their parent is full, without the parent, and
    /// answers each with it beside the refusal (#1774).
    pub(super) full_unlinked: bool,
    /// The account GitHub answers as, `(id, login)` (none: alice, `U1`).
    pub(super) viewer: Option<(&'static str, &'static str)>,
    /// How many times issues' comments were read.
    pub(super) comment_reads: std::sync::atomic::AtomicUsize,
    /// What the agent's hub publishes as issues' comments are next read, as a comment added
    /// meanwhile.
    pub(super) comment_during_read: Mutex<Option<crate::github_events::GithubEvent>>,
    /// The host it is (none: github.com).
    pub(super) host: Option<&'static str>,
}

/// How GitHub fails a request that creates issues (see [`Fake::create_failures`]): it makes the
/// first `.0` issues, then fails saying `.1`, answering an error for the whole request and no
/// data (`.2`) or not at all (the GitHub CLI fails).
pub(super) type CreateFailure = (usize, &'static str, bool);

/// What the GitHub CLI says when it can't reach GitHub.
pub(super) const TLS_TIMEOUT: &str = concat!(
    "the GitHub CLI failed: Post \"https://api.github.com/graphql\": ",
    "net/http: TLS handshake timeout",
);

/// What GitHub answers to an issue whose assignee it refuses.
const UNASSIGNABLE: &str = "alice can't be assigned to issues in this repository";

/// What GitHub answers to a 101st sub-issue.
const FULL: &str = "Parent cannot have more than 100 sub-issues";

/// The mutations that create content, which GitHub limits.
const CONTENT: [&str; 5] = [
    "createIssue",
    "addSubIssue",
    "addBlockedBy",
    "addComment",
    "createLabel",
];

/// What GitHub says of content created too fast (a secondary rate limit).
const TOO_QUICK: &str = "was submitted too quickly";

const STATUSES: &[(&str, &str)] = &[
    ("o-todo", "Todo"),
    ("o-prog", "🏗 In progress"),
    ("o-rev", "👀 In review"),
    ("o-done", "Done"),
];

/// Proofkin's board's statuses (see [`Fake::ready_board`]).
const READY_STATUSES: &[(&str, &str)] = &[
    ("o-backlog", "Backlog"),
    ("o-ready", "Ready"),
    ("o-prog", "In Progress"),
    ("o-rev", "In review"),
    ("o-done", "Done"),
];

impl Fake {
    fn statuses(&self) -> &'static [(&'static str, &'static str)] {
        if self.ready_board {
            READY_STATUSES
        } else {
            STATUSES
        }
    }

    pub(super) fn with(issues: &[FakeIssue]) -> Arc<Fake> {
        Arc::new(Fake {
            issues: Mutex::new(issues.iter().map(|i| (i.number, i.clone())).collect()),
            review_column: true,
            ..Fake::default()
        })
    }

    /// [`Fake::with`], on a board with Proofkin's statuses (see [`Fake::ready_board`]).
    pub(super) fn ready(issues: &[FakeIssue]) -> Arc<Fake> {
        Arc::new(Fake {
            issues: Mutex::new(issues.iter().map(|i| (i.number, i.clone())).collect()),
            review_column: true,
            ready_board: true,
            ..Fake::default()
        })
    }

    /// A repository with `labels`, `(id, name)`, and issue types named `types`.
    pub(super) fn marked(labels: &[(&str, &str)], types: Option<Vec<&'static str>>) -> Fake {
        let labels = labels
            .iter()
            .map(|(id, name)| ((*id).to_owned(), (*name).to_owned()))
            .collect();
        Fake {
            labels: Mutex::new(labels),
            issue_types: types,
            ..Fake::default()
        }
    }

    fn reopen_events(i: &FakeIssue) -> Value {
        let last =
            (i.reopens > 0).then(|| json!({ "id": format!("RE{}-{}", i.number, i.reopens) }));
        json!({ "nodes": last.into_iter().collect::<Vec<_>>() })
    }

    /// Someone reopens issue `n`.
    pub(super) fn reopen(&self, n: u64) {
        let mut issues = self.issues.lock().unwrap();
        let issue = issues.get_mut(&n).unwrap();
        issue.open = true;
        issue.reason = Some("REOPENED".into());
        issue.reopens += 1;
    }

    fn issue_json(&self, n: u64) -> Value {
        let issues = self.issues.lock().unwrap();
        let Some(i) = issues.get(&n) else {
            return Value::Null;
        };
        let subs: Vec<&FakeIssue> = issues.values().filter(|s| s.parent == Some(n)).collect();
        let node = |i: &FakeIssue| {
            let mut node = json!({ "id": format!("I{}", i.number), "number": i.number, "title": i.title, "url": format!("https://github.com/acme/app/issues/{}", i.number),
                    "state": if i.open { "OPEN" } else { "CLOSED" }, "body": i.body,
                    "stateReason": if i.open { i.reason.as_deref() } else { Some(i.reason.as_deref().unwrap_or("COMPLETED")) } });
            if let Some((repo, number, stored)) =
                self.foreign.filter(|(_, _, stored)| *stored == i.number)
            {
                node["number"] = json!(number);
                node["repository"] = json!({"nameWithOwner": repo});
                node["url"] = json!(
                    node["url"]
                        .as_str()
                        .unwrap()
                        .replace("acme/app", repo)
                        .replace(&format!("/issues/{stored}"), &format!("/issues/{number}"))
                );
            }
            node
        };
        let mut v = node(i);
        v["timelineItems"] = Fake::reopen_events(i);
        v["parent"] = i
            .parent
            .map(|p| json!({ "number": p, "repository": { "nameWithOwner": i.parent_repo } }))
            .unwrap_or(Value::Null);
        v["subIssues"] = json!({ "nodes": subs.iter().map(|s| node(s)).collect::<Vec<_>>() });
        v["subIssuesSummary"] =
            json!({ "total": subs.len(), "completed": subs.iter().filter(|s| !s.open).count() });
        v["projectItems"] = json!({ "nodes": i.item.iter().map(|item| json!({ "id": item, "project": { "id": "P1" },
            "fieldValueByName": i.status.as_ref().map(|s| json!({ "name": s })).unwrap_or(Value::Null) })).collect::<Vec<_>>() });
        v
    }

    /// An issue and its sub-issues as the `Waiting` query reads them.
    fn waiting_json(&self, n: u64) -> Value {
        let issues = self.issues.lock().unwrap();
        let Some(i) = issues.get(&n) else {
            return Value::Null;
        };
        let node = |i: &FakeIssue| {
            let title = if i.title.is_empty() {
                &i.body
            } else {
                &i.title
            };
            json!({ "number": i.number, "title": title, "state": if i.open { "OPEN" } else { "CLOSED" },
                    "url": format!("https://github.com/acme/app/issues/{}", i.number),
                    "closedByPullRequestsReferences": { "nodes": i.closed_by.iter().map(|p| json!({ "number": p })).collect::<Vec<_>>() } })
        };
        let mut v = node(i);
        v["subIssues"] = json!({ "nodes": issues.values().filter(|s| s.parent == Some(n)).map(node).collect::<Vec<_>>() });
        v
    }

    fn number(id: &str) -> u64 {
        id.trim_start_matches('I').parse().unwrap()
    }

    fn state(i: &FakeIssue) -> &'static str {
        match (i.open, i.pr && i.merged) {
            (true, _) => "OPEN",
            (false, true) => "MERGED",
            (false, false) => "CLOSED",
        }
    }

    /// An issue or pull request as `issueOrPullRequest` and the lists answer.
    fn item_json(&self, n: u64) -> Value {
        let issues = self.issues.lock().unwrap();
        let Some(i) = issues.get(&n) else {
            return Value::Null;
        };
        json!({
            "__typename": if i.pr { "PullRequest" } else { "Issue" },
            "id": format!("I{n}"), "number": n, "title": i.body, "state": Fake::state(i),
            "projectItems": { "nodes": i.item.iter().map(|item| json!({ "id": item, "project": { "id": "P1" },
                "fieldValueByName": i.status.as_ref().map(|s| json!({ "name": s })).unwrap_or(Value::Null) })).collect::<Vec<_>>() },
        })
    }

    fn mutate(&self, field: &str, input: &Value) -> Value {
        // Plan records and the comments saying a step started are recorded apart, so
        // the tests of other comments see the comments they did.
        let body = input["body"].as_str().unwrap_or_default();
        let field = match field {
            "addComment" if body.contains(PLAN_RECORD_MARKER) => "planRecord",
            "addComment" if body.contains(STEP_START_MARKER) => "stepStart",
            _ => field,
        };
        self.calls
            .lock()
            .unwrap()
            .push((field.to_owned(), input.clone()));
        let mut issues = self.issues.lock().unwrap();
        let s = |key: &str| input[key].as_str().unwrap_or_default().to_owned();
        let marked = input.get("labelIds").is_some() || input.get("issueTypeId").is_some();
        let parent = match field {
            "createIssue" => input
                .get("parentIssueId")
                .and_then(Value::as_str)
                .map(Fake::number),
            "addSubIssue" => Some(Fake::number(&s("issueId"))),
            _ => None,
        };
        // GitHub refuses an issue a 101st sub-issue.
        fn subs(issues: &BTreeMap<u64, FakeIssue>, parent: u64) -> usize {
            issues.values().filter(|i| i.parent == Some(parent)).count()
        }
        let full = parent.is_some_and(|p| subs(&issues, p) >= 100);
        let refused = self
            .refuse_titles
            .iter()
            .find(|(title, _)| *title == input["title"])
            .map(|(_, why)| *why);
        match field {
            "createIssue" if self.refuse_assignee && input.get("assigneeIds").is_some() => {
                json!({ "__error": UNASSIGNABLE, "__data": { "issue": null } })
            }
            "createIssue" if self.refuse_marks && marked => {
                json!({ "__error": "Resource not accessible by integration" })
            }
            "createIssue" if full && !self.full_unlinked => {
                json!({ "__error": FULL, "__data": { "issue": null } })
            }
            "createIssue" if refused.is_some() => {
                json!({ "__error": refused, "__data": { "issue": null } })
            }
            "createIssue" => {
                let number = issues.keys().max().copied().unwrap_or(0) + 1;
                let labels = input
                    .get("labelIds")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                issues.insert(
                    number,
                    FakeIssue {
                        number,
                        title: s("title"),
                        open: true,
                        body: s("body"),
                        parent: parent.filter(|_| !full),
                        labels,
                        issue_type: input
                            .get("issueTypeId")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        ..FakeIssue::default()
                    },
                );
                let made = json!({ "issue": { "id": format!("I{number}"), "number": number, "url": format!("https://github.com/acme/app/issues/{number}") } });
                if full {
                    return json!({ "__error": FULL, "__data": made });
                }
                if self.refuse_filling && parent.is_some_and(|p| subs(&issues, p) == 100) {
                    return json!({ "__error": FULL, "__data": { "issue": null } });
                }
                let failed = self
                    .failed_titles
                    .iter()
                    .find(|(t, _)| *t == input["title"]);
                if let Some((_, why)) = failed {
                    return json!({ "__error": why, "__data": { "issue": null } });
                }
                made
            }
            "addSubIssue" if self.refuse_foreign_link => {
                json!({ "__error": "issues must have the same owner" })
            }
            "addSubIssue" if full => json!({ "__error": FULL }),
            "addSubIssue" => {
                let child = Fake::number(&s("subIssueId"));
                issues.get_mut(&child).unwrap().parent = parent;
                json!({ "subIssue": { "id": s("subIssueId") } })
            }
            "addComment" => {
                let n: u64 = s("subjectId").trim_start_matches('I').parse().unwrap_or(0);
                if self.refuse_comments.contains(&n) {
                    return json!({ "__error": "Something went wrong while executing your query" });
                }
                if let Some(issue) = issues.get_mut(&n) {
                    issue.comments.push((s("body"), true));
                }
                json!({ "clientMutationId": null })
            }
            "planRecord" | "stepStart" => {
                let n: u64 = s("subjectId").trim_start_matches('I').parse().unwrap_or(0);
                let mut k = 0;
                if let Some(issue) = issues.get_mut(&n) {
                    let list = if field == "planRecord" {
                        &mut issue.records
                    } else {
                        &mut issue.starts
                    };
                    list.push(s("body"));
                    k = list.len() - 1;
                }
                json!({ "clientMutationId": null, "commentEdge": { "node": {
                    "id": format!("IC{n}_{field}{k}"),
                    "url": format!("https://github.com/acme/app/issues/{n}#issuecomment-{}", 1000 + k),
                } } })
            }
            "updateIssueComment" => {
                let id = s("id");
                let (n, k) = id
                    .trim_start_matches("IC")
                    .split_once("_planRecord")
                    .unwrap();
                let (n, k): (u64, usize) = (n.parse().unwrap(), k.parse().unwrap());
                if let Some(record) = issues.get_mut(&n).and_then(|i| i.records.get_mut(k)) {
                    *record = s("body");
                }
                self.edits
                    .lock()
                    .unwrap()
                    .push((tokio::time::Instant::now(), s("body")));
                json!({ "clientMutationId": null })
            }
            "addProjectV2ItemById" => {
                let n = Fake::number(&s("contentId"));
                if self.auto_add_sub_issues && issues[&n].item.is_some() {
                    return json!({ "__error": "Content already exists in this project" });
                }
                let item = format!("PVTI{n}");
                issues.get_mut(&n).unwrap().item = Some(item.clone());
                if self.auto_add_sub_issues {
                    for sub in issues
                        .values_mut()
                        .filter(|i| i.parent == Some(n) && i.item.is_none())
                    {
                        sub.item = Some(format!("PVTI{}", sub.number));
                    }
                }
                json!({ "item": { "id": item } })
            }
            "updateProjectV2ItemFieldValue" => {
                let n: u64 = s("itemId").trim_start_matches("PVTI").parse().unwrap();
                if let Some(option) = input
                    .pointer("/value/singleSelectOptionId")
                    .and_then(Value::as_str)
                {
                    if self.refuse_statuses.lock().unwrap().contains(&n) {
                        return json!({ "__error": "Something went wrong while executing your query" });
                    }
                    let name = self.statuses().iter().find(|(id, _)| *id == option);
                    let issue = issues.get_mut(&n).unwrap();
                    issue.status = Some(name.unwrap().1.to_owned());
                    if self.auto_close_done && option == "o-done" {
                        issue.open = false;
                    }
                }
                if let Some(agent) = input.pointer("/value/text").and_then(Value::as_str)
                    && let Some(issue) = issues.get_mut(&n)
                {
                    issue.agent = Some(agent.to_owned());
                }
                json!({ "clientMutationId": null })
            }
            "clearProjectV2ItemFieldValue" if input["fieldId"] == "F-agent" => {
                let n: u64 = s("itemId").trim_start_matches("PVTI").parse().unwrap();
                if let Some(issue) = issues.get_mut(&n) {
                    issue.agent = None;
                }
                json!({ "clientMutationId": null })
            }
            "closeIssue" => {
                let issue = issues.get_mut(&Fake::number(&s("issueId"))).unwrap();
                let mut failures = self.fail_closes.lock().unwrap();
                if let Some(at) = failures.iter().position(|n| *n == issue.number) {
                    failures.remove(at);
                    return json!({ "__error": "gh: HTTP 502" });
                }
                issue.open = false;
                issue.reason = input["stateReason"].as_str().map(str::to_owned);
                json!({ "clientMutationId": null })
            }
            "reopenIssue" => {
                let issue = issues.get_mut(&Fake::number(&s("issueId"))).unwrap();
                issue.open = true;
                issue.reason = Some("REOPENED".into());
                issue.reopens += 1;
                json!({ "issue": { "id": s("issueId"), "timelineItems": Fake::reopen_events(issue) } })
            }
            "updateIssue" => {
                let issue = issues.get_mut(&Fake::number(&s("id"))).unwrap();
                issue.title = s("title");
                issue.body = s("body");
                json!({ "issue": { "id": s("id"), "timelineItems": Fake::reopen_events(issue) } })
            }
            "createLabel" if self.label_fails => {
                json!({ "__error": "Resource not accessible by integration" })
            }
            "createLabel" => {
                let mut labels = self.labels.lock().unwrap();
                let id = format!("LA{}", labels.len() + 1);
                labels.push((id.clone(), s("name")));
                json!({ "label": { "id": id } })
            }
            _ => json!({ "clientMutationId": null }),
        }
    }

    /// The calls to `field`, their inputs.
    pub(super) fn calls(&self, field: &str) -> Vec<Value> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(f, _)| f == field)
            .map(|(_, v)| v.clone())
            .collect()
    }

    /// Whether GitHub doesn't make the issue `input` asks for this time (see
    /// [`Fake::quick_titles`]): it refuses it as submitted too quickly (true), or answers
    /// it with nothing (false).
    fn quick(&self, input: &Value) -> Option<bool> {
        let mut quick = self.quick_titles.lock().unwrap();
        let at = quick
            .iter()
            .position(|(title, _)| input["title"] == *title)?;
        Some(quick.remove(at).1)
    }

    pub(super) fn status(&self, n: u64) -> Option<String> {
        self.issues.lock().unwrap()[&n].status.clone()
    }

    pub(super) fn agent(&self, n: u64) -> Option<String> {
        self.issues.lock().unwrap()[&n].agent.clone()
    }

    /// When issue or pull request `n` was filed, as the `NewIssues` query answers: ten
    /// minutes after the one before it.
    pub(super) fn created(n: u64) -> chrono::DateTime<chrono::Utc> {
        let start = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z").unwrap();
        start.with_timezone(&chrono::Utc) + chrono::TimeDelta::minutes(10 * n as i64)
    }

    pub(super) fn open(&self, n: u64) -> bool {
        self.issues.lock().unwrap()[&n].open
    }
}

#[async_trait]
impl Api for Fake {
    async fn graphql(&self, query: &str, variables: Value) -> Result<Reply> {
        let mut reply = self.answer(query, variables)?;
        if let Some(host) = self.host {
            let data = reply.data.to_string();
            let own = data.replace("https://github.com/", &format!("https://{host}/"));
            reply.data = serde_json::from_str(&own)?;
        }
        Ok(reply)
    }

    fn pacer(&self) -> Option<Arc<Pacer>> {
        self.pacer.clone()
    }

    fn working(&self) -> &WorkingIssues {
        &self.working
    }
}

impl Fake {
    fn answer(&self, query: &str, variables: Value) -> Result<Reply> {
        let name = query
            .split(['(', '{'])
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap_or_default();
        if name == "Issues" && self.read_failures.lock().unwrap().pop_front() == Some(true) {
            bail!("{TLS_TIMEOUT}");
        }
        let data = match name {
            "Repo" => {
                let tasks = variables["name"] == "tasks";
                let (id, login) = self.viewer.unwrap_or(("U1", "alice"));
                json!({ "viewer": { "id": id, "login": login }, "repository": {
                    "id": if tasks { "R9" } else { "R1" },
                    "url": if tasks { "https://github.com/acme/tasks" } else { "https://github.com/acme/app" },
                    "visibility": if tasks { "PRIVATE" } else { "PUBLIC" },
                } })
            }
            "Board" if self.no_project_scope => {
                return Ok(Reply::from_value(
                    json!({ "data": { "repositoryOwner": null }, "errors": [{
                    "type": "INSUFFICIENT_SCOPES",
                    "message": "Your token has not been granted the required scopes to execute this query. The 'projectV2' field requires one of the following scopes: ['read:project']" }] }),
                ));
            }
            "Board" => {
                let options: Vec<Value> = self
                    .statuses()
                    .iter()
                    .filter(|(id, _)| self.review_column || *id != "o-rev")
                    .map(|(id, name)| json!({ "id": id, "name": name }))
                    .collect();
                let id = if variables["number"] == 9 { "P9" } else { "P1" };
                json!({ "repositoryOwner": { "projectV2": { "id": id, "title": "Tracker", "url": "https://github.com/users/alice/projects/4", "fields": { "nodes": [
                    { "id": "F-title", "name": "Title", "dataType": "TITLE" },
                    { "id": "F-status", "name": "Status", "dataType": "SINGLE_SELECT", "options": options }
                ] } } } })
            }
            "AgentField" => {
                self.calls
                    .lock()
                    .unwrap()
                    .push(("createProjectV2Field".into(), variables["input"].clone()));
                json!({ "createProjectV2Field": { "projectV2Field": { "id": "F-agent" } } })
            }
            "Labels" => {
                self.calls
                    .lock()
                    .unwrap()
                    .push(("Labels".into(), variables.clone()));
                let labels = self.labels.lock().unwrap();
                let nodes: Vec<Value> = labels
                    .iter()
                    .map(|(id, name)| json!({ "id": id, "name": name }))
                    .collect();
                json!({ "repository": { "labels": { "nodes": nodes } } })
            }
            "IssueTypes" => {
                self.calls
                    .lock()
                    .unwrap()
                    .push(("IssueTypes".into(), variables.clone()));
                let mut types = Value::Null;
                if let Some(names) = &self.issue_types {
                    let nodes: Vec<Value> = names
                        .iter()
                        .map(|n| json!({ "id": format!("IT-{n}"), "name": n }))
                        .collect();
                    types = json!({ "nodes": nodes });
                }
                json!({ "repository": { "issueTypes": types } })
            }
            "Issues" => {
                let mut repo = serde_json::Map::new();
                let mut errors = Vec::new();
                for part in query.split(": issue(number: ").skip(1) {
                    let n: u64 = part.split(')').next().unwrap().parse().unwrap();
                    let slug = format!(
                        "{}/{}",
                        variables["owner"].as_str().unwrap(),
                        variables["name"].as_str().unwrap()
                    );
                    let key = self
                        .foreign
                        .filter(|(repo, number, _)| *repo == slug && *number == n)
                        .map_or(n, |(_, _, stored)| stored);
                    let issue = self.issue_json(key);
                    if issue.is_null() {
                        errors.push(GqlError {
                            message: format!(
                                "Could not resolve to an Issue with the number of {n}."
                            ),
                            kind: Some("NOT_FOUND".into()),
                            path: vec![json!("repository"), json!(format!("n{n}"))],
                        });
                    }
                    repo.insert(format!("n{n}"), issue);
                }
                let (id, _) = self.viewer.unwrap_or(("U1", "alice"));
                return Ok(Reply {
                    data: json!({ "viewer": { "id": id }, "repository": repo }),
                    errors,
                    retry_after: None,
                });
            }
            "WorkStates" => {
                self.calls
                    .lock()
                    .unwrap()
                    .push(("WorkStates".into(), json!(query)));
                let mut data = serde_json::Map::new();
                for (i, part) in query.split(": repository(owner: ").skip(1).enumerate() {
                    let mut quoted = part.split('"').skip(1).step_by(2);
                    let slug = format!("{}/{}", quoted.next().unwrap(), quoted.next().unwrap());
                    let mut repo = serde_json::Map::new();
                    for part in part.split(": issue(number: ").skip(1) {
                        let n: u64 = part.split(')').next().unwrap().parse().unwrap();
                        let key = self
                            .foreign
                            .filter(|(repo, number, _)| *repo == slug && *number == n)
                            .map_or(n, |(_, _, stored)| stored);
                        let state = self.issue_json(key)["state"].clone();
                        let issue = (!state.is_null()).then(|| json!({ "state": state }));
                        repo.insert(format!("n{n}"), json!(issue));
                    }
                    data.insert(format!("r{i}"), Value::Object(repo));
                }
                Value::Object(data)
            }
            "Waiting" => {
                let mut repo = serde_json::Map::new();
                for part in query.split(": issue(number: ").skip(1) {
                    let n: u64 = part.split(')').next().unwrap().parse().unwrap();
                    repo.insert(format!("n{n}"), self.waiting_json(n));
                }
                json!({ "repository": repo })
            }
            "Continuation" => {
                self.calls
                    .lock()
                    .unwrap()
                    .push(("Continuation".into(), variables.clone()));
                let issues = self.issues.lock().unwrap();
                let n = variables["number"].as_u64().unwrap();
                let nodes: Vec<Value> = issues[&n]
                    .comments
                    .iter()
                    .map(|(body, mine)| {
                        let by = if *mine { "OWNER" } else { "NONE" };
                        json!({ "body": body, "viewerDidAuthor": mine, "authorAssociation": by })
                    })
                    .collect();
                json!({ "repository": { "issue": { "comments": {
                    "pageInfo": { "hasPreviousPage": false, "startCursor": null }, "nodes": nodes } } } })
            }
            "IssueComments" => {
                (self.comment_reads).fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if let Some(event) = self.comment_during_read.lock().unwrap().take() {
                    crate::github_events::hub().publish(&event);
                }
                let (_, login) = self.viewer.unwrap_or(("U1", "alice"));
                let issues = self.issues.lock().unwrap();
                let mut repo = serde_json::Map::new();
                for part in query.split(": issue(number: ").skip(1) {
                    let n: u64 = part.split(')').next().unwrap().parse().unwrap();
                    let slug = format!(
                        "{}/{}",
                        variables["owner"].as_str().unwrap(),
                        variables["name"].as_str().unwrap()
                    );
                    let key = self
                        .foreign
                        .filter(|(repo, number, _)| *repo == slug && *number == n)
                        .map_or(n, |(_, _, stored)| stored);
                    let found = issues.get(&key).map_or(Value::Null, |i| {
                        // Written a minute apart, in order.
                        let nodes: Vec<Value> = i
                            .comments
                            .iter()
                            .enumerate()
                            .map(|(at, (body, mine))| {
                                let author = if *mine { login } else { "bob" };
                                json!({ "body": body, "author": { "__typename": "User", "login": author },
                                        "createdAt": format!("2026-01-01T{:02}:{:02}:00Z", at / 60, at % 60) })
                            })
                            .collect();
                        json!({ "comments": { "totalCount": nodes.len(), "nodes": nodes } })
                    });
                    repo.insert(format!("n{n}"), found);
                }
                json!({ "repository": repo })
            }
            "IssueMarks" => {
                let issues = self.issues.lock().unwrap();
                let i = &issues[&Fake::number(variables["id"].as_str().unwrap())];
                let labels: Vec<Value> = i.labels.iter().map(|l| json!({ "id": l })).collect();
                let issue_type = i.issue_type.as_ref().map(|t| json!({ "id": t }));
                json!({ "node": { "labels": { "nodes": labels }, "issueType": issue_type } })
            }
            "ItemsByNumber" => {
                let mut repo = serde_json::Map::new();
                for part in query.split(": issueOrPullRequest(number: ").skip(1) {
                    let n: u64 = part.split(')').next().unwrap().parse().unwrap();
                    repo.insert(format!("n{n}"), self.item_json(n));
                }
                json!({ "repository": repo })
            }
            "RepoItems" => {
                let prs = query.contains("list: pullRequests(");
                let states: Vec<String> = query
                    .split("states: [")
                    .nth(1)
                    .unwrap()
                    .split(']')
                    .next()
                    .unwrap()
                    .split(", ")
                    .map(str::to_owned)
                    .collect();
                let numbers: Vec<u64> = self
                    .issues
                    .lock()
                    .unwrap()
                    .values()
                    .filter(|i| i.pr == prs && states.iter().any(|s| s == Fake::state(i)))
                    .map(|i| i.number)
                    .collect();
                let nodes: Vec<Value> = numbers.into_iter().map(|n| self.item_json(n)).collect();
                json!({ "repository": { "list": { "pageInfo": { "hasNextPage": false, "endCursor": null }, "nodes": nodes } } })
            }
            "NewIssues" => {
                self.calls
                    .lock()
                    .unwrap()
                    .push(("NewIssues".into(), variables.clone()));
                let first = variables["first"].as_u64().unwrap() as usize;
                let start: usize = variables["after"]
                    .as_str()
                    .map_or(0, |cursor| cursor.parse().unwrap());
                let labels = self.labels.lock().unwrap().clone();
                let (_, login) = self.viewer.unwrap_or(("U1", "alice"));
                let issues = self.issues.lock().unwrap();
                let newest: Vec<&FakeIssue> = issues.values().rev().filter(|i| !i.pr).collect();
                let nodes: Vec<Value> = newest
                    .iter()
                    .skip(start)
                    .take(first)
                    .map(|i| {
                        let names: Vec<Value> = i
                            .labels
                            .iter()
                            .map(|id| {
                                let name = labels.iter().find(|(l, _)| l == id).map_or(id, |l| &l.1);
                                json!({ "name": name })
                            })
                            .collect();
                        let (author, association) = i.author.unwrap_or((login, "OWNER"));
                        json!({ "id": format!("I{}", i.number), "number": i.number, "title": i.title,
                                "state": if i.open { "OPEN" } else { "CLOSED" },
                                "author": { "login": author }, "authorAssociation": association,
                                "createdAt": Fake::created(i.number).to_rfc3339(),
                                "labels": { "nodes": names },
                                "projectItems": { "nodes": i.item.iter().map(|item| json!({ "id": item, "project": { "id": "P1" },
                                    "status": i.status.as_ref().map(|name| json!({ "name": name })) })).collect::<Vec<_>>() } })
                    })
                    .collect();
                let end = start + nodes.len();
                json!({ "repository": { "issues": { "pageInfo": { "hasNextPage": end < newest.len(), "endCursor": end.to_string() }, "nodes": nodes } } })
            }
            "BoardItems" => {
                let issues = self.issues.lock().unwrap();
                let nodes: Vec<Value> = variables["ids"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|id| {
                        let n = Fake::number(id.as_str().unwrap());
                        issues.get(&n).map_or(Value::Null, |i| {
                            json!({ "id": format!("I{n}"), "projectItems": { "nodes": i.item.iter()
                                .map(|item| json!({ "id": item, "project": { "id": "P1" } })).collect::<Vec<_>>() } })
                        })
                    })
                    .collect();
                json!({ "nodes": nodes })
            }
            "CleanupItems" => {
                let issues = self.issues.lock().unwrap();
                let nodes: Vec<Value> = issues
                    .values()
                    .filter_map(|i| {
                        let item = i.item.as_ref()?;
                        let content = if i.pr {
                            json!({ "__typename": "PullRequest" })
                        } else {
                            json!({ "__typename": "Issue", "id": format!("I{}", i.number),
                                "number": i.number, "state": if i.open { "OPEN" } else { "CLOSED" },
                                "url": format!("https://github.com/acme/app/issues/{}", i.number),
                                "repository": { "nameWithOwner": "acme/app" } })
                        };
                        Some(json!({ "id": item, "isArchived": false,
                            "status": i.status.as_ref().map(|s| json!({ "name": s })),
                            "agent": i.agent.as_ref().map(|a| json!({ "text": a })),
                            "content": content }))
                    })
                    .collect();
                json!({ "node": { "items": {
                    "pageInfo": { "hasNextPage": false, "endCursor": null }, "nodes": nodes } } })
            }
            "MergeCommit" => {
                let number = variables["number"].as_u64().unwrap();
                json!({ "repository": { "pullRequest": { "mergeCommit": {
                    "oid": format!("c0ffee{number:034}") } } } })
            }
            _ if query.starts_with("mutation") => {
                let adds = query.matches("addProjectV2ItemById(").count();
                let failure = if adds > 0 {
                    self.add_requests.lock().unwrap().push(adds);
                    self.add_failures.lock().unwrap().pop_front()
                } else {
                    None
                };
                let content: usize = CONTENT
                    .iter()
                    .map(|field| query.matches(&format!(": {field}(")).count())
                    .sum();
                let mut too_quick = None;
                if content > 0 {
                    let now = tokio::time::Instant::now();
                    self.content.lock().unwrap().push((now, content));
                    too_quick = self.too_quick.lock().unwrap().pop_front();
                }
                if let Some((0, retry_after)) = too_quick {
                    let said = TOO_QUICK.to_owned();
                    return Err(api::RateLimited { said, retry_after }.into());
                }
                let broken = if query.contains(": createIssue(") {
                    self.create_failures.lock().unwrap().pop_front().flatten()
                } else {
                    None
                };
                let mut data = serde_json::Map::new();
                let mut errors = Vec::new();
                let mut quick = false;
                for part in query.split(" m").skip(1) {
                    if failure == Some(false) {
                        break;
                    }
                    let Some((i, rest)) = part.split_once(": ") else {
                        continue;
                    };
                    let Ok(i) = i.parse::<usize>() else {
                        continue;
                    };
                    if broken.is_some_and(|(made, _, _)| i >= made) {
                        break;
                    }
                    let field = rest.split('(').next().unwrap();
                    let input = variables[format!("m{i}")].clone();
                    let alias = format!("m{i}");
                    if let Some((made, _)) = too_quick
                        && i >= made
                    {
                        if i == made {
                            errors.push(GqlError {
                                message: TOO_QUICK.to_owned(),
                                path: vec![json!(alias)],
                                ..GqlError::default()
                            });
                        }
                        data.insert(alias, Value::Null);
                        continue;
                    }
                    if field == "createIssue"
                        && let Some(refused) = self.quick(&input)
                    {
                        if refused {
                            errors.push(GqlError {
                                message: TOO_QUICK.to_owned(),
                                path: vec![json!(alias)],
                                ..GqlError::default()
                            });
                        }
                        quick = true;
                        data.insert(alias, Value::Null);
                        continue;
                    }
                    let result = self.mutate(field, &input);
                    if let Some(message) = result.get("__error").and_then(Value::as_str) {
                        errors.push(GqlError {
                            message: message.to_owned(),
                            path: vec![json!(alias)],
                            ..GqlError::default()
                        });
                        let answered = result.get("__data").cloned();
                        data.insert(alias, answered.unwrap_or(Value::Null));
                    } else {
                        data.insert(alias, result);
                    }
                }
                if failure.is_some() {
                    return Err(anyhow!("the GitHub CLI failed: gh: HTTP 502"));
                }
                match broken {
                    Some((_, said, true)) => {
                        let error = GqlError {
                            message: said.to_owned(),
                            ..GqlError::default()
                        };
                        return Ok(Reply {
                            data: Value::Null,
                            errors: vec![error],
                            retry_after: None,
                        });
                    }
                    Some((_, said, false)) => bail!("{said}"),
                    None => {}
                }
                let asked = self.quick_wait.filter(|_| quick);
                return Ok(Reply {
                    data: Value::Object(data),
                    errors,
                    retry_after: too_quick.and_then(|(_, wait)| wait).or(asked),
                });
            }
            other => panic!("unexpected query {other}: {query}"),
        };
        Ok(Reply {
            data,
            errors: Vec::new(),
            retry_after: None,
        })
    }
}

pub(super) fn config() -> TrackerConfig {
    TrackerConfig {
        repo: "acme/app".into(),
        host: "github.com".into(),
        project: Some(ProjectRef {
            owner: "alice".into(),
            number: 4,
        }),
        open_runs: Vec::new(),
        accepted_reopens: Default::default(),
        hide_plan_details: false,
        new_issues: NewIssues::default(),
    }
}

/// The fake gh of two GitHub hosts that both have acme/app#497
/// (tests/fixtures/issue_hosts_gh.cjs, whose top says what each host has), its calls and its
/// own hosts.json in `dir`.
pub(crate) fn two_hosts_gh(dir: &Path) -> crate::repo_account::Cli {
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("issue_hosts_gh.cjs");
    let log = dir.join("gh.log");
    crate::repo_account::Cli::with_program(
        "node",
        vec![script.display().to_string(), log.display().to_string()],
    )
}

/// The host and the account's token of each call [`two_hosts_gh`] got in `dir`, but the ones
/// that read a token: a host that isn't here got no request.
pub(crate) fn two_hosts_asked(dir: &Path) -> Vec<(String, String)> {
    let log = std::fs::read_to_string(dir.join("gh.log")).unwrap_or_default();
    let text = |call: &Value, field: &str| call[field].as_str().unwrap_or_default().to_owned();
    log.lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|call| call["args"][0] != "auth")
        .map(|call| (text(&call, "host"), text(&call, "token")))
        .collect()
}

/// Profile boss of [`linked_profile`], whose corp.ghe.com/acme/app is connected as alice_corp:
/// both of [`two_hosts_gh`]'s accounts.
pub(crate) fn two_hosts_profile(dir: &Path) -> Profile {
    let profile = linked_profile(dir);
    let app = crate::repo_account::RepoRef {
        host: "corp.ghe.com".into(),
        slug: "acme/app".into(),
    };
    connect(&profile, app, "alice_corp");
    profile
}

/// A profile signed in to github.com as alice, linked to acme/app there (the existing link).
pub(crate) fn linked_profile(dir: &Path) -> Profile {
    let mut profile = Profile::open_in(dir, "boss").unwrap();
    profile.config.github = Some(GithubAuth::Gh {
        user: "alice".into(),
        host: "github.com".into(),
    });
    profile.save().unwrap();
    link_app(&profile);
    profile
}

/// Links `profile`'s tracker to github.com/acme/app.
pub(crate) fn link_app(profile: &Profile) {
    config().save(&profile.tracker_path()).unwrap();
}

/// Issue 497 of acme/app on each host of [`two_hosts_gh`], for runs that write to it:
/// github.com's, then corp.ghe.com's.
pub(super) fn two_hosts_fakes() -> [Arc<Fake>; 2] {
    let on = |host, title: &str, comment: &str| {
        let issue = FakeIssue {
            number: 497,
            title: title.into(),
            open: true,
            comments: vec![(comment.into(), true)],
            ..FakeIssue::default()
        };
        Arc::new(Fake {
            issues: Mutex::new(BTreeMap::from([(497, issue)])),
            host: Some(host),
            ..Fake::default()
        })
    };
    [
        on(
            "github.com",
            "Cache the public pages",
            "The github.com comment.",
        ),
        on(
            "corp.ghe.com",
            "Rotate the corp signing keys",
            "The corp.ghe.com comment.",
        ),
    ]
}

/// Connects `repo` to `profile` with gh's account `user` on its host.
pub(crate) fn connect(profile: &Profile, repo: crate::repo_account::RepoRef, user: &str) {
    use crate::repo_account::{Connected, RepoAccount, RepoAccounts};

    let mut accounts = RepoAccounts::load(&profile.dir).unwrap();
    accounts.accounts.push(Connected {
        repo,
        account: RepoAccount::GhAuth { user: user.into() },
    });
    write_atomic(
        &RepoAccounts::path(&profile.dir),
        &serde_json::to_vec_pretty(&accounts).unwrap(),
    )
    .unwrap();
}

/// `body` as a run's tracking comments it, marked as its own (see [`tracking_comment`]).
pub(super) fn said_by_tracking(body: &str) -> String {
    format!("{body}\n\n{TRACKING_COMMENT}")
}

pub(super) const CROSS_REPO_PLAN: &str =
    "track: acme/app#10\ndocs @worker:app issue=acme/docs#10 Document it";

pub(super) fn cross_repository_fake(refused: bool) -> (Arc<Fake>, TrackerConfig) {
    let issues = [
        FakeIssue {
            number: 10,
            title: "Run issue".into(),
            open: true,
            ..FakeIssue::default()
        },
        FakeIssue {
            number: 90,
            title: "Document the API".into(),
            open: true,
            ..FakeIssue::default()
        },
    ];
    let fake = Arc::new(Fake {
        issues: Mutex::new(
            issues
                .into_iter()
                .map(|issue| (issue.number, issue))
                .collect(),
        ),
        foreign: Some(("acme/docs", 10, 90)),
        refuse_foreign_link: refused,
        ..Fake::default()
    });
    let mut repo = config();
    repo.project = None;
    (fake, repo)
}

pub(super) fn evidence(commit: Option<&str>) -> Evidence {
    let key = iroh::SecretKey::generate();
    let mut e = Evidence::new(
        crate::evidence::EvidenceKind::Task,
        "worker",
        key.public(),
        key.public(),
        7,
    );
    e.share = Some("app".into());
    e.attempts = 1;
    e.checks.push(crate::evidence::CheckResult {
        name: "test".into(),
        command: "cargo test".into(),
        exit_code: Some(0),
        passed: true,
        fails_without_change: false,
        timed_out_to_ci: false,
        toolchain: None,
        millis: 1500,
        output: "ok".into(),
        cost: None,
    });
    e.git = Some(crate::evidence::GitCommit {
        branch: "p2p/boss/7-1".into(),
        base: "abc".into(),
        commit: commit.map(str::to_owned),
        files: vec!["src/lib.rs".into()],
        patch_sha256: None,
        merged: None,
        left_out: Vec::new(),
    });
    e
}

pub(super) fn done(peer: &str, evidence: Option<Evidence>) -> StepState {
    StepState::Done {
        peer: peer.into(),
        output: "Did it.".into(),
        evidence,
        verified: true,
        patch: None,
        model: Some("claude-sonnet-5.5".into()),
        note: None,
        pull: None,
        built_on: None,
        repo: None,
        handed_on_by: Vec::new(),
    }
}

pub(super) fn running(peer: &str) -> StepState {
    StepState::Running {
        peer: peer.into(),
        progress: None,
    }
}

pub(super) const PLAN: &str = "claim: C-1 The tracker shows plan runs\n\
    api @worker:app verify=test claims=C-1 Add the API\n\
    ui after api @worker:app apply=api Show it in the web UI\n\
    signoff after ui approve @me Approve the change";

pub(super) fn problems(tracking: &Tracking) -> &[String] {
    &tracking.tracked.problems
}
