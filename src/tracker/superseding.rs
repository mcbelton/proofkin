//! The step issues of runs a later plan superseded (#2813): runs on an issue that ended without
//! passing leave their step issues open, and a later plan that did the issue's work closes them
//! as not planned, so their run issues can close too (see [`Tracker::settle`]).
//!
//! [`superseded_runs`] finds those runs among the saved ones: a run's record is saved only once
//! it ended, so a running plan is never among them. [`close_superseded`] then closes the step
//! issues of each that Proofkin made for it (their step marker names the run), leaving alone
//! those already closed, those a person named (`issue=#N`), those a later run took over, and
//! those a run in this process still works on (see [`IN_USE`]). A run that passed does so when
//! it ends (see [`Run::finish`]), and so does Fix main first once the plan that fixed an
//! incident passed and main is green again (see [`crate::fix_main`]).

use std::collections::BTreeSet;

use super::*;

/// The plan that did an issue's work: its run, its plan's ID, the run it resumes, the pull
/// requests its pull request steps merged, by number and URL, and when it ended, if it did:
/// only runs that ended by then are superseded by it, not those that came after it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DoneBy {
    pub run: String,
    pub plan: Option<u64>,
    pub resumes: Option<String>,
    pub pulls: Vec<(u64, String)>,
    pub finished: Option<u64>,
}

impl DoneBy {
    /// The plan `run` did an issue's work, if it succeeded as [`Run::finish`] counts it and
    /// each of its pull request steps' pull requests merged (see [`run::merged_pulls`]).
    pub fn of(run: &RunRecord) -> Option<Self> {
        if !succeeded(run) {
            return None;
        }
        let pulls = run::merged_pulls(run)?;
        Some(Self {
            run: run.id.clone(),
            plan: run.plan,
            resumes: run.resumes.clone(),
            pulls: pulls.into_iter().map(|p| (p.number, p.url)).collect(),
            finished: (run.finished_unix > 0).then_some(run.finished_unix),
        })
    }

    /// The newest of the saved runs in `runs_dir` tracked on one of the issues `on` that did
    /// their work (see [`DoneBy::of`]).
    pub fn find(runs_dir: &Path, on: &[IssueRef]) -> Option<Self> {
        let mut runs = ended_on(runs_dir, on);
        runs.sort_by(|a, b| b.finished_unix.cmp(&a.finished_unix).then(b.id.cmp(&a.id)));
        runs.iter().find_map(Self::of)
    }
}

/// An ended run that a later plan superseded: its ID, its plan's ID, the repository of the
/// tracker it was tracked in, its issue, its steps' issues, and its plan's steps, by which the
/// step issues its saved state lost are found among its issue's sub-issues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Superseded {
    pub run: String,
    pub plan: Option<u64>,
    pub repo: Option<String>,
    pub issue: Option<IssueRef>,
    pub steps: BTreeMap<String, IssueRef>,
    pub step_ids: Vec<String>,
}

/// What [`close_superseded`] closed: the step issues, and the superseded run's issue when a run
/// made it and it is still open, which then closes once all its sub-issues are (see
/// [`Tracker::settle`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClosedSteps {
    pub issues: Vec<IssueRef>,
    pub(super) ids: Vec<String>,
    pub run_issue: Option<u64>,
    /// What went wrong closing some of them.
    pub problems: Vec<String>,
}

/// Where an issue is, `(host, owner/name, number)` in lower case, as its URL says.
pub(super) fn place(issue: &IssueRef) -> Option<(String, String, u64)> {
    let (host, repo) = issue.location()?;
    Some((
        host.to_ascii_lowercase(),
        repo.to_ascii_lowercase(),
        issue.number,
    ))
}

/// Whether `run` was tracked on one of the issues at `on`: its own issue, or a step's.
fn tracked_on(run: &TrackedRun, on: &BTreeSet<(String, String, u64)>) -> bool {
    !run.in_boards()
        && run
            .issue
            .iter()
            .chain(run.steps.values())
            .filter_map(place)
            .any(|p| on.contains(&p))
}

/// The saved runs in `runs_dir` tracked on one of the issues `on`. Each run's record is read
/// whole only when it is (see [`RunRecord::load`]); records that don't parse are left out.
fn ended_on(runs_dir: &Path, on: &[IssueRef]) -> Vec<RunRecord> {
    let on: BTreeSet<_> = on.iter().filter_map(place).collect();
    tracked_runs(runs_dir, |t| tracked_on(t, &on))
}

/// The saved runs in `runs_dir` whose tracking `keep` keeps, each read whole only then.
fn tracked_runs(runs_dir: &Path, keep: impl Fn(&TrackedRun) -> bool) -> Vec<RunRecord> {
    #[derive(Deserialize)]
    struct Tracked {
        #[serde(default)]
        tracked: Option<TrackedRun>,
    }
    let Ok(entries) = std::fs::read_dir(runs_dir) else {
        return Vec::new();
    };
    let mut runs = Vec::new();
    for entry in entries.flatten() {
        let Ok(text) = std::fs::read_to_string(entry.path().join("run.json")) else {
            continue;
        };
        let Ok(Tracked { tracked: Some(t) }) = serde_json::from_str::<Tracked>(&text) else {
            continue;
        };
        if !keep(&t) {
            continue;
        }
        let id = entry.file_name().to_string_lossy().into_owned();
        if let Ok(run) = RunRecord::load(runs_dir, &id) {
            runs.push(run);
        }
    }
    runs
}

