//! Run issues left open while their sub-issues are: what they wait for, and closing them
//! once their sub-issues are closed.

use super::*;

impl Tracker {
    /// Closes the run issues left open whose sub-issues are all closed now (see
    /// [`TrackerConfig::open_runs`]); returns those it closed. Keeps the rest in
    /// `config.open_runs` (the caller saves it), with those a run in this process still works
    /// on (see [`WorkingIssues`] and [`IN_USE`]), but not those closed already, nor an issue
    /// a person named (see [`made_by_a_run`]) that an earlier version kept there: a run
    /// never closes one.
    pub async fn settle(&mut self) -> Result<Vec<u64>> {
        let numbers = self.config.open_runs.clone();
        if numbers.is_empty() {
            return Ok(Vec::new());
        }
        let issues = match self.issues(&numbers).await {
            Ok(issues) => issues,
            // One of them is gone: check them one by one.
            Err(_) => {
                let mut found = HashMap::new();
                for n in &numbers {
                    if let Ok(mut one) = self.issues(&[*n]).await {
                        found.extend(one.drain());
                    }
                }
                found
            }
        };
        let (mut ops, mut closed, mut open) = (Vec::new(), Vec::new(), Vec::new());
        for n in numbers {
            let Some(issue) = issues.get(&n) else {
                // Not read now: tried again next time.
                open.push(n);
                continue;
            };
            if !issue.open || !made_by_a_run(issue) {
                continue;
            }
            // A run still works on it: it closes when that run ends.
            if self.api.working().runs(&self.config.host, &issue.repo, n) > 0
                || step_in_use(&self.config.host, &issue.repo, n)
            {
                open.push(n);
                continue;
            }
            let (completed, total) = issue.summary;
            if total > 0 && completed == total {
                ops.push(tracking_comment(
                    &issue.id,
                    "All of this run's sub-issues are closed, so it is done.",
                ));
                ops.push(op(
                    "closeIssue",
                    "CloseIssueInput",
                    json!({ "issueId": issue.id, "stateReason": "COMPLETED" }),
                ));
                if let Some(o) = issue
                    .item
                    .as_deref()
                    .and_then(|item| self.status_op(item, Status::Done))
                {
                    ops.push(o);
                }
                closed.push(n);
            } else {
                open.push(n);
            }
        }
        for r in self.run_ops("Settle", ops).await {
            r?;
        }
        self.config.open_runs = open;
        Ok(closed)
    }

    /// Comments `body` on issue `number` and closes it as completed, its board item Done, as a
    /// run closes its issues; refused when it is closed already. Returns its address.
    pub async fn close_completed(&self, number: u64, body: &str) -> Result<String> {
        let issue = self.issue_to_close(number).await?;
        if !issue.open {
            bail!("issue {}#{number} is closed already", self.config.repo);
        }
        self.close_issue(issue, body).await
    }

    /// Closes issue `number` as [`Tracker::close_completed`] does, but only once every one of
    /// its sub-issues is closed: the board's "All sub-issues done" items (#2812). Refused for
    /// an issue with no sub-issues, which isn't one of them. Says why it refused otherwise.
    pub async fn close_done(&self, number: u64, body: &str) -> Result<Closing> {
        let issue = self.issue_to_close(number).await?;
        if !issue.open {
            return Ok(Closing::ClosedAlready);
        }
        let (completed, total) = issue.summary;
        if total == 0 {
            return Ok(Closing::NoSubIssues);
        }
        if completed < total {
            return Ok(Closing::SubIssuesOpen {
                open: total - completed,
                total,
            });
        }
        let url = self.close_issue(issue, body).await?;
        Ok(Closing::Closed { url })
    }

    async fn issue_to_close(&self, number: u64) -> Result<Issue> {
        self.issues(&[number])
            .await?
            .remove(&number)
            .with_context(|| format!("there is no issue #{number} in {}", self.config.repo))
    }

