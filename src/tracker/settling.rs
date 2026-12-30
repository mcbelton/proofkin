//! Run issues left open while their sub-issues are: what they wait for, and closing them
//! once their sub-issues are closed.

use super::*;

mod retries;
pub(super) use retries::Notify;
use retries::{Parents, Retries};

impl Tracker {
    /// Closes the run issues left open whose sub-issues are all closed now (see
    /// [`TrackerConfig::open_runs`]); returns those it closed. Keeps the rest in
    /// `config.open_runs` (the caller saves it), with those a run in this process still works
    /// on (see [`WorkingIssues`]), but not those closed already or reopened since they were kept
    /// there (see [`TrackerConfig::accepted_reopens`]), nor an issue
    /// a person named (see [`made_by_a_run`]) that an earlier version kept there: a run
    /// never closes one.
    pub async fn settle(&mut self) -> Result<Vec<u64>> {
        self.settle_except(&HashSet::new()).await
    }

    async fn settle_except(&mut self, retried: &HashSet<u64>) -> Result<Vec<u64>> {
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
            let accepted = self.config.accepted_reopens.get(&n);
            if !issue.open || issue.reopened_since(accepted) || !made_by_a_run(issue) {
                continue;
            }
            // A run still works on it: it closes when that run ends.
            if retried.contains(&n) || self.in_use(issue) {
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

    pub(super) fn in_use(&self, issue: &Issue) -> bool {
        let working = self.api.working();
        working.runs(&self.config.host, &issue.repo, issue.number) > 0
            || working.step_in_use(&self.config.host, &issue.repo, issue.number)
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
    settle_with(profile, &log_retry).await
}

fn log_retry(_: &str, message: String) {
    eprintln!("{message}");
}

pub(crate) async fn settle_with(
    profile: &Profile,
    notify: &Notify<'_>,
) -> [(Slot, Result<Vec<u64>>); 2] {
    let retries = match Retries::load(profile, notify).await {
        Ok(retries) => retries,
        Err(e) => {
            return [
                (Slot::Main, Err(e)),
                (Slot::Tasks, Err(anyhow!("could not read pending closes"))),
            ];
        }
    };
    let (main, tasks) = tokio::join!(
        settle_slot(profile, Slot::Main, &retries),
        settle_slot(profile, Slot::Tasks, &retries),
    );
    [(Slot::Main, main), (Slot::Tasks, tasks)]
}

async fn settle_slot(profile: &Profile, slot: Slot, retries: &Retries<'_>) -> Result<Vec<u64>> {
    let path = slot.path(profile);
    let Some(config) = TrackerConfig::load(&path)?
        .filter(|config| !config.open_runs.is_empty() || retries.has(config))
    else {
        return Ok(Vec::new());
    };
    let mut tracker = config.connect(profile).await?;
    settle_saved(&OpenRuns::Linked(path), &mut tracker, Some(retries)).await
}

pub(super) async fn settle_tracker(store: &OpenRuns, tracker: &mut Tracker) -> Result<Vec<u64>> {
    settle_saved(store, tracker, None).await
}

async fn settle_saved(
    store: &OpenRuns,
    tracker: &mut Tracker,
    retries: Option<&Retries<'_>>,
) -> Result<Vec<u64>> {
    let before = tracker.config.open_runs.clone();
    let mut parents = Parents::default();
    if let Some(retries) = retries {
        retries.run(tracker, &mut parents).await;
    }
    let Parents {
        retried,
        mut closed,
        left,
    } = parents;
    tracker.config.open_runs.retain(|n| !left.contains(n));
    closed.extend(tracker.settle_except(&retried).await?);
    if tracker.config.open_runs != before {
        // Only remove issues this settle disposed of, keeping concurrent changes.
        store.update(&tracker.config, |now, _| {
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
    /// The host `repo` is on.
    #[serde(skip)]
    pub host: String,
    #[serde(flatten)]
    pub runs: Synced,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Settles run issues and reads what the ones still open wait for in each repository, after
/// the one-time cleanup of what earlier releases left on the trackers, the first time (see
/// [`super::clean_up`]).
pub async fn sync(profile: &Profile) -> Result<SyncResult> {
    sync_with(profile, &log_retry).await
}

pub(crate) async fn sync_with(profile: &Profile, notify: &Notify<'_>) -> Result<SyncResult> {
    let cleanup = super::clean_up(profile).await;
    let retries = Retries::load(profile, notify).await?;
    let (main, tasks, other) = tokio::join!(
        sync_slot(profile, Slot::Main, &retries),
        sync_slot(profile, Slot::Tasks, &retries),
        other_runs(profile, Some(&retries), true),
    );
    if let Err(e) = super::close_ended_runs(profile, notify).await {
        notify(
            "warn",
            format!("Tracker: closing what ended runs left: {e:#}"),
        );
    }
    Ok(SyncResult {
        main: main.context("syncing the tracker")?.unwrap_or_default(),
        tasks: tasks.context("syncing the tasks tracker")?,
        other: other?,
        cleanup,
    })
}

async fn sync_slot(profile: &Profile, slot: Slot, retries: &Retries<'_>) -> Result<Option<Synced>> {
    let Some(mut tracker) = open(profile, slot).await? else {
        return Ok(None);
    };
    let closed = settle_saved(
        &OpenRuns::Linked(slot.path(profile)),
        &mut tracker,
        Some(retries),
    )
    .await?;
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
    other_runs(profile, None, true).await
}

pub async fn settle_other(profile: &Profile) -> Result<Vec<RepositoryRuns>> {
    settle_other_with(profile, &log_retry).await
}

pub(crate) async fn settle_other_with(
    profile: &Profile,
    notify: &Notify<'_>,
) -> Result<Vec<RepositoryRuns>> {
    let retries = Retries::load(profile, notify).await?;
    other_runs(profile, Some(&retries), false).await
}

async fn other_runs(
    profile: &Profile,
    retries: Option<&Retries<'_>>,
    waiting: bool,
) -> Result<Vec<RepositoryRuns>> {
    let path = profile.tracker_runs_path();
    let mut configs = OpenRuns::load_other(&path)?;
    if let Some(retries) = retries {
        retries.include_other(profile, &mut configs)?;
    }
    let store = OpenRuns::Other(path);
    let mut repos = Vec::new();
    for saved in configs
        .into_iter()
        .filter(|config| !config.open_runs.is_empty() || retries.is_some_and(|r| r.has(config)))
    {
        let mut runs = Synced::default();
        let result: Result<()> = async {
            let (source, mut config) =
                Slot::for_repo(profile, &saved.repo, &saved.host, Slot::Main)?;
            config.open_runs = saved.open_runs;
            config.accepted_reopens = saved.accepted_reopens;
            let mut tracker = config.connect(profile).await?;
            if let Some(retries) = retries {
                // Runs from before the repository was linked still wait in this store.
                let pending = matches!(source, OpenRuns::Other(_)).then_some(retries);
                runs.closed = settle_saved(&store, &mut tracker, pending).await?;
            }
            if waiting {
                runs.waiting = tracker.waiting().await?;
            }
            Ok(())
        }
        .await;
        repos.push(RepositoryRuns {
            repo: saved.repo,
            host: saved.host,
            runs,
            error: result.err().map(|err| format!("{err:#}")),
        });
    }
    Ok(repos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{Fake, FakeIssue, config, done, evidence, running};
    use crate::tracker::tracking::{start_with, take_up_with};
    use std::sync::Mutex;

    const MERGED: &str = "claim: C-1 It works\n\
         work @worker:app verify=test claims=C-1 Make it\n\
         ship after work pr @worker:app";

    async fn merged_run(
        profile: &Profile,
        fake: &Arc<Fake>,
        before_finish: impl FnOnce(&mut Run),
    ) -> TrackedRun {
        config().save(&profile.tracker_path()).unwrap();
        let plan = Plan::parse(MERGED).unwrap();
        let mut run = Run::begin(
            Tracker::connect(fake.clone(), config()).await.unwrap(),
            &plan,
            "r1",
            "boss",
            Some(OpenRuns::Linked(profile.tracker_path())),
            &PlanInfo::default(),
        )
        .await
        .unwrap();
        before_finish(&mut run);
        end_merged(profile, tracking::follow(run, &plan), MERGED).await
    }

    /// Ends run `r1` of plan `text`, passed with its pull request merged, and saves it.
    async fn end_merged(profile: &Profile, tracking: tracking::Tracking, text: &str) -> TrackedRun {
        let plan = Plan::parse(text).unwrap();
        let mut ship = done("worker", None);
        if let StepState::Done { output, .. } = &mut ship {
            *output = "Pull request #9 was merged: https://github.com/acme/app/pull/9".into();
        }
        let states = BTreeMap::from([
            ("work".into(), done("worker", Some(evidence(Some("abc"))))),
            ("ship".into(), ship),
        ]);
        for step in &plan.steps {
            tracking.update(&step.id, &states[&step.id]);
        }
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r1".into();
        assert!(record.passed(), "{}", record.verdict_line());
        record.tracked = Some(tracking.finish(&record).await);
        record.save(&profile.runs_dir()).unwrap();
        record.tracked.unwrap()
    }

    async fn pass(profile: &Profile, fake: &Arc<Fake>, feed: &Mutex<Vec<String>>) -> TrackedRun {
        let path = profile.tracker_path();
        let config = TrackerConfig::load(&path).unwrap().unwrap();
        let mut tracker = Tracker::connect(fake.clone(), config).await.unwrap();
        let notify = |_: &str, message| feed.lock().unwrap().push(message);
        let retries = Retries::load(profile, &notify).await.unwrap();
        settle_saved(&OpenRuns::Linked(path), &mut tracker, Some(&retries))
            .await
            .unwrap();
        RunRecord::load(&profile.runs_dir(), "r1")
            .unwrap()
            .tracked
            .unwrap()
    }

    #[tokio::test]
    async fn settle_retries_a_server_error_on_later_passes_and_logs_each_close() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let fake = Fake::with(&[]);
        let tracked = merged_run(&profile, &fake, |_| {
            *fake.fail_closes.lock().unwrap() = vec![2, 1]
        })
        .await;
        let feed = Mutex::new(tracked.warnings(0).cloned().collect::<Vec<_>>());
        assert!(fake.open(2) && fake.open(1));
        assert_eq!(tracked.pending_closes.len(), 2);
        assert!(
            tracked
                .close_problems
                .iter()
                .any(|s| s.contains("acme/app#2: gh: HTTP 502"))
        );
        let first = pass(&profile, &fake, &feed).await;
        assert!(!fake.open(2) && fake.open(1));
        let work = &tracked.steps["work"];
        assert!(first.completed.unwrap().contains(work));
        // Only what was completed after the run ended has a time of its own (#4182).
        assert!(tracked.completed_late.is_empty());
        let late: Vec<_> = first.completed_late.keys().collect();
        assert_eq!(late, [&work.url]);
        assert_eq!(first.pending_closes.len(), 1);
        assert!(
            first
                .close_problems
                .iter()
                .any(|s| s.contains("#1:") && s.contains("502"))
        );
        let last = pass(&profile, &fake, &feed).await;
        assert!(!fake.open(1));
        assert_eq!(last.completed.unwrap().len(), 3);
        assert_eq!(last.completed_late.len(), 2);
        assert!(last.pending_closes.is_empty());
        let report =
            std::fs::read_to_string(profile.runs_dir().join("r1").join("report.md")).unwrap();
        assert!(report.contains("#1: gh: HTTP 502"), "{report}");
        assert!(report.contains("Confirmed completed: https://github.com/acme/app/issues/2"));
        let calls = fake.calls("closeIssue");
        pass(&profile, &fake, &feed).await;
        assert_eq!(fake.calls("closeIssue"), calls);
        for n in [1, 2] {
            let label = format!("acme/app#{n}:");
            let feed = feed.lock().unwrap();
            assert!(
                feed.iter().any(|s| s.contains(&label) && s.contains("502")),
                "{feed:?}"
            );
            assert!(
                feed.iter()
                    .any(|s| s.contains(&format!("{label} closed as completed"))),
                "{feed:?}"
            );
            assert_eq!(
                calls
                    .iter()
                    .filter(|c| c["issueId"] == format!("I{n}"))
                    .count(),
                2
            );
        }
    }

    #[tokio::test]
    async fn settle_finds_a_lost_step_after_the_run_issue_read_failed() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let fake = Fake::with(&[]);
        let tracked = merged_run(&profile, &fake, |run| {
            run.steps.remove("work").unwrap();
            // The PR step reads its own issue, then finish can't read the parent.
            *fake.read_failures.lock().unwrap() = [false, true].into();
        })
        .await;
        assert!(fake.open(2) && fake.open(1));
        assert!(
            tracked
                .close_problems
                .iter()
                .any(|p| p.contains("#1: could not read its sub-issues"))
        );
        let feed = Mutex::default();
        let found = pass(&profile, &fake, &feed).await;
        assert_eq!(found.pending_closes["I2"].number, 2);
        let settled = pass(&profile, &fake, &feed).await;
        assert!(settled.pending_closes.is_empty());
        assert_eq!(settled.completed.unwrap().len(), 3);
        assert!(!fake.open(2) && !fake.open(1));
    }

    #[tokio::test]
    async fn issues_reopened_before_finish_stay_open_without_a_retry() {
        for reopened in [1, 2, 3] {
            let dir = tempfile::tempdir().unwrap();
            let profile = Profile::open_in(dir.path(), "boss").unwrap();
            let fake = Arc::new(Fake {
                auto_close_done: true,
                ..Fake::default()
            });
            let tracked = merged_run(&profile, &fake, |_| {
                let mut issues = fake.issues.lock().unwrap();
                issues.get_mut(&reopened).unwrap().reason = Some("REOPENED".into());
            })
            .await;
            let label = format!("acme/app#{reopened}");
            assert!(
                tracked
                    .warnings(0)
                    .any(|p| p.contains(&label) && p.contains("reopened")),
                "{tracked:?}"
            );
            assert!(!tracked.pending_closes.contains_key(&format!("I{reopened}")));
            pass(&profile, &fake, &Mutex::default()).await;
            assert!(fake.open(reopened) && fake.open(1), "{tracked:?}");
            assert!(
                fake.calls("closeIssue")
                    .iter()
                    .all(|c| c["issueId"] != format!("I{reopened}"))
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn settle_recovers_unconfirmed_closes_when_tracking_times_out() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let fake = Fake::with(&[]);
        // The account can't post the closing comments before the boss saves the run.
        let tracked = merged_run(&profile, &fake, |run| {
            let pacer = Arc::new(Pacer::default());
            pacer.limited(Some(2 * FINISH_TIMEOUT));
            run.tracker.pacer = Some(pacer);
        })
        .await;
        assert_eq!(tracked.pending_closes.len(), 3);
        assert_eq!(tracked.close_problems.len(), 3);
        assert!(tracked.close_problems.iter().all(|p| p.contains("in time")));
        // The worker gets its turn but GitHub refuses one of its closes.
        fake.fail_closes.lock().unwrap().push(2);
        tokio::time::sleep(2 * FINISH_TIMEOUT).await;
        assert!(fake.open(2) && fake.open(1));
        let settled = pass(&profile, &fake, &Mutex::default()).await;
        assert!(settled.pending_closes.is_empty(), "{settled:?}");
        assert_eq!(settled.completed.unwrap().len(), 3);
        assert!(!fake.open(1) && !fake.open(2) && !fake.open(3));
    }

    #[tokio::test]
    async fn settle_records_a_reopened_issue_and_never_closes_it_again() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let fake = Fake::with(&[]);
        merged_run(&profile, &fake, |_| {
            *fake.fail_closes.lock().unwrap() = vec![2, 1]
        })
        .await;
        let feed = Mutex::default();
        pass(&profile, &fake, &feed).await;
        assert!(!fake.open(2) && fake.open(1));
        // The confirmed step was reopened. The parent's 502 also hid a successful
        // close followed by a reopen, which only GitHub's state reason can reveal.
        for n in [1, 2] {
            let mut issues = fake.issues.lock().unwrap();
            let issue = issues.get_mut(&n).unwrap();
            issue.open = true;
            issue.reason = Some("REOPENED".into());
        }
        let calls = fake.calls("closeIssue");
        let saved = pass(&profile, &fake, &feed).await;
        assert!(saved.pending_closes.is_empty());
        for n in [1, 2] {
            assert!(
                saved
                    .close_problems
                    .iter()
                    .any(|s| { s.contains(&format!("acme/app#{n}")) && s.contains("reopened") }),
                "{saved:?}"
            );
        }
        assert!(feed.lock().unwrap().iter().any(|s| s.contains("reopened")));
        fake.issues.lock().unwrap().get_mut(&2).unwrap().open = false;
        pass(&profile, &fake, &feed).await;
        assert!(fake.open(1));
        assert_eq!(fake.calls("closeIssue"), calls);
    }

    #[tokio::test]
    async fn settle_waits_for_a_shared_step_even_when_its_parent_is_closed() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let fake = Fake::with(&[]);
        let tracker = Tracker::connect(fake.clone(), config()).await.unwrap();
        let mut other = Claim::new(&tracker);
        let tracked = merged_run(&profile, &fake, |_| {
            // GitHub never linked this step under the run, and another plan uses it.
            fake.issues.lock().unwrap().get_mut(&2).unwrap().parent = None;
            other.register(
                &Issue {
                    repo: "acme/app".into(),
                    number: 2,
                    ..Issue::default()
                },
                true,
            );
        })
        .await;
        assert!(!fake.open(1) && fake.open(2));
        let feed = Mutex::default();
        let waiting = pass(&profile, &fake, &feed).await;
        assert!(fake.open(2));
        assert_eq!(waiting.pending_closes, tracked.pending_closes);
        assert!(
            feed.lock()
                .unwrap()
                .iter()
                .any(|s| s.contains("#2: another run"))
        );
        drop(other);
        let settled = pass(&profile, &fake, &feed).await;
        assert!(!fake.open(2));
        assert!(settled.pending_closes.is_empty());
        assert!(settled.completed.unwrap().contains(&tracked.steps["work"]));
    }

    /// Changes the saved run's tracking, as time or GitHub would.
    fn change_saved(profile: &Profile, change: impl FnOnce(&mut TrackedRun)) {
        RunRecord::update_saved(&profile.runs_dir(), "r1", |record| {
            change(record.tracked.as_mut().unwrap());
            Ok(true)
        })
        .unwrap();
    }

    /// A later run took the step's issue over and failed: its work isn't done.
    #[tokio::test]
    async fn settle_leaves_a_step_issue_a_later_run_took_over() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let fake = Fake::with(&[]);
        merged_run(&profile, &fake, |_| {
            *fake.fail_closes.lock().unwrap() = vec![2, 1]
        })
        .await;
        let plan = Plan::parse("track: #1\nwork @worker:app Make it again").unwrap();
        let later = start_with(fake.clone(), config(), &plan, "r2", "boss", None)
            .await
            .unwrap();
        assert_eq!(later.tracked.steps["work"].number, 2);
        let feed = Mutex::default();
        let waiting = pass(&profile, &fake, &feed).await;
        assert!(fake.open(2) && !waiting.pending_closes.contains_key("I2"));
        later.stop().await;
        let saved = pass(&profile, &fake, &feed).await;
        assert!(fake.open(2) && fake.open(1));
        assert!(!saved.pending_closes.contains_key("I2"), "{saved:?}");
        let why = "acme/app#2: left open because it no longer names this run";
        assert!(saved.close_problems.iter().any(|p| p.contains(why)));
        let feed = feed.lock().unwrap();
        assert_eq!(feed.iter().filter(|s| s.contains(why)).count(), 1);
    }

    /// Resuming a run leaves its step issues' text as it was, so it may name a run resumed
    /// some runs ago.
    #[tokio::test]
    async fn settle_closes_a_step_issue_that_names_a_run_resumed_before() {
        for (resumes, closes) in [(Some("r0b"), true), (None, false)] {
            let dir = tempfile::tempdir().unwrap();
            let profile = Profile::open_in(dir.path(), "boss").unwrap();
            let fake = Fake::with(&[]);
            merged_run(&profile, &fake, |_| {
                fake.fail_closes.lock().unwrap().push(2);
            })
            .await;
            {
                let mut issues = fake.issues.lock().unwrap();
                let body = &mut issues.get_mut(&2).unwrap().body;
                assert!(body.contains("run `r1`"), "{body}");
                *body = body.replace("run `r1`", "run `r0a`");
            }
            let runs = profile.runs_dir();
            let mut between = RunRecord::load(&runs, "r1").unwrap();
            between.id = "r0b".into();
            between.resumes = Some("r0a".into());
            between.tracked = None;
            between.save(&runs).unwrap();
            RunRecord::update_saved(&runs, "r1", |record| {
                record.resumes = resumes.map(str::to_owned);
                Ok(true)
            })
            .unwrap();
            let saved = pass(&profile, &fake, &Mutex::default()).await;
            assert_eq!(!fake.open(2), closes, "{saved:?}");
            assert!(!saved.pending_closes.contains_key("I2"), "{saved:?}");
        }
    }

    /// A resumed run reopens its closed issues itself, which GitHub goes on saying: only a
    /// reopen after that is a person's.
    #[tokio::test]
    async fn settle_retries_closing_issues_the_run_itself_reopened() {
        for person in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let profile = Profile::open_in(dir.path(), "boss").unwrap();
            config().save(&profile.tracker_path()).unwrap();
            let fake = Fake::with(&[]);
            let plan = Plan::parse(MERGED).unwrap();
            let stopped = start_with(fake.clone(), config(), &plan, "r0", "boss", None)
                .await
                .unwrap();
            let tracked = stopped.tracked.clone();
            stopped.stop().await;
            for n in [1, 2] {
                fake.issues.lock().unwrap().get_mut(&n).unwrap().open = false;
            }
            let resumed = take_up_with(
                fake.clone(),
                config(),
                &plan,
                "r1",
                "boss",
                Some(OpenRuns::Linked(profile.tracker_path())),
                &tracked,
                &PlanInfo {
                    resumes: Some(Resumed {
                        run: "r0".into(),
                        ..Resumed::default()
                    }),
                    ..PlanInfo::default()
                },
            )
            .await
            .unwrap();
            resumed.update("work", &running("worker"));
            fake.fail_closes.lock().unwrap().push(2);
            let ended = end_merged(&profile, resumed, MERGED).await;
            assert_eq!(fake.calls("reopenIssue").len(), 2);
            assert_eq!(ended.pending_closes.len(), 2, "{ended:?}");
            RunRecord::update_saved(&profile.runs_dir(), "r1", |record| {
                record.resumes = Some("r0".into());
                Ok(true)
            })
            .unwrap();
            if person {
                fake.reopen(1);
                fake.reopen(2);
            }
            let saved = pass(&profile, &fake, &Mutex::default()).await;
            assert!(saved.pending_closes.is_empty(), "{saved:?}");
            assert_eq!((fake.open(1), fake.open(2)), (person, person), "{saved:?}");
            let said = saved
                .close_problems
                .iter()
                .filter(|p| p.contains("reopened"));
            assert_eq!(said.count(), if person { 2 } else { 0 }, "{saved:?}");
        }
    }

    /// A step issue someone had reopened before the run took it over is the run's to close.
    #[tokio::test]
    async fn settle_retries_closing_an_issue_reopened_before_the_run_took_it_over() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        config().save(&profile.tracker_path()).unwrap();
        let fake = Fake::with(&[
            FakeIssue {
                number: 10,
                open: true,
                ..FakeIssue::default()
            },
            FakeIssue {
                number: 11,
                body: format!("Earlier run\n{}", step_marker("work")),
                parent: Some(10),
                ..FakeIssue::default()
            },
        ]);
        fake.reopen(11);
        fake.fail_closes.lock().unwrap().push(11);
        let text = format!("track: #10\n{MERGED}");
        let plan = Plan::parse(&text).unwrap();
        let tracking = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        let ended = end_merged(&profile, tracking, &text).await;
        assert!(ended.pending_closes.contains_key("I11"), "{ended:?}");
        let saved = pass(&profile, &fake, &Mutex::default()).await;
        assert!(
            !fake.open(11) && saved.pending_closes.is_empty(),
            "{saved:?}"
        );
    }

    /// The same for a run without a pull request, whose issue only waits among the open runs.
    #[tokio::test]
    async fn a_waiting_run_issue_the_run_reopened_settles_unless_a_person_reopens_it() {
        for person in [false, true] {
            let fake = Fake::with(&[
                FakeIssue {
                    number: 10,
                    body: format!("An earlier run's issue.\n\n{RUN_MARKER}r0 -->\n"),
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
            let store = OpenRuns::Linked(path.clone());
            let text = "track: #10\nnotes @worker Write the release notes";
            let plan = Plan::parse(text).unwrap();
            let store_of_run = Some(store.clone());
            let tracking = start_with(fake.clone(), config(), &plan, "r4", "boss", store_of_run)
                .await
                .unwrap();
            assert!(fake.open(10));
            tracking.update("notes", &done("worker", None));
            let states = BTreeMap::from([("notes".to_owned(), done("worker", None))]);
            let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
            record.id = "r4".into();
            tracking.finish(&record).await;
            let settle = || async {
                let config = TrackerConfig::load(&path).unwrap().unwrap();
                let mut tracker = Tracker::connect(fake.clone(), config).await.unwrap();
                let closed = settle_tracker(&store, &mut tracker).await.unwrap();
                (closed, TrackerConfig::load(&path).unwrap().unwrap())
            };
            let (closed, waiting) = settle().await;
            assert!(closed.is_empty());
            assert_eq!(waiting.open_runs, [10]);
            fake.issues.lock().unwrap().get_mut(&13).unwrap().open = false;
            if person {
                fake.reopen(10);
            }
            let (closed, left) = settle().await;
            assert_eq!(closed, if person { vec![] } else { vec![10] });
            assert_eq!(fake.open(10), person);
            assert!(left.open_runs.is_empty() && left.accepted_reopens.is_empty());
        }
    }

    #[tokio::test]
    async fn settle_drops_a_close_no_later_check_can_make_with_one_warning() {
        for (case, why) in [
            ("gone", "the issue no longer exists in acme/app"),
            ("host", "the issue is on another host"),
            ("changed", "another issue has its number now"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let profile = Profile::open_in(dir.path(), "boss").unwrap();
            let fake = Fake::with(&[]);
            merged_run(&profile, &fake, |_| {
                *fake.fail_closes.lock().unwrap() = vec![2, 1]
            })
            .await;
            match case {
                "gone" => {
                    fake.issues.lock().unwrap().remove(&2);
                }
                "host" => change_saved(&profile, |tracked| {
                    let step = tracked.pending_closes.get_mut("I2").unwrap();
                    step.url = step.url.replace("github.com", "ghe.example.com");
                }),
                _ => change_saved(&profile, |tracked| {
                    let step = tracked.pending_closes.remove("I2").unwrap();
                    tracked.pending_closes.insert("I99".into(), step);
                }),
            }
            let feed = Mutex::default();
            let saved = pass(&profile, &fake, &feed).await;
            assert!(
                !saved.pending_closes.values().any(|i| i.number == 2),
                "{case}: {saved:?}"
            );
            assert!(!saved.pending_since.contains_key("I2"), "{case}: {saved:?}");
            assert!(
                saved.close_problems.iter().any(|p| p.contains(why)),
                "{case}: {saved:?}"
            );
            pass(&profile, &fake, &feed).await;
            let feed = feed.lock().unwrap();
            let said = feed.iter().filter(|s| s.contains("acme/app#2: ")).count();
            assert_eq!(said, 1, "{case}: {feed:?}");
            assert!(feed.iter().any(|s| s.contains(why)), "{case}: {feed:?}");
        }
    }

    #[tokio::test]
    async fn settle_says_a_wait_once_and_leaves_the_issue_for_a_person_after_seven_days() {
        const DAY: u64 = 24 * 60 * 60;
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let fake = Fake::with(&[]);
        let tracked = merged_run(&profile, &fake, |_| {
            let person = FakeIssue {
                number: 50,
                open: true,
                parent: Some(1),
                ..FakeIssue::default()
            };
            fake.issues.lock().unwrap().insert(50, person);
        })
        .await;
        let since = tracked.pending_since["I1"];
        let feed = Mutex::<Vec<String>>::default();
        let said = || feed.lock().unwrap().clone();
        pass(&profile, &fake, &feed).await;
        let waiting = pass(&profile, &fake, &feed).await;
        assert_eq!(waiting.pending_since["I1"], since);
        assert_eq!(said().len(), 1, "{:?}", said());
        assert!(said()[0].contains("the run still has open sub-issues"));

        // Another problem is news, and so is the first one after it.
        fake.read_failures.lock().unwrap().push_back(true);
        pass(&profile, &fake, &feed).await;
        assert!(said()[1].contains("TLS handshake timeout"), "{:?}", said());
        pass(&profile, &fake, &feed).await;
        assert_eq!(said().len(), 3, "{:?}", said());

        change_saved(&profile, |t| {
            t.pending_since.insert("I1".into(), since - 6 * DAY);
        });
        let waiting = pass(&profile, &fake, &feed).await;
        assert!(waiting.pending_closes.contains_key("I1"));
        assert_eq!(said().len(), 3, "{:?}", said());

        change_saved(&profile, |t| {
            t.pending_since.insert("I1".into(), since - 7 * DAY);
        });
        let left = pass(&profile, &fake, &feed).await;
        assert!(left.pending_closes.is_empty() && left.pending_since.is_empty());
        let why = "left open after 7 days of retries: the run still has open sub-issues; \
                   close it by hand";
        assert!(said()[3].contains(why), "{:?}", said());
        assert!(left.close_problems.iter().any(|p| p.contains(why)));

        // It is a person's now, even once its sub-issues are closed.
        fake.issues.lock().unwrap().get_mut(&50).unwrap().open = false;
        pass(&profile, &fake, &feed).await;
        assert!(fake.open(1));
        assert_eq!(said().len(), 4, "{:?}", said());
    }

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