/// Whether `run` ended as a run that did its work: it passed, or it has no claims and all its
/// steps are done (see [`Run::finish`]).
pub(super) fn succeeded(run: &RunRecord) -> bool {
    run.passed()
        || (run.claims.is_empty()
            && run
                .steps
                .iter()
                .all(|s| matches!(s.state, StepState::Done { .. })))
}

/// The ended runs that `by` superseded on the issues `on`: the saved runs in `runs_dir` tracked
/// on one of them (as their issue, or a step's) that didn't pass and ended by the time `by` did
/// (see [`DoneBy::finished`]), other than `by` itself and the runs it resumes, one after
/// another. Their steps' issues leave out those at `on`, the issues of the work itself.
pub fn superseded_runs(runs_dir: &Path, on: &[IssueRef], by: &DoneBy) -> Vec<Superseded> {
    superseded_among(&ended_on(runs_dir, on), on, by)
}

/// [`superseded_runs`] among the saved runs `saved`, read already.
fn superseded_among(saved: &[RunRecord], on: &[IssueRef], by: &DoneBy) -> Vec<Superseded> {
    let at: BTreeSet<_> = on.iter().filter_map(place).collect();
    let runs: Vec<&RunRecord> = saved
        .iter()
        .filter(|r| r.tracked.as_ref().is_some_and(|t| tracked_on(t, &at)))
        .collect();
    let mut chain = BTreeSet::from([by.run.clone()]);
    let mut next = by.resumes.clone();
    while let Some(id) = next.take() {
        if !chain.insert(id.clone()) {
            break;
        }
        next = runs
            .iter()
            .find(|r| r.id == id)
            .and_then(|r| r.resumes.clone());
    }
    let mut superseded: Vec<Superseded> = runs
        .iter()
        .filter(|run| !chain.contains(&run.id) && !succeeded(run))
        .filter(|run| by.finished.is_none_or(|ended| run.finished_unix <= ended))
        .filter_map(|run| {
            let tracked = run.tracked.as_ref()?;
            Some(Superseded {
                run: run.id.clone(),
                plan: run.plan,
                repo: tracked.repo.clone(),
                issue: tracked.issue.clone(),
                steps: tracked
                    .steps
                    .iter()
                    .filter(|(_, i)| place(i).is_some_and(|p| !at.contains(&p)))
                    .map(|(step, i)| (step.clone(), i.clone()))
                    .collect(),
                step_ids: run.steps.iter().map(|s| s.step.id.clone()).collect(),
            })
        })
        .collect();
    superseded.sort_by(|a, b| a.run.cmp(&b.run));
    superseded
}

/// The plan that superseded a saved run (see [`superseded_by`]), and the issues of that plan's
/// work the run was tracked on, as its own issue or a step's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupersededBy {
    pub by: DoneBy,
    pub issues: Vec<IssueRef>,
}

/// The plan that superseded each saved run in `runs_dir` that a later plan superseded, by the
/// run's ID (#2785): each run that did its issues' work (see [`DoneBy::of`]) supersedes the
/// runs [`superseded_runs`] finds on its own issue and those its steps name (`issue=#N`), as it
/// does when it closes their step issues, so a plan's card says what its tracker does. A run
/// several plans superseded is named with the first of them that ended after it, the one that
/// closed its step issues. The runs are read once.
pub fn superseded_by(runs_dir: &Path) -> BTreeMap<String, SupersededBy> {
    let mut saved = tracked_runs(runs_dir, |t| !t.in_boards());
    saved.sort_by(|a, b| a.finished_unix.cmp(&b.finished_unix).then(a.id.cmp(&b.id)));
    let mut found = BTreeMap::new();
    for run in &saved {
        let (Some(by), Some(tracked)) = (DoneBy::of(run), run.tracked.as_ref()) else {
            continue;
        };
        let named = run
            .steps
            .iter()
            .filter(|s| s.step.issue.is_some())
            .filter_map(|s| tracked.steps.get(&s.step.id));
        let on: Vec<IssueRef> = tracked.issue.iter().chain(named).cloned().collect();
        let at: BTreeSet<_> = on.iter().filter_map(place).collect();
        for earlier in superseded_among(&saved, &on, &by) {
            let mut seen = BTreeSet::new();
            let issues = saved
                .iter()
                .find(|r| r.id == earlier.run)
                .and_then(|r| r.tracked.as_ref())
                .into_iter()
                .flat_map(|t| t.issue.iter().chain(t.steps.values()))
                .filter(|i| place(i).is_some_and(|p| at.contains(&p) && seen.insert(p)))
                .cloned()
                .collect();
            let by = by.clone();
            found
                .entry(earlier.run)
                .or_insert(SupersededBy { by, issues });
        }
    }
    found
}