    /// Comments `body` on open `issue`, closes it as completed and moves its board item to
    /// Done; returns its address.
    async fn close_issue(&self, issue: Issue, body: &str) -> Result<String> {
        let mut ops = vec![
            op(
                "addComment",
                "AddCommentInput",
                json!({ "subjectId": issue.id, "body": body }),
            ),
            op(
                "closeIssue",
                "CloseIssueInput",
                json!({ "issueId": issue.id, "stateReason": "COMPLETED" }),
            ),
        ];
        if let Some(o) = issue
            .item
            .as_deref()
            .and_then(|item| self.status_op(item, Status::Done))
        {
            ops.push(o);
        }
        for r in self.run_ops("CloseCompleted", ops).await {
            r?;
        }
        Ok(issue.url)
    }

    /// What each run issue left open ([`TrackerConfig::open_runs`]) is waiting for: its
    /// sub-issues and the pull requests that will close the open ones. One request;
    /// runs that are closed or gone are left out.
    pub async fn waiting(&self) -> Result<Vec<WaitingRun>> {
        if self.config.open_runs.is_empty() {
            return Ok(Vec::new());
        }
        let (owner, name) = self.config.repo.split_once('/').unwrap_or_default();
        let wanted: std::collections::BTreeSet<u64> =
            self.config.open_runs.iter().copied().collect();
        let query = format!(
            "query Waiting($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ {} }} }}",
            wanted
                .iter()
                .map(|n| format!("n{n}: issue(number: {n}) {{ {WAITING_ISSUE} subIssues(first: 100) {{ nodes {{ {WAITING_ISSUE} closedByPullRequestsReferences(first: 5) {{ nodes {{ number }} }} }} }} }}"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        let reply = self
            .api
            .graphql(&query, json!({ "owner": owner, "name": name }))
            .await?;
        let mut runs = Vec::new();
        for n in &wanted {
            let Some(run) = reply.data.pointer(&format!("/repository/n{n}")) else {
                continue;
            };
            let Some((number, title, url, open)) = waiting_head(run) else {
                continue;
            };
            if !open {
                continue;
            }
            let nodes = |v: &Value, pointer: &str| {
                v.pointer(pointer)
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
            };
            let sub_issues = nodes(run, "/subIssues/nodes")
                .iter()
                .filter_map(|s| {
                    let (number, title, url, open) = waiting_head(s)?;
                    Some(WaitingSub {
                        number,
                        title,
                        url,
                        open,
                        pull_requests: nodes(s, "/closedByPullRequestsReferences/nodes")
                            .iter()
                            .filter_map(|p| p.get("number")?.as_u64())
                            .collect(),
                    })
                })
                .collect();
            runs.push(WaitingRun {
                number,
                title,
                url,
                sub_issues,
            });
        }
        Ok(runs)
    }
}

/// Closes run issues whose sub-issues are all closed, on the linked trackers.
pub async fn settle(profile: &Profile) -> [(Slot, Result<Vec<u64>>); 2] {
    let (main, tasks) = tokio::join!(
        settle_slot(profile, Slot::Main),
        settle_slot(profile, Slot::Tasks),
    );
    [(Slot::Main, main), (Slot::Tasks, tasks)]
}

async fn settle_slot(profile: &Profile, slot: Slot) -> Result<Vec<u64>> {
    let path = slot.path(profile);
    let Some(config) = TrackerConfig::load(&path)?.filter(|config| !config.open_runs.is_empty())
    else {
        return Ok(Vec::new());
    };
    let mut tracker = config.connect(profile).await?;
    settle_tracker(&OpenRuns::Linked(path), &mut tracker).await
}

pub(super) async fn settle_tracker(store: &OpenRuns, tracker: &mut Tracker) -> Result<Vec<u64>> {
    let before = tracker.config.open_runs.clone();
    let closed = tracker.settle().await?;
    if tracker.config.open_runs != before {
        // Only remove issues this settle disposed of, keeping concurrent changes.
        store.update(&tracker.config, |now| {
            let count = now.len();
            now.retain(|num| !before.contains(num) || tracker.config.open_runs.contains(num));
            now.len() != count
        })?;
    }
    Ok(closed)
}

/// What [`Tracker::close_done`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Closing {
    /// Closed as completed; its address.
    Closed { url: String },
    /// Refused: `open` of its `total` sub-issues are still open.
    SubIssuesOpen { open: u64, total: u64 },
    /// Refused: it has no sub-issues.
    NoSubIssues,
    /// Refused: it was closed already.
    ClosedAlready,
}

/// A run issue left open (see [`TrackerConfig::open_runs`]) and its sub-issues.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaitingRun {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub sub_issues: Vec<WaitingSub>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaitingSub {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub open: bool,
    /// The pull requests that will close it.
    pub pull_requests: Vec<u64>,
}

const WAITING_ISSUE: &str = "number title url state";

/// An issue's number, title, url and whether it is open, as `WAITING_ISSUE` reads them.
fn waiting_head(v: &Value) -> Option<(u64, String, String, bool)> {
    let text = |key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    Some((
        v.get("number")?.as_u64()?,
        text("title"),
        text("url"),
        text("state") == "OPEN",
    ))
}

/// The run issues a sync closed, what the open ones wait for, and the new issues it put on
/// the board (see [`Tracker::add_new_issues`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Synced {
    pub closed: Vec<u64>,
    pub waiting: Vec<WaitingRun>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<Added>,
    /// What went wrong putting new issues on the board; the sync did the rest.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct SyncResult {
    #[serde(flatten)]
    pub main: Synced,
    pub tasks: Option<Synced>,
    pub other: Vec<RepositoryRuns>,
    /// What the one-time cleanup did on this sync, if it ran (see [`super::clean_up`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cleanup: Option<super::Cleaned>,
}

