//! The owner's one-time cleanup after upgrading to the release that fixes #2813, on the next
//! tracker sync (see [`sync`]). Before it, plans left behind what that release no longer leaves:
//!
//! - the step issues of ended runs whose work a later plan finished stayed open, so their
//!   parents never closed. The cleanup closes them as not planned, naming the plan that did the
//!   work, as a plan that passes does now (see [`close_superseded`]), issue by issue: a plan
//!   saved before #2975 finished the issues of its work that are closed as completed now. Their
//!   run issues then close once all their sub-issues are (see [`settle_superseded`]), if every
//!   issue of their work is finished;
//! - issues stayed In Progress on the board after their plan ended. The cleanup moves each
//!   open issue that is In Progress but that no plan works on back to the status it had before
//!   its last plan, or Ready when that isn't known, and clears its Agent field (see
//!   [`Tracker::return_to_earlier_status`]). When the last plan that worked on it is known, it
//!   says what that plan merged and what is left, as a plan that ends does now. One whose Agent
//!   field names someone other than the last of this agent's runs on it left there (its agent
//!   on its own issue, a step's agent on that step's), or that none of this agent's runs worked
//!   on but whose Agent field names someone, is left as it is: on a board several agents share,
//!   it may be another agent's plan, running now. It says what is left before it lets go of
//!   the issue, so one whose comment GitHub refused stays In Progress for the next try.
//!
//! Closed issues stay as they are, and so does everything a plan still running works on: the
//! issues of the runs kept for a restart (see [`Profile::runs_in_progress_dir`]), of the runs
//! they resume, and those runs in this process hold (see [`WorkingIssues`]).
//! The boss records the cleanup in its state ([`Profile::tracker_cleanups_path`]) once it ran
//! with no problem, so it runs only once; after a problem, the next sync tries again, and what
//! it did already isn't done twice: it acts only on open step issues and on In Progress items.
//! One process cleans up at a time, holding a lock beside the state while it does: a sync from
//! the web UI and one from the command line don't do it twice.

use std::collections::BTreeSet;

use super::run::{left_comment, pulls_merged};
use super::superseding::{Saved, finished_issues, place, succeeded, superseded_among, work_of};
use super::*;

/// The cleanup's name in the boss's state.
const CLEANUP: &str = "2813";
/// The most pages of a board's items read, [`BOARD_PAGE`] to a page.
const BOARD_PAGES: usize = 50;
const BOARD_PAGE: usize = 100;

/// One cleanup at a time in this process; other processes wait for the lock beside the state
/// (see [`clean_up_with`]).
static CLEANING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// What the cleanup did: the step issues it closed as not planned, the issues it moved back
/// from In Progress, and what went wrong (the next sync tries again).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Cleaned {
    pub closed: Vec<IssueRef>,
    pub moved: Vec<IssueRef>,
    pub problems: Vec<String>,
}

impl Cleaned {
    /// What it did, in a line, if it did anything.
    pub fn summary(&self) -> Option<String> {
        let urls = |issues: &[IssueRef]| {
            let urls: Vec<&str> = issues.iter().map(|i| i.url.as_str()).collect();
            urls.join(", ")
        };
        let mut parts = Vec::new();
        if !self.closed.is_empty() {
            parts.push(format!(
                "closed {} step issue{} of runs a later plan superseded as not planned ({})",
                self.closed.len(),
                plural(self.closed.len()),
                urls(&self.closed)
            ));
        }
        if !self.moved.is_empty() {
            parts.push(format!(
                "moved {} issue{} no plan works on out of In Progress ({})",
                self.moved.len(),
                plural(self.moved.len()),
                urls(&self.moved)
            ));
        }
        (!parts.is_empty()).then(|| format!("Tracker cleanup: {}", parts.join("; ")))
    }
}

/// The cleanups done, as the boss's state keeps them.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Done {
    #[serde(default)]
    done: BTreeSet<String>,
}