/// Whether a run in this process works on `issue` now (see [`IN_USE`]).
fn in_use(host: &str, issue: &Issue) -> bool {
    let key = (
        host.to_owned(),
        issue.repo.to_ascii_lowercase(),
        issue.number,
    );
    IN_USE
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .contains(&key)
}

/// "pull request [#9](…)", or "pull requests [#9](…) and [#10](…)".
fn pulls_named(pulls: &[(u64, String)]) -> String {
    let names: Vec<String> = pulls
        .iter()
        .map(|(number, url)| format!("[#{number}]({url})"))
        .collect();
    match names.as_slice() {
        [] => "its pull requests".to_owned(),
        [one] => format!("pull request {one}"),
        [first @ .., last] => format!("pull requests {} and {last}", first.join(", ")),
    }
}

/// What a step issue of `run` that `by` superseded says as it is closed.
fn superseded_comment(run: &Superseded, step: &str, by: &DoneBy) -> String {
    format!(
        "⏭️ {} passed and {} merged, doing the work {} was for. That run ended without finishing \
         it, so its step `{step}` won't be done: this issue is closed as not planned.",
        run_name_first(by.plan, &by.run),
        pulls_named(&by.pulls),
        run_name(run.plan, &run.run),
    )
}

/// Closes as not planned the open step issues that `tracker`'s account made for superseded run
/// `run` (see [`superseded_runs`]), each with a comment naming `by` and its merged pull
/// requests, its board item Done: those its saved state names and those among its issue's
/// sub-issues, each with the marker of one of its steps that names it (see [`made_for_step`]).
/// Issues on another host than the tracker's are left as they are, and so are those a run in
/// this process works on (see [`IN_USE`]). Each closes only once its comment is made, so one
/// whose comment GitHub refused stays open, for the next try. Fails, closing nothing, when the
/// issues can't be read; a comment or a close GitHub refused is in [`ClosedSteps::problems`].
pub async fn close_superseded(
    tracker: &Tracker,
    run: &Superseded,
    by: &DoneBy,
) -> Result<ClosedSteps> {
    let host = tracker.config.host.to_ascii_lowercase();
    let here = |issue: &IssueRef| {
        let (h, repo) = issue.location()?;
        h.eq_ignore_ascii_case(&host)
            .then(|| (repo.to_owned(), issue.number))
    };
    // Its issue, read with its sub-issues: those its saved state lost are among them.
    let run_issue = match run.issue.as_ref().and_then(here) {
        Some((repo, number)) => {
            let (mut found, _) = tracker.find_issues_in(&repo, &[number]).await?;
            found.remove(&number)
        }
        None => None,
    };
    let mut wanted: BTreeMap<(String, u64), Option<String>> = BTreeMap::new();
    for (step, issue) in &run.steps {
        if let Some(at) = here(issue) {
            wanted.insert(at, Some(step.clone()));
        }
    }
    for sub in run_issue.iter().flat_map(|i| &i.subs) {
        let marked = run
            .step_ids
            .iter()
            .any(|step| made_for_step(sub, &run.run, step));
        if sub.open && marked {
            wanted.entry((sub.repo.clone(), sub.number)).or_insert(None);
        }
    }
    let mut by_repo: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
    for (repo, number) in wanted.keys() {
        by_repo.entry(repo.as_str()).or_default().push(*number);
    }
    let mut found = Vec::new();
    for (repo, numbers) in by_repo {
        let (issues, _) = tracker.find_issues_in(repo, &numbers).await?;
        for number in numbers {
            if let Some(issue) = issues.get(&number) {
                let step = wanted[&(repo.to_owned(), number)].clone();
                found.push((step, issue.clone()));
            }
        }
    }
    let (mut comments, mut closing) = (Vec::new(), Vec::new());
    let mut seen = HashSet::new();
    for (step, issue) in &found {
        let step = match step {
            Some(step) if made_for_step(issue, &run.run, step) => step,
            Some(_) => continue,
            None => match run
                .step_ids
                .iter()
                .find(|s| made_for_step(issue, &run.run, s))
            {
                Some(step) => step,
                None => continue,
            },
        };
        if !issue.open || in_use(&host, issue) || !seen.insert(issue.id.clone()) {
            continue;
        }
        comments.push(tracking_comment(
            &issue.id,
            &superseded_comment(run, step, by),
        ));
        closing.push(issue);
    }
    let mut closed = ClosedSteps {
        run_issue: run_issue
            .as_ref()
            .filter(|i| i.open && made_by_a_run(i))
            .map(|i| i.number),
        ..ClosedSteps::default()
    };
    if comments.is_empty() {
        return Ok(closed);
    }
    let failed = |result: &Result<Value>| {
        let message = format!("{:#}", result.as_ref().err()?);
        (!message.to_lowercase().contains("already")).then_some(message)
    };
    // Each issue closes only once it says why: one whose comment GitHub refused stays open,
    // for the next try.
    let said = tracker.run_ops("StepsSupersededSaid", comments).await;
    let (mut ops, mut closes) = (Vec::new(), Vec::new());
    for (issue, result) in closing.into_iter().zip(&said) {
        if result.is_err() {
            continue;
        }
        closes.push((issue, ops.len()));
        ops.push(op(
            "closeIssue",
            "CloseIssueInput",
            json!({ "issueId": issue.id, "stateReason": "NOT_PLANNED" }),
        ));
        if let Some(item) = issue.item.as_deref() {
            ops.extend(tracker.status_op(item, Status::Done));
        }
    }
    let results = if ops.is_empty() {
        Vec::new()
    } else {
        tracker.run_ops("StepsSuperseded", ops).await
    };
    for (issue, at) in closes {
        if results.get(at).is_some_and(|r| failed(r).is_none()) {
            closed.ids.push(issue.id.clone());
            closed.issues.push(IssueRef {
                number: issue.number,
                url: issue.url.clone(),
            });
        }
    }
    closed.problems = said
        .iter()
        .filter_map(|r| r.as_ref().err().map(|err| format!("{err:#}")))
        .chain(results.iter().filter_map(failed))
        .map(|message| {
            format!(
                "closing the step issues of {} left open: {message}",
                run_name(run.plan, &run.run)
            )
        })
        .collect();
    Ok(closed)
}