#[derive(Debug, Serialize)]
pub struct RepositoryRuns {
    pub repo: String,
    #[serde(flatten)]
    pub runs: Synced,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Settles run issues and reads what the ones still open wait for in each repository, after
/// the one-time cleanup of what earlier releases left on the trackers, the first time (see
/// [`super::clean_up`]).
pub async fn sync(profile: &Profile) -> Result<SyncResult> {
    let cleanup = super::clean_up(profile).await;
    let (main, tasks, other) = tokio::join!(
        sync_slot(profile, Slot::Main),
        sync_slot(profile, Slot::Tasks),
        other_runs(profile, true, true),
    );
    Ok(SyncResult {
        main: main.context("syncing the tracker")?.unwrap_or_default(),
        tasks: tasks.context("syncing the tasks tracker")?,
        other: other?,
        cleanup,
    })
}

async fn sync_slot(profile: &Profile, slot: Slot) -> Result<Option<Synced>> {
    let Some(mut tracker) = open(profile, slot).await? else {
        return Ok(None);
    };
    let closed = settle_tracker(&OpenRuns::Linked(slot.path(profile)), &mut tracker).await?;
    let waiting = tracker.waiting().await?;
    let (added, problems) =
        match add_new_to(&slot.path(profile), &tracker, chrono::Utc::now()).await {
            Ok(new) => (new.added, new.problems),
            Err(e) => (Vec::new(), vec![format!("{e:#}")]),
        };
    Ok(Some(Synced {
        closed,
        waiting,
        added,
        problems,
    }))
}

pub async fn waiting_other(profile: &Profile) -> Result<Vec<RepositoryRuns>> {
    other_runs(profile, false, true).await
}

pub async fn settle_other(profile: &Profile) -> Result<Vec<RepositoryRuns>> {
    other_runs(profile, true, false).await
}

async fn other_runs(profile: &Profile, settle: bool, waiting: bool) -> Result<Vec<RepositoryRuns>> {
    let path = profile.tracker_runs_path();
    let configs = OpenRuns::load_other(&path)?;
    let store = OpenRuns::Other(path);
    let mut repos = Vec::new();
    for saved in configs
        .into_iter()
        .filter(|config| !config.open_runs.is_empty())
    {
        let mut runs = Synced::default();
        let result: Result<()> = async {
            let (_, mut config) = Slot::for_repo(profile, &saved.repo, &saved.host, Slot::Main)?;
            config.open_runs = saved.open_runs;
            let mut tracker = config.connect(profile).await?;
            if settle {
                runs.closed = settle_tracker(&store, &mut tracker).await?;
            }
            if waiting {
                runs.waiting = tracker.waiting().await?;
            }
            Ok(())
        }
        .await;
        repos.push(RepositoryRuns {
            repo: saved.repo,
            runs,
            error: result.err().map(|err| format!("{err:#}")),
        });
    }
    Ok(repos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{Fake, FakeIssue, config, done};
    use crate::tracker::tracking::start_with;

    /// The issue of a run that passed waits while it has other open work, then settling
    /// closes it: here an earlier run made it (its marker), and a later run tracks it again.
    #[tokio::test]
    async fn a_passed_runs_issue_waits_for_its_other_open_work_then_closes() {
        let fake = Fake::with(&[
            FakeIssue {
                number: 10,
                open: true,
                body: format!("An earlier run's issue.\n\n{RUN_MARKER}r0 -->\n"),
                status: Some("Todo".into()),
                item: Some("PVTI10".into()),
                ..FakeIssue::default()
            },
            FakeIssue {
                number: 13,
                open: true,
                body: "Another part".into(),
                parent: Some(10),
                ..FakeIssue::default()
            },
        ]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tracker.json");
        config().save(&path).unwrap();
        let text = "track: #10\nnotes @worker Write the release notes";
        let plan = Plan::parse(text).unwrap();
        let tracking = start_with(
            fake.clone(),
            config(),
            &plan,
            "r4",
            "boss",
            Some(OpenRuns::Linked(path.clone())),
        )
        .await
        .unwrap();
        tracking.update("notes", &done("worker", None));
        let states = BTreeMap::from([("notes".to_owned(), done("worker", None))]);
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r4".into();
        let tracked = tracking.finish(&record).await;
        assert!(tracked.problems.is_empty(), "{:?}", tracked.problems);
        // Its step changed no files, so its new sub-issue is done; #13 is other work,
        // so #10 goes back where it was and waits for it.
        assert_eq!(tracked.steps["notes"].number, 14);
        assert!(!fake.open(14));
        assert!(fake.open(10) && fake.status(10).as_deref() == Some("Todo"));
        let config_now = TrackerConfig::load(&path).unwrap().unwrap();
        assert_eq!(config_now.open_runs, [10]);
        // Once that work is closed too, settling closes it.
        fake.issues.lock().unwrap().get_mut(&13).unwrap().open = false;
        let mut tracker = Tracker::connect(fake.clone(), config_now).await.unwrap();
        assert_eq!(tracker.settle().await.unwrap(), [10]);
        assert!(!fake.open(10) && fake.status(10).as_deref() == Some("Done"));
    }

    #[tokio::test]
    async fn a_left_open_run_lists_its_sub_issues_with_the_pull_requests_that_close_them() {
        let issue = |number, open, parent: Option<u64>| FakeIssue {
            number,
            open,
            body: format!("Issue {number}"),
            parent,
            ..FakeIssue::default()
        };
        let fake = Fake::with(&[
            FakeIssue {
                title: "Issue 10".into(),
                body: format!("A run's issue.\n\n{RUN_MARKER}r0 -->\n"),
                ..issue(10, true, None)
            },
            issue(11, false, Some(10)),
            FakeIssue {
                closed_by: vec![20],
                ..issue(12, true, Some(10))
            },
            issue(13, true, Some(10)),
        ]);
        let config = TrackerConfig {
            open_runs: vec![10, 99],
            ..config()
        };
        let mut tracker = Tracker::connect(fake.clone(), config).await.unwrap();
        let waiting = tracker.waiting().await.unwrap();
        // #99 doesn't exist; #10 has its three sub-issues, one of them started.
        assert_eq!(waiting.len(), 1);
        let run = &waiting[0];
        assert_eq!((run.number, run.title.as_str()), (10, "Issue 10"));
        assert_eq!(run.url, "https://github.com/acme/app/issues/10");
        let subs: Vec<_> = run
            .sub_issues
            .iter()
            .map(|s| (s.number, s.open, s.pull_requests.clone()))
            .collect();
        assert_eq!(
            subs,
            [
                (11, false, vec![]),
                (12, true, vec![20]),
                (13, true, vec![])
            ]
        );
        assert_eq!(run.sub_issues[2].title, "Issue 13");

        // Settling closes nothing yet and the run is still listed; once its
        // sub-issues close it is closed and no longer listed.
        assert!(tracker.settle().await.unwrap().is_empty());
        assert_eq!(tracker.waiting().await.unwrap(), waiting);
        for n in [12, 13] {
            fake.issues.lock().unwrap().get_mut(&n).unwrap().open = false;
        }
        assert_eq!(tracker.settle().await.unwrap(), [10]);
        assert!(tracker.waiting().await.unwrap().is_empty());
    }

    /// Closing an item from the board's "All sub-issues done" group (#2812) is refused while
    /// one of its sub-issues is open, closes it with its board item Done once they are all
    /// closed, and is refused again once it is closed.
    #[tokio::test]
    async fn close_refuses_an_item_with_an_open_sub_issue_and_closes_it_once_they_are_closed() {
        let fake = Fake::with(&[
            FakeIssue {
                number: 20,
                open: true,
                body: "Epic".into(),
                status: Some("Todo".into()),
                item: Some("PVTI20".into()),
                ..FakeIssue::default()
            },
            FakeIssue {
                number: 21,
                body: "Done part".into(),
                parent: Some(20),
                ..FakeIssue::default()
            },
            FakeIssue {
                number: 22,
                open: true,
                body: "Open part".into(),
                parent: Some(20),
                ..FakeIssue::default()
            },
        ]);
        let tracker = Tracker::connect(fake.clone(), config()).await.unwrap();
        let body = "Closed from the board: all its sub-issues are closed.";
        assert_eq!(
            tracker.close_done(20, body).await.unwrap(),
            Closing::SubIssuesOpen { open: 1, total: 2 }
        );
        assert!(fake.open(20));
        assert!(fake.issues.lock().unwrap()[&20].comments.is_empty());

        fake.issues.lock().unwrap().get_mut(&22).unwrap().open = false;
        assert_eq!(
            tracker.close_done(20, body).await.unwrap(),
            Closing::Closed {
                url: "https://github.com/acme/app/issues/20".into()
            }
        );
        assert!(!fake.open(20) && fake.status(20).as_deref() == Some("Done"));
        assert_eq!(
            fake.issues.lock().unwrap()[&20].comments,
            [(body.to_owned(), true)]
        );
        assert_eq!(
            tracker.close_done(20, body).await.unwrap(),
            Closing::ClosedAlready
        );
        assert!(tracker.close_done(99, body).await.is_err());
    }

    /// An open issue with no sub-issues isn't an "All sub-issues done" item: closing it from
    /// the board is refused, without commenting or closing it.
    #[tokio::test]
    async fn close_refuses_an_open_issue_with_no_sub_issues() {
        let fake = Fake::with(&[FakeIssue {
            number: 30,
            open: true,
            body: "Backlog work".into(),
            status: Some("Todo".into()),
            item: Some("PVTI30".into()),
            ..FakeIssue::default()
        }]);
        let tracker = Tracker::connect(fake.clone(), config()).await.unwrap();
        assert_eq!(
            tracker
                .close_done(30, "Closed from the board.")
                .await
                .unwrap(),
            Closing::NoSubIssues
        );
        assert!(fake.open(30) && fake.status(30).as_deref() == Some("Todo"));
        assert!(fake.issues.lock().unwrap()[&30].comments.is_empty());
    }

    #[test]
    fn a_sync_says_what_it_closed_and_what_is_still_open() {
        let synced = Synced {
            closed: vec![7],
            waiting: vec![WaitingRun {
                number: 8,
                title: "Run".into(),
                url: "https://github.com/acme/app/issues/8".into(),
                sub_issues: vec![WaitingSub {
                    number: 9,
                    title: "Part".into(),
                    url: "https://github.com/acme/app/issues/9".into(),
                    open: true,
                    pull_requests: vec![12],
                }],
            }],
            ..Synced::default()
        };
        assert_eq!(
            serde_json::to_value(&synced).unwrap(),
            json!({ "closed": [7], "waiting": [{
                "number": 8, "title": "Run", "url": "https://github.com/acme/app/issues/8",
                "sub_issues": [{ "number": 9, "title": "Part", "url": "https://github.com/acme/app/issues/9",
                                "open": true, "pull_requests": [12] }] }] })
        );
    }
}