impl Done {
    fn load(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("reading {}", path.display())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn record(path: &Path, name: &str) -> Result<()> {
        let _lock = FileLock::acquire(path)?;
        let mut done = Self::load(path)?;
        if done.done.insert(name.to_owned()) {
            write_atomic(path, &serde_json::to_vec_pretty(&done)?)?;
        }
        Ok(())
    }
}

/// A plan run going on, as kept for a restart: its ID, its issues and the run it resumes.
#[derive(Debug, Default, Deserialize)]
struct Going {
    #[serde(default)]
    run_id: String,
    #[serde(default)]
    tracked: Option<TrackedRun>,
    #[serde(default)]
    resumes: Option<GoingOn>,
}

#[derive(Debug, Default, Deserialize)]
struct GoingOn {
    #[serde(default)]
    run: String,
}

/// What the plans still running work on: their runs and the runs they resume, and their
/// issues, by [`closed_work::at`].
#[derive(Debug, Default)]
pub(super) struct Busy {
    runs: BTreeSet<String>,
    issues: BTreeSet<(String, String, u64)>,
}

impl Busy {
    /// The runs kept in `dir` for a restart (see [`Profile::runs_in_progress_dir`]). Fails when
    /// one can't be read: the cleanup can't tell then what they work on.
    pub(super) fn read(dir: &Path) -> Result<Self> {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(err).with_context(|| format!("reading {}", dir.display())),
        };
        let mut busy = Self::default();
        for entry in entries {
            let path = entry?.path();
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let bytes =
                std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
            let going: Going = serde_json::from_slice(&bytes)
                .with_context(|| format!("reading {}", path.display()))?;
            busy.runs.insert(going.run_id);
            busy.runs.extend(going.resumes.map(|r| r.run));
            if let Some(tracked) = &going.tracked {
                let issues = tracked.issue.iter().chain(tracked.steps.values());
                busy.issues.extend(issues.filter_map(closed_work::at));
            }
        }
        busy.runs.remove("");
        Ok(busy)
    }

    pub(super) fn has(&self, issue: &IssueRef) -> bool {
        closed_work::at(issue).is_some_and(|at| self.issues.contains(&at))
    }

    /// Whether run `id` goes on, or a run that resumes it does.
    pub(super) fn is_going(&self, id: &str) -> bool {
        self.runs.contains(id)
    }
}

/// Whether a run in this process works on step issue `repo#number` of `tracker`'s now.
fn in_use(tracker: &Tracker, repo: &str, number: u64) -> bool {
    tracker
        .api
        .working()
        .step_in_use(&tracker.config.host, repo, number)
}

/// The saved runs in `runs_dir` that were tracked on GitHub; those that don't load are left out.
fn saved_runs(runs_dir: &Path) -> Vec<RunRecord> {
    let Ok(entries) = std::fs::read_dir(runs_dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let id = entry.file_name().to_string_lossy().into_owned();
            RunRecord::load(runs_dir, &id).ok()
        })
        .filter(|run| run.tracked.as_ref().is_some_and(|t| !t.in_boards()))
        .collect()
}

/// Whether `agent`, the Agent field on the issue `at`, is what `run`, the last of this agent's
/// runs on it, left there: its agent's name on its own issue, or a step's agent on that step's
/// issue (a person named `you` or `me` as `login`). Another name there is another agent's.
fn left_by(
    run: &RunRecord,
    tracked: &TrackedRun,
    at: &(String, String, u64),
    agent: &str,
    login: &str,
) -> bool {
    let is = |name: &str| {
        name.eq_ignore_ascii_case(agent)
            || (matches!(name, "you" | "me") && login.eq_ignore_ascii_case(agent))
    };
    if tracked.issue.as_ref().and_then(place).as_ref() == Some(at) && is(&run.boss) {
        return true;
    }
    run.steps
        .iter()
        .filter(|s| tracked.steps.get(&s.step.id).and_then(place).as_ref() == Some(at))
        .any(|s| {
            let planned = match &s.step.target {
                Target::Peer(name) => name.clone(),
                Target::Squad(name) => format!("#{name}"),
                Target::Workiq => s.step.workiq_name(),
            };
            let peer = match &s.state {
                StepState::Running { peer, .. } | StepState::Done { peer, .. } => Some(peer),
                StepState::Failed { peer, .. } | StepState::Cancelled { peer, .. } => peer.as_ref(),
                _ => None,
            };
            is(&planned) || peer.is_some_and(|peer| is(peer))
        })
}

/// An open issue In Progress on a board: its board item, its id, repository, number and URL,
/// and the agent its Agent field names, if any.
#[derive(Debug, Clone)]
struct InProgress {
    item: String,
    id: String,
    repo: String,
    number: u64,
    url: String,
    agent: Option<String>,
}