/// Keeps run issue `number` among the open run issues of `config`'s repository in `store`, which
/// close once all their sub-issues are (see [`settle_tracker`]).
pub(super) fn keep_to_settle(store: &OpenRuns, config: &TrackerConfig, number: u64) -> Result<()> {
    store.update(config, |numbers| {
        if numbers.contains(&number) {
            false
        } else {
            numbers.push(number);
            true
        }
    })
}

/// Settles the issue `number` of a run `close_superseded` closed the step issues of, in
/// `tracker`'s repository (see [`ClosedSteps::run_issue`]): closed now if all its sub-issues are,
/// else kept among the profile's open run issues, settled later (see [`settle`]).
pub async fn settle_superseded(profile: &Profile, tracker: &Tracker, number: u64) -> Result<()> {
    let config = &tracker.config;
    let (store, _) = Slot::for_repo(profile, &config.repo, &config.host, Slot::Main)?;
    keep_to_settle(&store, config, number)?;
    let mut tracker = tracker.clone();
    tracker.config.open_runs = vec![number];
    settle_tracker(&store, &mut tracker).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{Fake, FakeIssue, config, done, said_by_tracking};
    use crate::tracker::tracking::{start_planned, start_with, take_up_with};

    const PULL: &str = "https://github.com/acme/app/pull/9";

    fn issue(number: u64) -> IssueRef {
        IssueRef {
            number,
            url: format!("https://github.com/acme/app/issues/{number}"),
        }
    }

    fn failed() -> StepState {
        StepState::Failed {
            peer: Some("worker".into()),
            error: "The fix doesn't build.".into(),
            evidence: None,
            verified: false,
            model: None,
            note: None,
            machine_stop: None,
        }
    }

    /// A pull request step whose pull request #9 merged.
    fn merged() -> StepState {
        StepState::Done {
            peer: "worker".into(),
            output: format!("Pull request #9 was merged: {PULL}"),
            evidence: None,
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
        }
    }

    /// Saves run `id` of `text` in `runs`, its steps in `states`, tracked on `tracked`.
    fn save(
        runs: &Path,
        id: &str,
        text: &str,
        states: &BTreeMap<String, StepState>,
        tracked: TrackedRun,
        resumes: Option<&str>,
        finished: u64,
    ) {
        let plan = Plan::parse(text).unwrap();
        let mut record = RunRecord::new("boss", "id", text, &plan, states, 0);
        record.id = id.into();
        record.tracked = Some(tracked);
        record.resumes = resumes.map(str::to_owned);
        record.finished_unix = finished;
        record.save(runs).unwrap();
    }

    /// Issue #2813: a plan that passed once its pull request merged closes as not planned the
    /// step issues that an earlier run on its issue left open when it failed, as Fix main
    /// first's plans on a `P0` issue do (`issue=#10`), saying which plan did the work. With
    /// the work issue closed by the plan's own step, the earlier run's issue then has nothing
    /// open under it and closes as done.
    #[tokio::test]
    async fn a_passed_plan_closes_the_step_issues_a_failed_run_on_its_issue_left_open() {
        let fake = Fake::with(&[FakeIssue {
            number: 10,
            title: "CI is failing on main".into(),
            open: true,
            body: "The tests fail.".into(),
            ..FakeIssue::default()
        }]);
        // A repository of its own: claims are per process, and tests run at once.
        let repo = TrackerConfig {
            repo: "acme/superseded".into(),
            project: None,
            ..config()
        };
        let dir = tempfile::tempdir().unwrap();
        let (runs, path) = (dir.path().join("runs"), dir.path().join("tracker.json"));
        repo.save(&path).unwrap();

        // Run r1 makes its issue (#11) and its check step's (#12), and fails.
        let first = "check @worker:app Find the merge that broke main\n\
                     fix after check @worker:app issue=#10 Fix it";
        let plan = Plan::parse(first).unwrap();
        let tracking = start_with(fake.clone(), repo.clone(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        tracking.update("check", &failed());
        let states = BTreeMap::from([("check".to_owned(), failed())]);
        let mut record = RunRecord::new("boss", "id", first, &plan, &states, 0);
        record.id = "r1".into();
        let tracked = tracking.finish(&record).await;
        assert_eq!(tracked.steps["check"].number, 12);
        record.tracked = Some(tracked);
        record.save(&runs).unwrap();
        assert!(fake.open(11) && fake.open(12));

        // Run r2 fixes it: its pull request merged.
        let second = "fix @worker:app issue=#10 Fix it\nship after fix pr @worker:app";
        let plan = Plan::parse(second).unwrap();
        let info = PlanInfo {
            runs: Some(runs.clone()),
            ..PlanInfo::default()
        };
        let store = Some(OpenRuns::Linked(path.clone()));
        let tracking = start_planned(
            fake.clone(),
            repo.clone(),
            &plan,
            "r2",
            "boss",
            store,
            &info,
        )
        .await
        .unwrap();
        let states = BTreeMap::from([
            ("fix".to_owned(), done("worker", None)),
            ("ship".to_owned(), merged()),
        ]);
        for (step, state) in &states {
            tracking.update(step, state);
        }
        let mut record = RunRecord::new("boss", "id", second, &plan, &states, 0);
        record.id = "r2".into();
        let ended = tracking.finish(&record).await;
        // The work issue keeps the parent r1 gave it.
        let stays = "#10 (step fix) is a sub-issue of #11, so it stays there";
        assert_eq!(ended.problems, [stays]);

        let closed = fake.calls("closeIssue");
        let check = closed.iter().find(|c| c["issueId"] == "I12").unwrap();
        assert_eq!(check["stateReason"], "NOT_PLANNED");
        let said = format!(
            "⏭️ Run `r2` passed and pull request [#9]({PULL}) merged, doing the work run `r1` was \
             for. That run ended without finishing it, so its step `check` won't be done: this \
             issue is closed as not planned."
        );
        let comments = fake.calls("addComment");
        assert!(
            comments
                .iter()
                .any(|c| c["subjectId"] == "I12" && c["body"] == said_by_tracking(&said).as_str()),
            "{comments:?}"
        );
        assert!(!fake.open(12));
        // r2's fix step closed the work issue, so r1's issue has nothing open left under it and
        // settles as done, after its step issue closed.
        let order: Vec<&Value> = closed.iter().map(|c| &c["issueId"]).collect();
        let at = |id: &str| order.iter().position(|c| *c == id).unwrap();
        assert!(at("I10") < at("I11") && at("I12") < at("I11"), "{order:?}");
        let first = closed.iter().find(|c| c["issueId"] == "I11").unwrap();
        assert_eq!(first["stateReason"], "COMPLETED");
        assert!(!fake.open(10) && !fake.open(11));
        let config = TrackerConfig::load(&path).unwrap().unwrap();
        assert!(!config.open_runs.contains(&11), "{:?}", config.open_runs);
    }

    /// A superseded run's issue in another repository than the passing plan's tracker isn't
    /// kept among that repository's run issues to settle, where its number names another
    /// issue: the plan says it is left for a person to close once its sub-issues are.
    #[tokio::test]
    async fn an_earlier_runs_issue_in_another_repository_isnt_settled_in_this_one() {
        let fake = Fake::with(&[FakeIssue {
            number: 10,
            title: "CI is failing on main".into(),
            open: true,
            body: "The tests fail.".into(),
            ..FakeIssue::default()
        }]);
        // Repositories of their own: claims are per process, and tests run at once.
        let elsewhere = TrackerConfig {
            repo: "acme/elsewhere".into(),
            project: None,
            ..config()
        };
        let here = TrackerConfig {
            repo: "acme/across".into(),
            project: None,
            ..config()
        };
        let dir = tempfile::tempdir().unwrap();
        let (runs, path) = (dir.path().join("runs"), dir.path().join("tracker.json"));
        here.save(&path).unwrap();

        // Run r1, tracked in acme/elsewhere, makes its issue (#11) and its check step's (#12),
        // and fails.
        let first = "check @worker:app Find the merge that broke main\n\
                     fix after check @worker:app issue=#10 Fix it";
        let plan = Plan::parse(first).unwrap();
        let tracking = start_with(fake.clone(), elsewhere, &plan, "r1", "boss", None)
            .await
            .unwrap();
        tracking.update("check", &failed());
        let states = BTreeMap::from([("check".to_owned(), failed())]);
        let mut record = RunRecord::new("boss", "id", first, &plan, &states, 0);
        record.id = "r1".into();
        let tracked = tracking.finish(&record).await;
        assert_eq!(tracked.issue.as_ref().unwrap().number, 11);
        record.tracked = Some(tracked);
        record.save(&runs).unwrap();

        // Run r2, tracked in acme/across, fixes it: its pull request merged.
        let second = "fix @worker:app issue=#10 Fix it\nship after fix pr @worker:app";
        let plan = Plan::parse(second).unwrap();
        let info = PlanInfo {
            runs: Some(runs.clone()),
            ..PlanInfo::default()
        };
        let store = Some(OpenRuns::Linked(path.clone()));
        let tracking = start_planned(fake.clone(), here, &plan, "r2", "boss", store, &info)
            .await
            .unwrap();
        let states = BTreeMap::from([
            ("fix".to_owned(), done("worker", None)),
            ("ship".to_owned(), merged()),
        ]);
        for (step, state) in &states {
            tracking.update(step, state);
        }
        let mut record = RunRecord::new("boss", "id", second, &plan, &states, 0);
        record.id = "r2".into();
        let ended = tracking.finish(&record).await;

        assert!(!fake.open(12));
        assert!(fake.open(11));
        let closed = fake.calls("closeIssue");
        assert!(closed.iter().all(|c| c["issueId"] != "I11"), "{closed:?}");
        let left = "acme/elsewhere#11, the issue of run `r1`, is in another repository";
        assert!(
            ended.problems.iter().any(|p| p.starts_with(left)),
            "{:?}",
            ended.problems
        );
        let config = TrackerConfig::load(&path).unwrap().unwrap();
        assert!(!config.open_runs.contains(&11), "{:?}", config.open_runs);
    }

    /// Issue #2813: the step issues of a plan still running stay open when another plan on the
    /// same issue passes. Run r3 resumes failed run r1 on r1's issues and still runs, and run r4,
    /// a new plan on the issue, still runs on its own: run r2 passes, and none of their issues
    /// closes, not even r1's, which r3 works on now.
    #[tokio::test]
    async fn the_step_issues_of_a_plan_still_running_stay_open() {
        // Numbers no other test's run uses: claims are per process, and tests run at once.
        let work = 28_150;
        let fake = Fake::with(&[FakeIssue {
            number: work,
            title: "CI is failing on main".into(),
            open: true,
            ..FakeIssue::default()
        }]);
        let dir = tempfile::tempdir().unwrap();
        let runs = dir.path().join("runs");
        let text = format!(
            "check @worker:app Find the merge that broke main\n\
             fix after check @worker:app issue=#{work} Fix it"
        );
        let plan = Plan::parse(&text).unwrap();

        // Run r1 makes its issue and its check step's, and fails.
        let tracking = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        tracking.update("check", &failed());
        let states = BTreeMap::from([("check".to_owned(), failed())]);
        let mut record = RunRecord::new("boss", "id", &text, &plan, &states, 0);
        record.id = "r1".into();
        let tracked = tracking.finish(&record).await;
        let (r1_issue, r1_check) = (
            tracked.issue.clone().unwrap(),
            tracked.steps["check"].clone(),
        );
        record.tracked = Some(tracked.clone());
        record.save(&runs).unwrap();

        // Run r3 resumes it, and run r4 starts on the issue: both still run.
        let resuming = PlanInfo {
            resumes: Some(Resumed {
                run: "r1".into(),
                ..Resumed::default()
            }),
            ..PlanInfo::default()
        };
        let info = |i: &PlanInfo| PlanInfo {
            runs: Some(runs.clone()),
            ..i.clone()
        };
        let r3 = take_up_with(
            fake.clone(),
            config(),
            &plan,
            "r3",
            "boss",
            None,
            &tracked,
            &info(&resuming),
        )
        .await
        .unwrap();
        let r4 = start_planned(
            fake.clone(),
            config(),
            &plan,
            "r4",
            "boss",
            None,
            &info(&PlanInfo::default()),
        )
        .await
        .unwrap();
        let (r4_issue, r4_check) = (
            r4.tracked.issue.clone().unwrap(),
            r4.tracked.steps["check"].clone(),
        );
        assert_ne!(r4_check, r1_check);

        // Run r2 fixes it: its pull request merged.
        let second = format!("fix @worker:app issue=#{work} Fix it\nship after fix pr @worker:app");
        let fixing = Plan::parse(&second).unwrap();
        let tracking = start_planned(
            fake.clone(),
            config(),
            &fixing,
            "r2",
            "boss",
            None,
            &info(&PlanInfo::default()),
        )
        .await
        .unwrap();
        let states = BTreeMap::from([
            ("fix".to_owned(), done("worker", None)),
            ("ship".to_owned(), merged()),
        ]);
        for (step, state) in &states {
            tracking.update(step, state);
        }
        let mut record = RunRecord::new("boss", "id", &second, &fixing, &states, 0);
        record.id = "r2".into();
        tracking.finish(&record).await;

        let closed = fake.calls("closeIssue");
        for issue in [&r1_issue, &r1_check, &r4_issue, &r4_check] {
            let id = json!(format!("I{}", issue.number));
            assert!(fake.open(issue.number), "#{} closed", issue.number);
            assert!(!closed.iter().any(|c| c["issueId"] == id), "{closed:?}");
        }
        drop((r3, r4));
    }

    /// Issue #2813: while the work issue is still open, the earlier run's issue stays open with
    /// the run issues to settle, and closes once the work issue does.
    #[tokio::test]
    async fn an_earlier_runs_issue_settles_once_the_work_issue_closes() {
        let fake = Fake::with(&[
            FakeIssue {
                number: 10,
                title: "CI is failing on main".into(),
                open: true,
                parent: Some(11),
                ..FakeIssue::default()
            },
            FakeIssue {
                number: 11,
                title: "Run r1".into(),
                open: true,
                body: format!("Run `r1`\n\n{}", crate::tracker::RUN_MARKER),
                ..FakeIssue::default()
            },
        ]);
        let repo = TrackerConfig {
            repo: "acme/settling".into(),
            project: None,
            ..config()
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tracker.json");
        repo.save(&path).unwrap();
        let store = OpenRuns::Linked(path.clone());
        keep_to_settle(&store, &repo, 11).unwrap();

        let mut tracker = Tracker::connect(fake.clone(), repo.clone()).await.unwrap();
        tracker.config.open_runs = vec![11];
        let settled = settle_tracker(&store, &mut tracker).await.unwrap();
        assert!(settled.is_empty(), "{settled:?}");
        assert!(fake.open(11));
        assert_eq!(TrackerConfig::load(&path).unwrap().unwrap().open_runs, [11]);

        fake.issues.lock().unwrap().get_mut(&10).unwrap().open = false;
        let mut tracker = Tracker::connect(fake.clone(), repo).await.unwrap();
        tracker.config.open_runs = vec![11];
        assert_eq!(settle_tracker(&store, &mut tracker).await.unwrap(), [11]);
        assert!(!fake.open(11));
    }

    /// Issue #2813: the runs a plan superseded are the ended runs on its issues that didn't
    /// pass, ended by the time it did. Not the plan's own run nor the runs it resumes, one after
    /// another, not another run that passed, not one that ended after it, and not a run on other
    /// issues. The plan that did the work is the newest run on the issue that passed with its
    /// pull requests merged.
    #[test]
    fn only_ended_runs_on_the_issue_that_didnt_pass_are_superseded() {
        let dir = tempfile::tempdir().unwrap();
        let runs = dir.path();
        let text = "fix @worker:app issue=#10 Fix it\nship after fix pr @worker:app";
        let broke = BTreeMap::from([("fix".to_owned(), failed())]);
        let fixed = BTreeMap::from([
            ("fix".to_owned(), done("worker", None)),
            ("ship".to_owned(), merged()),
        ]);
        let on = |work: u64, own: u64| TrackedRun {
            repo: Some("acme/app".into()),
            issue: Some(issue(own)),
            steps: BTreeMap::from([("fix".to_owned(), issue(work))]),
            ..TrackedRun::default()
        };
        save(runs, "r1", text, &broke, on(10, 11), None, 1);
        save(runs, "r2", text, &broke, on(10, 12), None, 2);
        save(runs, "r3", text, &broke, on(10, 12), Some("r2"), 3);
        save(runs, "r4", text, &fixed, on(10, 12), Some("r3"), 6);
        save(runs, "r5", text, &fixed, on(10, 13), None, 5);
        save(runs, "r6", text, &broke, on(20, 14), None, 4);
        save(runs, "r7", text, &broke, on(10, 15), None, 7);

        let by = DoneBy::find(runs, &[issue(10)]).unwrap();
        let pulls = vec![(9, PULL.to_owned())];
        assert_eq!(
            by,
            DoneBy {
                run: "r4".into(),
                plan: None,
                resumes: Some("r3".into()),
                pulls,
                finished: Some(6),
            }
        );
        let superseded = superseded_runs(runs, &[issue(10)], &by);
        assert_eq!(superseded.len(), 1, "{superseded:?}");
        assert_eq!(superseded[0].run, "r1");
        assert_eq!(superseded[0].issue, Some(issue(11)));
        // The work issue is the plan's to close, not one of r1's step issues.
        assert!(superseded[0].steps.is_empty());
        assert_eq!(superseded[0].step_ids, ["fix", "ship"]);
        assert!(DoneBy::find(runs, &[issue(30)]).is_none());

        // Each is named with the first plan that did the work after it ended: r5, which
        // ended before r4. r7 ended after both, so neither superseded it.
        let named = superseded_by(runs);
        let by: Vec<(&str, &str)> = named
            .iter()
            .map(|(run, s)| (run.as_str(), s.by.run.as_str()))
            .collect();
        assert_eq!(by, [("r1", "r5"), ("r2", "r5"), ("r3", "r5")]);
    }

    /// Issue #2813: closing a superseded run's step issues closes only the open ones its
    /// steps' markers say it made, as not planned: those its saved state names, and those it
    /// lost, found among its issue's sub-issues. Not one already closed, one a later run took
    /// over, a person's, or one a run in this process works on now.
    #[tokio::test]
    async fn closing_a_superseded_runs_step_issues_leaves_others_alone() {
        let made = |step: &str, run: &str| format!("{}\nStep of run `{run}`", step_marker(step));
        let sub = |number: u64, open: bool, body: String| FakeIssue {
            number,
            open,
            body,
            parent: Some(28_130),
            ..FakeIssue::default()
        };
        // Numbers no other test's run uses: claims are per process, and tests run at once.
        let busy = 28_136;
        let fake = Fake::with(&[
            FakeIssue {
                number: 28_130,
                open: true,
                body: format!("{RUN_MARKER}r1 -->"),
                ..FakeIssue::default()
            },
            sub(28_131, true, made("a", "r1")),
            sub(28_132, false, made("b", "r1")),
            sub(28_133, true, made("c", "r9")),
            sub(28_134, true, "A person's part".into()),
            sub(28_135, true, made("d", "r1")),
            sub(busy, true, made("e", "r1")),
        ]);
        let tracker = Tracker::connect(fake.clone(), config()).await.unwrap();
        let run = Superseded {
            run: "r1".into(),
            plan: Some(4),
            repo: Some("acme/app".into()),
            issue: Some(issue(28_130)),
            steps: BTreeMap::from([
                ("a".to_owned(), issue(28_131)),
                ("b".to_owned(), issue(28_132)),
                ("c".to_owned(), issue(28_133)),
                ("e".to_owned(), issue(busy)),
            ]),
            step_ids: ["a", "b", "c", "d", "e"].map(str::to_owned).to_vec(),
        };
        let by = DoneBy {
            run: "r2".into(),
            plan: Some(5),
            resumes: None,
            pulls: vec![(9, PULL.to_owned())],
            finished: None,
        };
        let key = ("github.com".to_owned(), "acme/app".to_owned(), busy);
        IN_USE.lock().unwrap().insert(key.clone());
        let closed = close_superseded(&tracker, &run, &by).await;
        IN_USE.lock().unwrap().remove(&key);
        let closed = closed.unwrap();

        assert_eq!(closed.issues, [issue(28_131), issue(28_135)]);
        assert_eq!(closed.run_issue, Some(28_130));
        assert!(closed.problems.is_empty(), "{:?}", closed.problems);
        let calls = fake.calls("closeIssue");
        let ids: Vec<&Value> = calls.iter().map(|c| &c["issueId"]).collect();
        assert_eq!(ids, [&json!("I28131"), &json!("I28135")]);
        assert!(calls.iter().all(|c| c["stateReason"] == "NOT_PLANNED"));
        let said = "⏭️ Plan 5 (run `r2`) passed and pull request \
                    [#9](https://github.com/acme/app/pull/9) merged, doing the work plan 4 (run \
                    `r1`) was for. That run ended without finishing it, so its step `d` won't be \
                    done: this issue is closed as not planned.";
        let comments = fake.calls("addComment");
        assert!(
            comments
                .iter()
                .any(|c| c["subjectId"] == "I28135" && c["body"] == said_by_tracking(said).as_str()),
            "{comments:?}"
        );
        for open in [28_130, 28_133, 28_134, busy] {
            assert!(fake.open(open), "#{open}");
        }
    }

    /// A superseded run's step issue closes only once it says why: one whose comment GitHub
    /// refuses stays open, the refusal among the problems, for the next try; the others close.
    #[tokio::test]
    async fn a_step_issue_whose_comment_github_refuses_stays_open() {
        let made = |step: &str| format!("{}\nStep of run `r1`", step_marker(step));
        let sub = |number: u64, step: &str| FakeIssue {
            number,
            open: true,
            body: made(step),
            ..FakeIssue::default()
        };
        // Numbers no other test's run uses: claims are per process, and tests run at once.
        let fake = Arc::new(Fake {
            issues: std::sync::Mutex::new(
                [sub(28_161, "a"), sub(28_162, "b")]
                    .into_iter()
                    .map(|i| (i.number, i))
                    .collect(),
            ),
            refuse_comments: vec![28_162],
            ..Fake::default()
        });
        let tracker = Tracker::connect(fake.clone(), config()).await.unwrap();
        let run = Superseded {
            run: "r1".into(),
            plan: None,
            repo: Some("acme/app".into()),
            issue: None,
            steps: BTreeMap::from([
                ("a".to_owned(), issue(28_161)),
                ("b".to_owned(), issue(28_162)),
            ]),
            step_ids: ["a", "b"].map(str::to_owned).to_vec(),
        };
        let by = DoneBy {
            run: "r2".into(),
            pulls: vec![(9, PULL.to_owned())],
            ..DoneBy::default()
        };
        let closed = close_superseded(&tracker, &run, &by).await.unwrap();

        assert_eq!(closed.issues, [issue(28_161)]);
        assert_eq!(closed.problems.len(), 1, "{:?}", closed.problems);
        assert!(!fake.open(28_161));
        assert!(fake.open(28_162));
        let calls = fake.calls("closeIssue");
        assert!(calls.iter().all(|c| c["issueId"] != "I28162"), "{calls:?}");
    }
}