impl Tracker {
    /// The open issues In Progress on its board, if it has one.
    async fn in_progress(&self) -> Result<Vec<InProgress>> {
        let Some(board) = &self.board else {
            return Ok(Vec::new());
        };
        let Some(status) = &board.status else {
            return Ok(Vec::new());
        };
        let query = format!(
            "query CleanupItems($id: ID!, $after: String) {{ node(id: $id) {{ ... on ProjectV2 {{ items(first: {BOARD_PAGE}, after: $after) {{ pageInfo {{ hasNextPage endCursor }} nodes {{ id isArchived \
             status: fieldValueByName(name: {}) {{ ... on ProjectV2ItemFieldSingleSelectValue {{ name }} }} \
             agent: fieldValueByName(name: {}) {{ ... on ProjectV2ItemFieldTextValue {{ text }} }} \
             content {{ __typename ... on Issue {{ id number url state repository {{ nameWithOwner }} }} }} }} }} }} }} }}",
            Value::String(status.name.clone()),
            Value::String(AGENT_FIELD.into())
        );
        let mut found = Vec::new();
        let mut after = Value::Null;
        for _ in 0..BOARD_PAGES {
            let data = self
                .api
                .graphql(&query, json!({ "id": board.id, "after": after }))
                .await?
                .ok()
                .context("reading the board's items")?;
            let page = data.pointer("/node/items").cloned().unwrap_or_default();
            for node in page
                .get("nodes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let text = |pointer: &str| node.pointer(pointer).and_then(Value::as_str);
                if node.get("isArchived").and_then(Value::as_bool) == Some(true)
                    || text("/content/__typename") != Some("Issue")
                    || text("/content/state") != Some("OPEN")
                    || !text("/status/name").is_some_and(|s| self.status_is(s, Status::InProgress))
                {
                    continue;
                }
                let (Some(item), Some(id), Some(repo), Some(number), Some(url)) = (
                    text("/id"),
                    text("/content/id"),
                    text("/content/repository/nameWithOwner"),
                    node.pointer("/content/number").and_then(Value::as_u64),
                    text("/content/url"),
                ) else {
                    continue;
                };
                found.push(InProgress {
                    item: item.to_owned(),
                    id: id.to_owned(),
                    repo: repo.to_owned(),
                    number,
                    url: url.to_owned(),
                    agent: text("/agent/text")
                        .map(str::trim)
                        .filter(|a| !a.is_empty())
                        .map(str::to_owned),
                });
            }
            if page
                .pointer("/pageInfo/hasNextPage")
                .and_then(Value::as_bool)
                != Some(true)
            {
                break;
            }
            after = page
                .pointer("/pageInfo/endCursor")
                .cloned()
                .unwrap_or_default();
        }
        Ok(found)
    }
}

/// Runs the cleanup on `profile`'s trackers once (see the module's docs): what it did, or none
/// when it ran already.
pub async fn clean_up(profile: &Profile) -> Option<Cleaned> {
    let state = profile.tracker_cleanups_path();
    match Done::load(&state) {
        Ok(done) if done.done.contains(CLEANUP) => return None,
        Ok(_) => {}
        Err(err) => {
            return Some(Cleaned {
                problems: vec![format!("{err:#}")],
                ..Cleaned::default()
            });
        }
    }
    let _cleaning = CLEANING.lock().await;
    let dir = profile.runs_dir();
    let saved = tokio::task::spawn_blocking(move || saved_runs(&dir))
        .await
        .unwrap_or_default();
    let mut cleaned = Cleaned::default();
    let mut trackers: Vec<Tracker> = Vec::new();
    for slot in [Slot::Main, Slot::Tasks] {
        match open(profile, slot).await {
            Ok(Some(tracker)) => trackers.push(tracker),
            Ok(None) => {}
            Err(err) => cleaned
                .problems
                .push(format!("opening the {}: {err:#}", slot.label())),
        }
    }
    let repos: BTreeSet<String> = saved
        .iter()
        .filter_map(|run| run.tracked.as_ref()?.repo.clone())
        .filter(|repo| crate::github::valid_repo_slug(repo))
        .collect();
    for repo in repos {
        if trackers
            .iter()
            .any(|t| t.config.repo.eq_ignore_ascii_case(&repo))
        {
            continue;
        }
        match open_repo(profile, &repo, Slot::Main).await {
            Ok(tracker) => trackers.push(tracker),
            Err(err) => cleaned
                .problems
                .push(format!("opening the tracker in {repo}: {err:#}")),
        }
    }
    clean_up_with(
        &state,
        &profile.runs_in_progress_dir(),
        saved,
        &trackers,
        Some(profile),
        cleaned,
    )
    .await
}

/// [`clean_up`] with the boss's state at `state`, its saved runs `saved`, the runs going on
/// kept in `going` and its `trackers`, after `cleaned`, what went wrong opening the trackers.
/// The run issues of superseded runs are settled in `profile` (see [`settle_superseded`]) when
/// one is given. None when it ran already. It holds the lock beside `state` throughout, kept
/// fresh as it goes: another process's cleanup waits for it, then finds it done.
async fn clean_up_with(
    state: &Path,
    going: &Path,
    saved: Vec<RunRecord>,
    trackers: &[Tracker],
    profile: Option<&Profile>,
    mut cleaned: Cleaned,
) -> Option<Cleaned> {
    let cleaning = state.with_extension("cleaning");
    let lock = match tokio::task::spawn_blocking(move || FileLock::acquire(&cleaning)).await {
        Ok(Ok(lock)) => lock,
        Ok(Err(err)) => {
            cleaned.problems.push(format!("{err:#}"));
            return Some(cleaned);
        }
        Err(err) => {
            cleaned.problems.push(format!("locking the cleanup: {err}"));
            return Some(cleaned);
        }
    };
    match Done::load(state) {
        Ok(done) if done.done.contains(CLEANUP) => return None,
        Ok(_) => {}
        Err(err) => {
            cleaned.problems.push(format!("{err:#}"));
            return Some(cleaned);
        }
    }
    let mut busy = match Busy::read(going) {
        Ok(busy) => busy,
        Err(err) => {
            cleaned
                .problems
                .push(format!("reading the plans still running: {err:#}"));
            return Some(cleaned);
        }
    };
    // The runs a running plan resumes, one after another, and their issues are its too.
    loop {
        let more: Vec<String> = saved
            .iter()
            .filter(|run| busy.runs.contains(&run.id))
            .filter_map(|run| run.resumes.clone())
            .filter(|id| !busy.runs.contains(id))
            .collect();
        if more.is_empty() {
            break;
        }
        busy.runs.extend(more);
    }
    for tracked in saved
        .iter()
        .filter(|run| busy.runs.contains(&run.id))
        .filter_map(|run| run.tracked.as_ref())
    {
        let issues = tracked.issue.iter().chain(tracked.steps.values());
        busy.issues.extend(issues.filter_map(place));
    }
    let tracker_for = |repo: &str| {
        trackers
            .iter()
            .find(|t| t.config.repo.eq_ignore_ascii_case(repo))
    };

    // The step issues of ended runs whose work a later plan finished.
    let left: BTreeSet<_> = saved
        .iter()
        .filter(|run| !succeeded(run))
        .filter_map(|run| run.tracked.as_ref())
        .flat_map(|t| t.issue.iter().chain(t.steps.values()))
        .filter_map(place)
        .collect();
    // What each plan that did its work finished (#2975): a record from before then doesn't
    // say, so the issues of its work closed as completed are read now. One that can't be read
    // finishes nothing, and the next sync tries again.
    let mut saved = saved;
    for run in &mut saved {
        let Some(tracked) = run.tracked.as_ref() else {
            continue;
        };
        if tracked.completed.is_some() || DoneBy::of(run).is_none() {
            continue;
        }
        let work = work_of(run, tracked).all;
        if !work.iter().filter_map(place).any(|at| left.contains(&at)) {
            continue;
        }
        let Some(tracker) = tracked.repo.as_deref().and_then(tracker_for) else {
            continue;
        };
        // Kept here alone: its saved record stays as it is, for the next sync.
        let done = match finished_issues(tracker, &work).await {
            Ok(done) => done,
            Err(err) => {
                cleaned.problems.push(format!(
                    "reading the issues {} worked on: {err:#}",
                    run_name(run.plan, &run.id)
                ));
                Vec::new()
            }
        };
        if let Some(tracked) = run.tracked.as_mut() {
            tracked.completed = Some(done);
        }
    }
    let finished: HashMap<&str, u64> = saved
        .iter()
        .map(|run| (run.id.as_str(), run.finished_unix))
        .collect();
    let mut doers: Vec<(&RunRecord, DoneBy)> = saved
        .iter()
        .filter_map(|run| DoneBy::of(run).map(|by| (run, by)))
        .collect();
    // The earliest plan that did the work after a run is the one that superseded it; a run
    // superseded in part may be superseded whole by a later one.
    doers.sort_by(|(a, _), (b, _)| (a.finished_unix, &a.id).cmp(&(b.finished_unix, &b.id)));
    let mut handled = BTreeSet::new();
    let facts: Vec<RunFacts> = saved.iter().map(RunFacts::of).collect();
    let facts = Saved::new(&facts);
    for (run, by) in &doers {
        if !by
            .done
            .iter()
            .filter_map(place)
            .any(|at| left.contains(&at))
        {
            continue;
        }
        for earlier in superseded_among(&facts, by) {
            lock.refresh();
            let later = finished
                .get(earlier.run.as_str())
                .is_none_or(|ended| *ended > run.finished_unix);
            let busy_run = busy.runs.contains(&earlier.run)
                || earlier
                    .issue
                    .iter()
                    .chain(earlier.steps.values())
                    .any(|issue| busy.has(issue));
            if later || busy_run || handled.contains(&earlier.run) {
                continue;
            }
            if earlier.whole() {
                handled.insert(earlier.run.clone());
            }
            let Some(tracker) = earlier.repo.as_deref().and_then(tracker_for) else {
                continue;
            };
            match close_superseded(tracker, &earlier, by).await {
                Ok(closed) => {
                    cleaned.closed.extend(closed.issues);
                    cleaned.problems.extend(closed.problems);
                    if let (Some(number), Some(profile)) = (closed.run_issue, profile)
                        && let Err(err) =
                            settle_superseded(profile, tracker, number, closed.run_issue_reopen)
                                .await
                    {
                        cleaned.problems.push(format!(
                            "closing run issue {}#{number}: {err:#}",
                            tracker.config.repo
                        ));
                    }
                }
                Err(err) => cleaned.problems.push(format!(
                    "closing the step issues of {} left open: {err:#}",
                    run_name(earlier.plan, &earlier.run)
                )),
            }
        }
    }

    // The issues In Progress that no plan works on.
    let mut last: HashMap<(String, String, u64), &RunRecord> = HashMap::new();
    for run in &saved {
        let Some(tracked) = run.tracked.as_ref() else {
            continue;
        };
        for at in tracked
            .issue
            .iter()
            .chain(tracked.steps.values())
            .filter_map(place)
        {
            let newer = last.get(&at).is_none_or(|known| {
                (known.finished_unix, &known.id) < (run.finished_unix, &run.id)
            });
            if newer {
                last.insert(at, run);
            }
        }
    }
    let mut boards = BTreeSet::new();
    for tracker in trackers {
        let Some(board) = &tracker.board else {
            continue;
        };
        if !boards.insert(board.id.clone()) {
            continue;
        }
        let items = match tracker.in_progress().await {
            Ok(items) => items,
            Err(err) => {
                cleaned.problems.push(format!(
                    "reading the board of {}: {err:#}",
                    tracker.config.repo
                ));
                continue;
            }
        };
        for item in items {
            lock.refresh();
            let at = IssueRef {
                number: item.number,
                url: item.url.clone(),
            };
            if busy.has(&at) || in_use(tracker, &item.repo, item.number) {
                continue;
            }
            let run = place(&at).and_then(|p| last.get(&p).copied());
            let tracked = run.and_then(|r| r.tracked.as_ref());
            // An agent named on it other than the one the last of this agent's runs on it left
            // there, or on one none of them worked on, may be another agent's plan working on
            // it now (a board can be shared): that agent settles it.
            if let Some(agent) = item.agent.as_deref() {
                let ours = match (run, tracked, place(&at)) {
                    (Some(run), Some(tracked), Some(at)) => {
                        left_by(run, tracked, &at, agent, &tracker.login)
                    }
                    _ => false,
                };
                if !ours {
                    continue;
                }
            }
            // Only the run's own issue had its status kept before the run.
            let earlier = tracked
                .filter(|t| t.issue.as_ref().and_then(place) == place(&at))
                .and_then(|t| t.status_before.clone())
                .filter(|name| !name.is_empty());
            let to = tracker.earlier_status(earlier.as_deref(), true);
            let body = run.zip(tracked).map(|(run, tracked)| {
                left_comment(
                    run,
                    &|step| tracked.steps.get(step).map(|i| i.number),
                    &pulls_merged(run),
                    to.as_deref(),
                )
            });
            let moved = tracker
                .return_to_earlier_status(
                    &item.repo,
                    item.number,
                    &item.item,
                    earlier.as_deref(),
                    true,
                    body.as_deref().map(|body| (item.id.as_str(), body)),
                )
                .await;
            match moved {
                Ok(false) => {}
                Ok(true) => cleaned.moved.push(at),
                Err(err) => cleaned.problems.push(format!("{err:#}")),
            }
        }
    }
    if cleaned.problems.is_empty()
        && let Err(err) = Done::record(state, CLEANUP)
    {
        cleaned
            .problems
            .push(format!("recording the cleanup: {err:#}"));
    }
    Some(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{Fake, FakeIssue, config, done, said_by_tracking};

    const PULL: &str = "https://github.com/acme/app/pull/9";

    fn at(number: u64) -> IssueRef {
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
            judged: None,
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
            repo: None,
            handed_on_by: Vec::new(),
        }
    }

    /// Issue `number`, open, on the board as `PVTI<number>` with status `status`, `worker` in
    /// its Agent field.
    fn on_board(number: u64, status: &str, body: String) -> FakeIssue {
        FakeIssue {
            number,
            title: format!("Issue {number}"),
            open: true,
            body,
            item: Some(format!("PVTI{number}")),
            status: Some(status.into()),
            agent: Some("worker".into()),
            ..FakeIssue::default()
        }
    }

    fn run_body(run: &str) -> String {
        format!("{RUN_MARKER}{run} -->\nThe run's issue.")
    }

    fn step_body(run: &str, step: &str) -> String {
        format!("{}\nStep of run `{run}`", step_marker(step))
    }

    fn tracked(issue: u64, steps: &[(&str, u64)], before: Option<&str>) -> TrackedRun {
        TrackedRun {
            repo: Some("acme/app".into()),
            issue: Some(at(issue)),
            steps: steps
                .iter()
                .map(|(step, number)| ((*step).to_owned(), at(*number)))
                .collect(),
            status_before: before.map(str::to_owned),
            ..TrackedRun::default()
        }
    }

    /// A boss's state, saved runs and runs kept for a restart.
    struct Boss {
        dir: tempfile::TempDir,
    }

    impl Boss {
        fn new() -> Self {
            Self {
                dir: tempfile::tempdir().unwrap(),
            }
        }

        fn runs(&self) -> PathBuf {
            self.dir.path().join("runs")
        }

        fn going(&self) -> PathBuf {
            self.dir.path().join("runs-in-progress")
        }

        /// Saves ended run `id` of `text`, its steps in `states`, tracked on `tracked`.
        fn save(
            &self,
            id: &str,
            text: &str,
            states: &[(&str, StepState)],
            tracked: TrackedRun,
            finished: u64,
        ) {
            let plan = Plan::parse(text).unwrap();
            let states: BTreeMap<String, StepState> = states
                .iter()
                .map(|(step, state)| ((*step).to_owned(), state.clone()))
                .collect();
            let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
            record.id = id.into();
            record.tracked = Some(tracked);
            record.finished_unix = finished;
            record.save(&self.runs()).unwrap();
        }

        async fn clean(&self, fake: &Arc<Fake>) -> Option<Cleaned> {
            let tracker = Tracker::connect(fake.clone(), config()).await.unwrap();
            clean_up_with(
                &self.dir.path().join("tracker-cleanups.json"),
                &self.going(),
                saved_runs(&self.runs()),
                &[tracker],
                None,
                Cleaned::default(),
            )
            .await
        }
    }

    fn comments_on(fake: &Fake, number: u64) -> Vec<String> {
        fake.calls("addComment")
            .iter()
            .filter(|c| c["subjectId"] == format!("I{number}").as_str())
            .map(|c| c["body"].as_str().unwrap_or_default().to_owned())
            .collect()
    }

    /// #2813: the first sync after the upgrade closes as not planned the step issue that a
    /// failed run left open on an issue a later plan finished, saying which: r2, saved before
    /// #2975 without what it finished, finished its work issue, closed as completed now. It
    /// takes the open issues left In Progress with no plan on them back, clearing their Agent:
    /// the failed run's issue to the status it had before the run (Backlog), saying what is
    /// left; one no saved run worked on and no agent is named on to Ready, saying nothing. One
    /// no saved run worked on that names another agent may be that agent's running plan, on a
    /// shared board: it stays. A closed issue stays as it is.
    #[tokio::test]
    async fn the_first_sync_closes_superseded_step_issues_and_moves_stale_in_progress_issues_back()
    {
        let fake = Fake::ready(&[
            FakeIssue {
                open: false,
                ..on_board(28201, "Ready", "Fix it.".into())
            },
            FakeIssue {
                agent: Some("boss".into()),
                ..on_board(28202, "In Progress", run_body("r1"))
            },
            FakeIssue {
                parent: Some(28202),
                ..on_board(28203, "In Progress", step_body("r1", "check"))
            },
            FakeIssue {
                open: false,
                ..on_board(28204, "Done", run_body("r2"))
            },
            FakeIssue {
                agent: None,
                ..on_board(28205, "In Progress", "Someone's work.".into())
            },
            FakeIssue {
                open: false,
                ..on_board(28206, "In Progress", "Closed work.".into())
            },
            FakeIssue {
                agent: Some("office".into()),
                ..on_board(28207, "In Progress", "Another agent's work.".into())
            },
        ]);
        let boss = Boss::new();
        boss.save(
            "r1",
            "check @worker:app Find the merge that broke main\n\
             fix after check @worker:app issue=#28201 Fix it",
            &[("check", failed())],
            tracked(28202, &[("check", 28203), ("fix", 28201)], Some("Backlog")),
            100,
        );
        boss.save(
            "r2",
            "fix @worker:app issue=#28201 Fix it\nship after fix pr @worker:app",
            &[("fix", done("worker", None)), ("ship", merged())],
            tracked(28204, &[("fix", 28201)], None),
            200,
        );

        let cleaned = boss.clean(&fake).await.unwrap();
        assert_eq!(
            cleaned,
            Cleaned {
                closed: vec![at(28203)],
                moved: vec![at(28202), at(28205)],
                problems: Vec::new(),
            }
        );

        let closed = fake.calls("closeIssue");
        assert_eq!(closed.len(), 1, "{closed:?}");
        assert_eq!(closed[0]["issueId"], "I28203");
        assert_eq!(closed[0]["stateReason"], "NOT_PLANNED");
        let said = format!(
            "⏭️ Run `r2` passed and pull request [#9]({PULL}) merged, doing the work run `r1` was \
             for. That run ended without finishing it, so its step `check` won't be done: this \
             issue is closed as not planned."
        );
        assert_eq!(comments_on(&fake, 28203), [said_by_tracking(&said)]);
        assert!(!fake.open(28203));
        assert!(!fake.open(28201));
        assert_eq!(fake.status(28201).as_deref(), Some("Ready"));

        assert_eq!(fake.status(28202).as_deref(), Some("Backlog"));
        assert_eq!(fake.agent(28202), None);
        let left = comments_on(&fake, 28202);
        assert_eq!(left.len(), 1, "{left:?}");
        for said in [
            "No plan works on this issue now: it is back to **Backlog**.",
            "**What merged:** no pull request.",
            "- step `check` (#28203): failed",
        ] {
            assert!(left[0].contains(said), "{said}\n\n{}", left[0]);
        }

        assert_eq!(fake.status(28205).as_deref(), Some("Ready"));
        assert_eq!(fake.agent(28205), None);
        assert!(comments_on(&fake, 28205).is_empty());

        assert!(!fake.open(28206));
        assert_eq!(fake.status(28206).as_deref(), Some("In Progress"));
        assert_eq!(fake.agent(28206).as_deref(), Some("worker"));

        assert_eq!(fake.status(28207).as_deref(), Some("In Progress"));
        assert_eq!(fake.agent(28207).as_deref(), Some("office"));
        assert!(comments_on(&fake, 28207).is_empty());
    }

    /// #2813: the cleanup runs once. While the plans still running can't be read, it changes
    /// nothing and isn't recorded, so the next sync tries it again; once it ran with no
    /// problem, later syncs leave the board as it is, even an issue set In Progress since.
    #[tokio::test]
    async fn the_cleanup_runs_once_and_again_only_after_a_problem() {
        let fake = Fake::ready(&[FakeIssue {
            agent: None,
            ..on_board(28211, "In Progress", "Stale work.".into())
        }]);
        let boss = Boss::new();
        std::fs::create_dir_all(boss.going()).unwrap();
        let broken = boss.going().join("7.json");
        std::fs::write(&broken, "{").unwrap();

        let cleaned = boss.clean(&fake).await.unwrap();
        assert!(cleaned.moved.is_empty() && cleaned.closed.is_empty());
        assert_eq!(cleaned.problems.len(), 1, "{:?}", cleaned.problems);
        assert!(
            cleaned.problems[0].starts_with("reading the plans still running"),
            "{:?}",
            cleaned.problems
        );
        assert_eq!(fake.status(28211).as_deref(), Some("In Progress"));

        std::fs::remove_file(&broken).unwrap();
        let cleaned = boss.clean(&fake).await.unwrap();
        assert_eq!(cleaned.moved, [at(28211)]);
        assert!(cleaned.problems.is_empty(), "{:?}", cleaned.problems);
        assert_eq!(fake.status(28211).as_deref(), Some("Ready"));

        fake.issues.lock().unwrap().get_mut(&28211).unwrap().status = Some("In Progress".into());
        // Connecting the tracker adds the board's Agent field; the cleanup changes nothing.
        let changes = || {
            let calls = fake.calls.lock().unwrap();
            calls
                .iter()
                .filter(|(field, _)| field != "createProjectV2Field")
                .count()
        };
        let before = changes();
        assert_eq!(boss.clean(&fake).await, None);
        assert_eq!(fake.status(28211).as_deref(), Some("In Progress"));
        assert_eq!(changes(), before);
    }

    /// #2813: the cleanup leaves alone what a plan still running works on: the issue of a run
    /// kept for a restart, and those of the run it resumes, whose step issue stays open even
    /// though a later plan did its work. An issue no plan works on still moves.
    #[tokio::test]
    async fn the_cleanup_leaves_the_issues_of_a_running_plan_alone() {
        let fake = Fake::ready(&[
            on_board(28220, "In Progress", run_body("r5")),
            on_board(28221, "In Progress", run_body("r4")),
            FakeIssue {
                parent: Some(28221),
                ..on_board(28222, "In Progress", step_body("r4", "check"))
            },
            // r6 finished it.
            FakeIssue {
                open: false,
                ..on_board(28223, "Done", "Fix it.".into())
            },
            FakeIssue {
                open: false,
                ..on_board(28224, "Done", run_body("r6"))
            },
            FakeIssue {
                agent: None,
                ..on_board(28225, "In Progress", "Stale work.".into())
            },
        ]);
        let boss = Boss::new();
        boss.save(
            "r4",
            "check @worker:app Find the merge that broke main\n\
             fix after check @worker:app issue=#28223 Fix it",
            &[("check", failed())],
            tracked(28221, &[("check", 28222), ("fix", 28223)], Some("Ready")),
            100,
        );
        boss.save(
            "r6",
            "fix @worker:app issue=#28223 Fix it\nship after fix pr @worker:app",
            &[("fix", done("worker", None)), ("ship", merged())],
            tracked(28224, &[("fix", 28223)], None),
            200,
        );
        // r5 resumes r4, and runs on.
        std::fs::create_dir_all(boss.going()).unwrap();
        let going = json!({
            "run_id": "r5",
            "resumes": { "run": "r4" },
            "tracked": tracked(28220, &[], None),
        });
        std::fs::write(boss.going().join("7.json"), going.to_string()).unwrap();

        let cleaned = boss.clean(&fake).await.unwrap();
        assert_eq!(
            cleaned,
            Cleaned {
                closed: Vec::new(),
                moved: vec![at(28225)],
                problems: Vec::new(),
            }
        );
        assert!(fake.calls("closeIssue").is_empty());
        assert!(fake.open(28222));
        for number in [28220, 28221, 28222] {
            assert_eq!(
                fake.status(number).as_deref(),
                Some("In Progress"),
                "#{number}"
            );
            assert_eq!(fake.agent(number).as_deref(), Some("worker"), "#{number}");
            assert!(comments_on(&fake, number).is_empty(), "#{number}");
        }
        assert_eq!(fake.status(28225).as_deref(), Some("Ready"));
    }

    /// #2813: an issue this agent's last run on it left In Progress whose Agent field now names
    /// another agent, on its run's issue or a step's, may be that agent's plan running now on
    /// a shared board: the cleanup leaves it. Those still naming whom the run left there move.
    #[tokio::test]
    async fn the_cleanup_leaves_an_issue_another_agent_took_up_since_alone() {
        let named = |number: u64, body: String, agent: &str| FakeIssue {
            agent: Some(agent.into()),
            ..on_board(number, "In Progress", body)
        };
        let fake = Fake::ready(&[
            named(28230, run_body("r7"), "office"),
            named(28231, step_body("r7", "check"), "worker"),
            named(28232, run_body("r8"), "boss"),
            named(28233, step_body("r8", "check"), "office"),
        ]);
        let boss = Boss::new();
        let text = "check @worker:app Find the merge that broke main";
        boss.save(
            "r7",
            text,
            &[("check", failed())],
            tracked(28230, &[("check", 28231)], None),
            100,
        );
        boss.save(
            "r8",
            text,
            &[("check", failed())],
            tracked(28232, &[("check", 28233)], None),
            110,
        );

        let cleaned = boss.clean(&fake).await.unwrap();
        assert!(cleaned.problems.is_empty(), "{:?}", cleaned.problems);
        assert_eq!(cleaned.moved, [at(28231), at(28232)]);
        for (number, agent) in [(28230, "office"), (28233, "office")] {
            assert_eq!(fake.status(number).as_deref(), Some("In Progress"));
            assert_eq!(fake.agent(number).as_deref(), Some(agent));
            assert!(comments_on(&fake, number).is_empty(), "#{number}");
        }
        for number in [28231, 28232] {
            assert_eq!(fake.status(number).as_deref(), Some("Ready"), "#{number}");
            assert_eq!(fake.agent(number), None, "#{number}");
        }
    }

    /// #2813: the cleanup says what is left on an issue before it takes it back from In
    /// Progress: one whose comment GitHub refuses stays In Progress with its Agent field, so
    /// the next sync, which the problem makes run the cleanup again, finds it again.
    #[tokio::test]
    async fn an_issue_whose_comment_github_refuses_stays_in_progress() {
        let issue = FakeIssue {
            agent: Some("boss".into()),
            ..on_board(28240, "In Progress", run_body("r9"))
        };
        let fake = Arc::new(Fake {
            issues: std::sync::Mutex::new([(28240, issue)].into()),
            ready_board: true,
            review_column: true,
            refuse_comments: vec![28240],
            ..Fake::default()
        });
        let boss = Boss::new();
        boss.save(
            "r9",
            "check @worker:app Find the merge that broke main",
            &[("check", failed())],
            tracked(28240, &[], Some("Backlog")),
            100,
        );

        let cleaned = boss.clean(&fake).await.unwrap();
        assert!(cleaned.moved.is_empty(), "{:?}", cleaned.moved);
        assert_eq!(cleaned.problems.len(), 1, "{:?}", cleaned.problems);
        assert!(
            cleaned.problems[0].starts_with("saying what is left on acme/app#28240"),
            "{:?}",
            cleaned.problems
        );
        assert_eq!(fake.status(28240).as_deref(), Some("In Progress"));
        assert_eq!(fake.agent(28240).as_deref(), Some("boss"));
    }

    /// #2813: a cleanup another process runs holds the lock beside the state: this one waits
    /// for it, then finds the cleanup done and does nothing.
    #[tokio::test]
    async fn a_cleanup_waits_for_another_process_running_it_then_finds_it_done() {
        let fake = Fake::ready(&[FakeIssue {
            agent: None,
            ..on_board(28250, "In Progress", "Stale work.".into())
        }]);
        let boss = Boss::new();
        let state = boss.dir.path().join("tracker-cleanups.json");
        let other = FileLock::acquire(&state.with_extension("cleaning")).unwrap();
        let finishing = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            Done::record(&state, CLEANUP).unwrap();
            drop(other);
        });

        assert_eq!(boss.clean(&fake).await, None);
        finishing.join().unwrap();
        assert_eq!(fake.status(28250).as_deref(), Some("In Progress"));
    }
}
