//! Tracking a plan's run as it goes: starting, resuming or taking up its tracking, and
//! keeping what may hold Microsoft 365 content off GitHub.

use super::*;
use crate::agent::RunSection;

/// What a run's tracking is told: a step's state, what its owner paused, and the run's end.
pub(super) enum Msg {
    /// A step's state, with the section the run was in when it told it (#1800): held until
    /// it is on GitHub, or on Azure Boards for a run tracked there.
    Step(String, Box<StepState>, Option<RunSection>),
    Paused(Box<crate::plan::Paused>),
    Finish(Box<RunRecord>, Option<RunSection>),
}

/// The agent whose plan run is tracked, once its run says so (see [`Tracking::hold_with`]):
/// what the tracking posts to GitHub or Azure Boards holds it busy (#1800).
type Holder = Arc<std::sync::OnceLock<crate::agent::Agent>>;

/// A section of the run that `holder` names, if it names one (see [`Holder`]).
async fn hold(holder: &Holder) -> Option<RunSection> {
    match holder.get() {
        Some(agent) => Some(agent.run_section().await),
        None => None,
    }
}

/// Tells a tracked run's plan record what its owner paused (see [`Tracking::pauses`]); it
/// doesn't keep the tracking going.
#[derive(Clone)]
pub struct PauseNotice(tokio::sync::mpsc::WeakUnboundedSender<Msg>);

impl PauseNotice {
    pub fn paused(&self, paused: &crate::plan::Paused) {
        if let Some(tx) = self.0.upgrade() {
            let _ = tx.send(Msg::Paused(Box::new(paused.clone())));
        }
    }
}

/// A run being tracked: set up by [`start`], told about each step's state with
/// [`Tracking::update`] (which never waits) and ended with [`Tracking::finish`].
pub struct Tracking {
    tx: tokio::sync::mpsc::UnboundedSender<Msg>,
    task: tokio::task::JoinHandle<TrackedRun>,
    /// The issue references each step's task carries (see [`crate::plan::RunContext`]), as
    /// they are now: the step issues made after the run started are in them from then on.
    pub refs: IssueRefs,
    /// The text of the plan's issues each step gets, by step: the issue it works on
    /// (`issue=#N`), then each other issue of the plan its own words name, each with its
    /// title, body and people's comments, redacted and cut (see [`texts::PlanIssues::texts`]
    /// and [`crate::plan::RunContext::issue_texts`]). A comment added to one of them while the
    /// run runs is in them from then on (#2522).
    pub texts: IssueTexts,
    /// The issues, as set up when the run started.
    pub tracked: TrackedRun,
    /// The issues as they are now, and what keeps them for a restart.
    kept: Kept,
    /// The agent that runs it, for what posting to GitHub or Azure Boards holds busy.
    holder: Holder,
}

impl Tracking {
    /// The tracking of a run tracked outside GitHub (see [`super::boards`]), whose `task`
    /// follows what `tx` tells it and ends with where the run is tracked: it was `tracked` when
    /// it started, and `kept` keeps it as it is now. Its steps' tasks carry no issue, but its
    /// pull request steps' pull requests link its work items (see [`IssueRefs::in_boards`]).
    /// Once [`Tracking::hold_with`] names the run's agent, a step's update and the run's end
    /// come with a section of the run, for `task` to hold until they are tracked (#1800).
    pub(super) fn following(
        tx: tokio::sync::mpsc::UnboundedSender<Msg>,
        task: tokio::task::JoinHandle<TrackedRun>,
        tracked: TrackedRun,
        kept: Kept,
    ) -> Self {
        Self {
            tx,
            task,
            refs: IssueRefs::in_boards(&tracked),
            texts: IssueTexts::default(),
            tracked,
            kept,
            holder: Holder::default(),
        }
    }

    pub fn update(&self, step: &str, state: &StepState) {
        if !matches!(state, StepState::Waiting | StepState::WaitingForPeer { .. }) {
            let section = self.section();
            let _ = self
                .tx
                .send(Msg::Step(step.to_owned(), Box::new(state.clone()), section));
        }
    }

    /// Has what it posts to GitHub hold `agent` busy, as the run's own sections do (see
    /// [`crate::agent::Agent::run_section`], #1800): a step's update from when the run tells
    /// it until it is on GitHub, as well as the plan record's edits and the issues it makes
    /// later; for a run tracked in Azure Boards, a step's update and the run's end until they
    /// are on its work items. A restart between them loses nothing and posts nothing twice.
    pub fn hold_with(&self, agent: &crate::agent::Agent) {
        let _ = self.holder.set(agent.clone());
    }

    /// The section of the run, which holds one as it tells the tracking what changed.
    fn section(&self) -> Option<RunSection> {
        self.holder
            .get()
            .and_then(crate::agent::Agent::try_run_section)
    }

    /// Where to tell the plan record what its owner paused, while it is tracked.
    pub fn pauses(&self) -> PauseNotice {
        PauseNotice(self.tx.downgrade())
    }

    /// Has `keep` keep the run's issues as they are now, then each time they change as the
    /// step issues GitHub's limit held back are made (never two at once): a run that goes on
    /// after a restart takes them up (see [`resume`]).
    pub fn set_keep(&self, keep: impl Fn(&TrackedRun) + Send + Sync + 'static) {
        self.kept.set_keep(Box::new(keep));
    }

    /// Lets the run's issues go without ending it on them, as when its agent stops.
    #[cfg(test)]
    pub(super) async fn stop(self) {
        drop(self.tx);
        self.task.await.unwrap();
    }

    /// Ends the run on its issues (waiting for the updates before it) and returns
    /// where it is tracked, with every problem.
    pub async fn finish(self, run: &RunRecord) -> TrackedRun {
        let section = self.section();
        let _ = self.tx.send(Msg::Finish(Box::new(run.clone()), section));
        drop(self.tx);
        let mut tracked = match tokio::time::timeout(FINISH_TIMEOUT, self.task).await {
            Ok(Ok(tracked)) => tracked,
            _ => {
                let mut fallback = self.kept.unconfirmed(run);
                fallback
                    .problems
                    .push("tracking didn't catch up in time: the issues may be behind".into());
                fallback
            }
        };
        tracked.date_pending(crate::runs::unix_now());
        tracked
    }
}

/// The issue references each step's task carries, by step (`owner/repo#N`): its own issue,
/// then those of the steps whose work it applies (see [`crate::plan::RunContext::issues`]).
/// A run's tracking shares them with the run, so the step issues it makes after the run
/// started (see [`Run::catch_up`]) are in the tasks sent from then on. A run tracked in Azure
/// Boards has none, but the work items its pull request steps' pull requests link (see
/// [`IssueRefs::work_item`]).
#[derive(Debug, Clone, Default)]
pub struct IssueRefs {
    refs: Arc<std::sync::Mutex<HashMap<String, Vec<String>>>>,
    /// The host the run is tracked on, whose issues they all name.
    host: Arc<std::sync::OnceLock<String>>,
    /// Where a run tracked in Azure Boards is tracked: its work item and its Tasks.
    boards: Option<Arc<TrackedRun>>,
}

impl IssueRefs {
    /// Those of a run tracked as `tracked` says, in Azure Boards (#1891): its steps' tasks
    /// carry no issue, and its pull request steps' pull requests link its work items.
    pub fn in_boards(tracked: &TrackedRun) -> Self {
        Self {
            refs: Arc::default(),
            host: Arc::default(),
            boards: tracked.in_boards().then(|| Arc::new(tracked.clone())),
        }
    }

    /// Step `step`'s, as they are now: none while it has no issue.
    pub fn get(&self, step: &str) -> Vec<String> {
        self.lock().get(step).cloned().unwrap_or_default()
    }

    /// Puts `refs` in their place: the tasks sent from then on carry them.
    pub fn set(&self, refs: HashMap<String, Vec<String>>) {
        *self.lock() = refs;
    }

    /// Says they name issues on `host`. A run's tracker never changes, so the first call holds.
    pub fn on_host(&self, host: &str) {
        let _ = self.host.set(host.to_ascii_lowercase());
    }

    /// Whether what is in a repository on `host` may name them as `owner/repo#N`: on another
    /// host than theirs, that is another issue, or none. True while their host is unknown.
    pub fn named_on(&self, host: &str) -> bool {
        self.host
            .get()
            .is_none_or(|own| own.eq_ignore_ascii_case(host))
    }

    /// The work item pull request step `step`'s pull request links, for a run tracked in
    /// Azure Boards (#1891): the step's Task, else the run's work item. None for a run tracked
    /// on GitHub.
    pub fn work_item(&self, step: &str) -> Option<NamedWorkItem> {
        let tracked = self.boards.as_deref()?;
        let item = tracked.steps.get(step).or(tracked.issue.as_ref())?;
        Some(NamedWorkItem {
            project: tracked.repo.clone()?,
            id: item.number,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Vec<String>>> {
        self.refs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl FromIterator<(String, Vec<String>)> for IssueRefs {
    fn from_iter<I: IntoIterator<Item = (String, Vec<String>)>>(refs: I) -> Self {
        Self {
            refs: Arc::new(std::sync::Mutex::new(refs.into_iter().collect())),
            host: Arc::default(),
            boards: None,
        }
    }
}

/// What keeps a tracked run's issues for a restart (see [`Tracking::set_keep`]).
type KeepTracked = Box<dyn Fn(&TrackedRun) + Send + Sync>;

#[derive(Default)]
struct KeptNow {
    tracked: TrackedRun,
    /// GitHub node IDs for settlement if the worker doesn't finish in time.
    steps: BTreeMap<String, String>,
    parent: Option<String>,
    keep: Option<KeepTracked>,
}

impl KeptNow {
    fn changed(&mut self, tracked: TrackedRun) {
        if self.tracked != tracked {
            self.tracked = tracked;
            if let Some(keep) = &self.keep {
                keep(&self.tracked);
            }
        }
    }
}

/// A tracked run's issues as they are now (see [`Run::tracked`]), and what keeps them for a
/// restart: the run's tracking changes them, its [`Tracking`] sets what keeps them.
#[derive(Clone, Default)]
pub(super) struct Kept(Arc<std::sync::Mutex<KeptNow>>);

impl Kept {
    pub(super) fn github(&self, run: &Run) {
        let mut kept = self.lock();
        kept.steps = run
            .steps
            .iter()
            .map(|(step, issue)| (step.clone(), issue.id.clone()))
            .collect();
        kept.parent = run.own_issue.then(|| run.issue.id.clone());
        kept.changed(run.tracked());
    }

    /// The tracking task may still be catching up. Settlement re-reads each issue
    /// and waits for live runs before it attempts any writes.
    fn unconfirmed(&self, run: &RunRecord) -> TrackedRun {
        let kept = self.lock();
        let mut tracked = kept.tracked.clone();
        if superseding::succeeded(run) && run::merged_pulls(run).is_some() {
            for step in &run.steps {
                let id = &step.step.id;
                if matches!(step.state, StepState::Done { .. })
                    && let Some(node) = kept.steps.get(id)
                    && let Some(issue) = tracked.steps.get(id)
                {
                    tracked.pending_closes.insert(node.clone(), issue.clone());
                }
            }
            if let (Some(node), Some(issue)) = (&kept.parent, &tracked.issue) {
                tracked.pending_closes.insert(node.clone(), issue.clone());
            }
            for issue in tracked.pending_closes.values() {
                tracked.close_problems.push(format!(
                    "Could not confirm closing {}: tracking didn't catch up in time",
                    issue.url
                ));
            }
        }
        tracked
    }

    /// The run's issues are `tracked` now: kept if they changed.
    pub(super) fn changed(&self, tracked: TrackedRun) {
        self.lock().changed(tracked);
    }

    /// Has `keep` keep them as they are now, then each change.
    fn set_keep(&self, keep: KeepTracked) {
        let mut kept = self.lock();
        keep(&kept.tracked);
        kept.keep = Some(keep);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, KeptNow> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Starts tracking `plan`'s run `run_id` (by agent `agent`) with `profile`'s tracker
/// and its account: sets up its issues before its steps start, and posts its plan
/// record (`info`). The tracker is the one the plan names, else its project's, else the one
/// the repository it works in (`info.repos`) maps to, else the linked tracker for a repository
/// on its host (see [`Slot::for_run`]). A run tracked in Azure Boards gets its work item and
/// Tasks there instead (see [`boards`]). None if the plan says `track: off` or nothing tracks it.
/// The privacy guard reads who can read the tracker and the repositories the run works in
/// (`info.repos`) first, and refuses a run it mustn't track there (see [`super::refused`]), or
/// leaves it untracked when the repositories of some of its folders are unknown and the tracker
/// isn't private.
pub async fn start(
    profile: &Profile,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    info: &PlanInfo,
) -> Result<Option<Tracking>> {
    start_seen(profile, plan, run_id, agent, info, &guard::Live(profile)).await
}

/// [`start`], with the privacy guard reading who can read through `seen`.
pub(super) async fn start_seen(
    profile: &Profile,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    info: &PlanInfo,
    seen: &dyn guard::Visibility,
) -> Result<Option<Tracking>> {
    check_plan(profile, plan, &info.repos)?;
    if let Some(place) = guard::run_place(profile, plan, &info.repos)? {
        guard::at_start(profile, plan, &place, &info.repos, seen).await?;
    }
    if let Some(link) = boards::for_run(profile, plan, &info.repos)? {
        return boards::start(profile, &link, plan, run_id, agent, info)
            .await
            .map(Some);
    }
    let Some((store, config)) = Slot::for_run(profile, plan, &info.repos)? else {
        return Ok(None);
    };
    start_planned(
        config.api(profile).await?,
        config,
        plan,
        run_id,
        agent,
        Some(store),
        &with_runs(profile, info),
    )
    .await
    .map(Some)
}

/// `info`, naming `profile`'s saved runs if it doesn't name any (see [`PlanInfo::runs`]).
fn with_runs(profile: &Profile, info: &PlanInfo) -> PlanInfo {
    PlanInfo {
        runs: info.runs.clone().or_else(|| Some(profile.runs_dir())),
        ..info.clone()
    }
}

/// [`start`] with `api` and `config` and where to save waiting issues, if any, for a run
/// without a plan ID.
#[cfg(test)]
pub(super) async fn start_with(
    api: Arc<dyn Api>,
    config: TrackerConfig,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    open_runs: Option<OpenRuns>,
) -> Result<Tracking> {
    start_planned(
        api,
        config,
        plan,
        run_id,
        agent,
        open_runs,
        &PlanInfo::default(),
    )
    .await
}

/// [`start`] with `api` and `config` and where to save waiting issues, if any.
pub(super) async fn start_planned(
    api: Arc<dyn Api>,
    config: TrackerConfig,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    open_runs: Option<OpenRuns>,
    info: &PlanInfo,
) -> Result<Tracking> {
    let tracker = Tracker::connect(api, config).await?;
    let board_problem = tracker.board_problem.clone();
    let mut run = Run::begin(tracker, plan, run_id, agent, open_runs, info).await?;
    if let Some(p) = board_problem {
        run.problems
            .insert(0, format!("the board isn't updated: {p}"));
    }
    Ok(follow(run, plan))
}

/// Takes the tracking of `plan`'s run `run_id` up again after its agent restarted (see
/// [`crate::plan::Resume`]), on the issues it had (`tracked`): nothing is made, linked or
/// put on the board again, and the issues of the steps that finished stay as they are. The
/// step issues it still had to make (see [`TrackedRun::late`]) are made once GitHub's limit
/// allows it. Its plan record is edited from where it was (or posted, if it had none).
/// A run tracked in Azure Boards follows its work item and Tasks again (see [`boards`]).
/// None if the run wasn't tracked. The privacy guard reads who can read again first, as at
/// [`start`].
pub async fn resume(
    profile: &Profile,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    tracked: &TrackedRun,
    info: &PlanInfo,
) -> Result<Option<Tracking>> {
    resume_seen(
        profile,
        plan,
        run_id,
        agent,
        tracked,
        info,
        &guard::Live(profile),
    )
    .await
}

/// [`resume`], with the privacy guard reading who can read through `seen`.
pub(super) async fn resume_seen(
    profile: &Profile,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    tracked: &TrackedRun,
    info: &PlanInfo,
    seen: &dyn guard::Visibility,
) -> Result<Option<Tracking>> {
    if tracked.in_boards() {
        let place = guard::boards_place(profile, plan, tracked, &info.repos)?;
        guard::at_start(profile, plan, &place, &info.repos, seen).await?;
        return boards::resume(profile, plan, run_id, agent, tracked, info, false)
            .await
            .map(Some);
    }
    let Some((store, config)) = resume_config(profile, plan, tracked)? else {
        return Ok(None);
    };
    let place = guard::Place::of_config(&config);
    guard::at_resume(profile, plan, &place, &info.repos, tracked, seen).await?;
    resume_with(
        config.api(profile).await?,
        config,
        plan,
        run_id,
        agent,
        Some(store),
        tracked,
        &with_runs(profile, info),
    )
    .await
    .map(Some)
}

fn resume_config(
    profile: &Profile,
    plan: &Plan,
    tracked: &TrackedRun,
) -> Result<Option<(OpenRuns, TrackerConfig)>> {
    let Some(issue) = &tracked.issue else {
        return Ok(None);
    };
    let from_url = issue.location();
    let repo = tracked
        .repo
        .as_deref()
        .or_else(|| from_url.map(|(_, repo)| repo))
        .context("the run's GitHub repository is unknown")?;
    let host = match from_url {
        Some((host, _)) => host.to_owned(),
        None => github_host(profile)?,
    };
    Slot::for_repo(profile, repo, &host, Slot::preferred(plan.kind)).map(Some)
}

/// [`resume`] with `api` and `config` and where to save waiting issues, if any.
#[allow(clippy::too_many_arguments)]
async fn resume_with(
    api: Arc<dyn Api>,
    config: TrackerConfig,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    open_runs: Option<OpenRuns>,
    tracked: &TrackedRun,
    info: &PlanInfo,
) -> Result<Tracking> {
    let mut run = taken_up(api, config, plan, run_id, agent, open_runs, tracked, info).await?;
    if run.record.comment.is_none() {
        run.post_record(Wait::Paced).await;
    } else {
        run.record.changed = true;
    }
    Ok(follow(run, plan))
}

/// Takes the issues of stopped run `info.resumes` (`tracked`) up for run `run_id`, which
/// resumes it (see [`crate::resume`]): the same run issue, reopened if it was closed and set
/// In progress, with a new plan record and a comment saying so, and its steps' sub-issues,
/// which the steps that run again update as a new run's steps do. Nothing is made or linked
/// again. A run tracked in Azure Boards takes up its work item and Tasks so (see [`boards`]).
/// None if that run wasn't tracked. The privacy guard reads who can read again first, as at
/// [`start`].
pub async fn take_up(
    profile: &Profile,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    tracked: &TrackedRun,
    info: &PlanInfo,
) -> Result<Option<Tracking>> {
    take_up_seen(
        profile,
        plan,
        run_id,
        agent,
        tracked,
        info,
        &guard::Live(profile),
    )
    .await
}

/// [`take_up`], with the privacy guard reading who can read through `seen`.
pub(super) async fn take_up_seen(
    profile: &Profile,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    tracked: &TrackedRun,
    info: &PlanInfo,
    seen: &dyn guard::Visibility,
) -> Result<Option<Tracking>> {
    if tracked.in_boards() {
        let place = guard::boards_place(profile, plan, tracked, &info.repos)?;
        guard::at_start(profile, plan, &place, &info.repos, seen).await?;
        return boards::resume(profile, plan, run_id, agent, tracked, info, true)
            .await
            .map(Some);
    }
    let Some((store, config)) = resume_config(profile, plan, tracked)? else {
        return Ok(None);
    };
    let place = guard::Place::of_config(&config);
    guard::at_resume(profile, plan, &place, &info.repos, tracked, seen).await?;
    let api = config.api(profile).await?;
    let info = &with_runs(profile, info);
    take_up_with(api, config, plan, run_id, agent, Some(store), tracked, info)
        .await
        .map(Some)
}

/// [`take_up`] with `api` and `config` and where to save waiting issues, if any.
#[allow(clippy::too_many_arguments)]
pub(super) async fn take_up_with(
    api: Arc<dyn Api>,
    config: TrackerConfig,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    open_runs: Option<OpenRuns>,
    tracked: &TrackedRun,
    info: &PlanInfo,
) -> Result<Tracking> {
    let mut run = taken_up(api, config, plan, run_id, agent, open_runs, tracked, info).await?;
    // The problems the stopped run had tracking it were its own, and so is its record.
    run.problems
        .drain(..tracked.problems.len().min(run.problems.len()));
    run.record.comment = None;
    run.post_record(Wait::Paced).await;
    let mut ops = Vec::new();
    if !run.issue.open {
        ops.push(issue_op(
            "reopenIssue",
            "ReopenIssueInput",
            json!({ "issueId": run.issue.id }),
        ));
        run.issue.reopened = true;
        run.issue.open = true;
    }
    let resumes = info.resumes.clone().unwrap_or_default();
    let mut body = format!(
        "🔁 {} of **{agent}** resumes {}, which stopped: the steps that finished there are reused as they ended, and the others run again on their issues.",
        run_name_first(info.plan, run_id),
        run_name(resumes.plan, &resumes.run)
    );
    if let Some(record) = &run.record.comment {
        body += &format!(" Its plan record: {}", record.url);
    }
    ops.push(tracking_comment(&run.issue.id, &body));
    if let Some(item) = run.issue.item.clone() {
        ops.extend(run.tracker.status_op(&item, Status::InProgress));
        ops.extend(run.tracker.agent_op(&item, agent));
    }
    run.apply_ops("RunResume", ops, "taking up the run's issue")
        .await;
    Ok(follow(run, plan))
}

/// The [`Run`] of `plan`'s run `run_id` on the issues `tracked` names, as they are now:
/// the step issues that are still there are claimed for it, and those it still had to make
/// are made later (see [`Run::take_up_late`]).
#[allow(clippy::too_many_arguments)]
async fn taken_up(
    api: Arc<dyn Api>,
    config: TrackerConfig,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    open_runs: Option<OpenRuns>,
    tracked: &TrackedRun,
    info: &PlanInfo,
) -> Result<Run> {
    let issue = tracked.issue.as_ref().context("the run wasn't tracked")?;
    let tracker = Tracker::connect(api, config).await?;
    let repo = &tracker.config.repo;
    let run_location = issue.location();
    let mut problems = tracked.problems.clone();
    let mut wanted = BTreeMap::new();
    for (step, reference) in &tracked.steps {
        let name = match reference.location() {
            // The issue of its name and number on the tracker's host is another one.
            Some((host, _)) if !host.eq_ignore_ascii_case(&tracker.config.host) => {
                let problem = format!(
                    "step {step}'s issue {} isn't on {}, where the run is tracked, so it isn't \
                     updated",
                    reference.url, tracker.config.host
                );
                if !problems.contains(&problem) {
                    problems.push(problem);
                }
                continue;
            }
            Some((_, name))
                if !run_location.is_some_and(|(_, local)| local.eq_ignore_ascii_case(name)) =>
            {
                name
            }
            _ => repo.as_str(),
        };
        wanted.insert(step, (name, reference.number));
    }
    let existing = tracker
        .issues_by_repo(
            std::iter::once((repo.as_str(), issue.number)).chain(wanted.values().copied()),
        )
        .await?;
    let run_issue = &existing[repo.as_str()][&issue.number];
    let mut claim = Claim::new(&tracker);
    let mut steps = BTreeMap::new();
    for (step, (repo, number)) in wanted {
        let issue = &existing[repo][&number];
        claim.register(issue, true);
        steps.insert(step.clone(), issue.clone());
    }
    let places = &info.repos.issues;
    let (plan_issues, comments) =
        texts::PlanIssues::of(&tracker, plan, places, &steps, &mut problems).await;
    let texts = IssueTexts::from(plan_issues.texts(&tracker.config, plan));
    // Where its issue was before it set it In progress, as kept: it is In progress now.
    let before = match &tracked.status_before {
        Some(name) => Some(name.clone()).filter(|name| !name.is_empty()),
        None => run_issue
            .status
            .clone()
            .filter(|name| !tracker.status_is(name, Status::InProgress)),
    };
    let (working, previous) = Working::hold(&tracker, run_issue, before);
    let mut run = Run {
        issue: StepIssue::from(run_issue),
        previous,
        working,
        own_issue: made_by_a_run(run_issue),
        continues: tracked.continues,
        texts,
        plan_issues,
        comments,
        steps: steps
            .iter()
            .map(|(id, i)| (id.clone(), StepIssue::from(i)))
            .collect(),
        made: Made {
            issues: tracked.made.clone(),
            ids: tracked.made_ids.clone(),
        },
        tracker,
        run_id: run_id.to_owned(),
        agent: agent.to_owned(),
        problems,
        last: HashMap::new(),
        open_runs,
        claim,
        record: Record::new(plan, info, tracked.record.clone()),
        late: Late::default(),
        refs: IssueRefs::default(),
        kept: Kept::default(),
        completed: Vec::new(),
        close_problems: Vec::new(),
        pending_closes: None,
    };
    run.seed_record().await;
    if let Some(late) = &tracked.late {
        run.take_up_late(plan, late).await;
    }
    Ok(run)
}

/// The [`Tracking`] that follows `run` of `plan`: its steps' states and its end. Its plan
/// record is edited at most once every [`RECORD_EDIT_GAP`] while the run runs, each edit
/// with every change since the last. What the run's start left for later (see
/// [`Run::catch_up`]) is done once the account's pacer lets it, and given up on when the run
/// ends if it doesn't let it soon enough (see [`Run::end_late`]).
pub(super) fn follow(mut run: Run, plan: &Plan) -> Tracking {
    run.share(plan);
    let (refs, kept) = (run.refs.clone(), run.kept.clone());
    let texts = run.texts.clone();
    let tracked = run.tracked();
    let plan = plan.clone();
    let holder = Holder::default();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let held_by = holder.clone();
    // A comment on one of the plan's issues has it read again (#2522), and so does each of
    // them when their repository's subscription reconnects or drops.
    let comments = std::mem::take(&mut run.comments);
    let task = tokio::spawn(async move {
        // The steps whose results held Microsoft 365 content, as they ended.
        let mut held = HashSet::new();
        loop {
            let edit = run
                .record
                .changed
                .then(|| run.record.edited + RECORD_EDIT_GAP);
            let late = run.late_due();
            let msg = tokio::select! {
                msg = rx.recv() => msg,
                () = until(edit) => {
                    let _section = hold(&held_by).await;
                    run.edit_record().await;
                    continue;
                }
                () = until(late) => {
                    let _section = hold(&held_by).await;
                    run.catch_up(&plan, Wait::Paced).await;
                    continue;
                }
                issues = texts::commented(&comments) => {
                    run.read_issues(&plan, &issues).await;
                    continue;
                }
            };
            let Some(msg) = msg else {
                break;
            };
            match msg {
                Msg::Step(id, state, _section) => {
                    if let Some(step) = plan.steps.iter().find(|s| s.id == id) {
                        let m365 = holds_m365(&plan, step, &state, &held);
                        if m365 && state.finished() {
                            held.insert(id);
                        }
                        run.update(step, &state, m365).await;
                    }
                }
                Msg::Paused(paused) => {
                    if run.record.info.paused != *paused {
                        run.record.info.paused = *paused;
                        run.record.changed = true;
                    }
                }
                Msg::Finish(record, _section) => {
                    run.end_late(&plan).await;
                    run.finish(&record).await;
                }
            }
        }
        if run.record.changed {
            tokio::time::sleep_until(run.record.edited + RECORD_EDIT_GAP).await;
            let _section = hold(&held_by).await;
            run.edit_record().await;
        }
        run.tracked()
    });
    Tracking {
        tx,
        task,
        refs,
        texts,
        tracked,
        kept,
        holder,
    }
}

/// Waits until `at`, or for ever without it.
async fn until(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Whether what `step` ends with (its result, or why it failed) may hold Microsoft 365
/// content, which never goes on GitHub: the tracker's repository may be public, and no grant
/// covers it. So it may if the step brings some (`workiq=`, `@workiq`), its model may read
/// some (`mcp=workiq`), it proposes Microsoft 365 changes a later step makes (`@workiq
/// apply=`), it is marked with some (a `context=` topic from Microsoft 365), its peer's
/// signed evidence names labels, or a step it waits for held some (`held`, as those ended).
pub(crate) fn holds_m365(
    plan: &Plan,
    step: &Step,
    state: &StepState,
    held: &HashSet<String>,
) -> bool {
    let brings = |s: &Step| {
        s.brings_m365()
            || s.uses_workiq_tools()
            || s.m365.is_some()
            || plan
                .steps
                .iter()
                .any(|a| a.applies_changes() == Some(s.id.as_str()))
    };
    brings(step)
        || crate::plan::result_labels(state).is_some()
        || crate::plan::ancestors(plan, &step.id)
            .iter()
            .any(|id| held.contains(id) || plan.steps.iter().any(|s| &s.id == id && brings(s)))
}

/// Whether what `step` ended with, in `state`, stays off its tracker, as it may hold Microsoft
/// 365 content (`m365`, see [`holds_m365`]). A sign-off's note (its approver's own words) and a
/// pull request step's result (Proofkin's own) are posted as they are, but for one that failed
/// with the answer of the model that made its branch again (#4569): what that answer held isn't
/// known here.
pub(super) fn stays_off(step: &Step, state: &StepState, m365: bool) -> bool {
    if step.pr {
        state.failed_on_answer()
    } else {
        m365 && !step.approve
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{
        CROSS_REPO_PLAN, Fake, FakeIssue, PLAN, config, cross_repository_fake, done, evidence,
        running, said_by_tracking,
    };

    /// What a run that resumes stopped run `run` (without plan IDs) knows of it.
    fn resuming(run: &str) -> PlanInfo {
        PlanInfo {
            resumes: Some(Resumed {
                run: run.into(),
                ..Resumed::default()
            }),
            ..PlanInfo::default()
        }
    }

    /// #2813: the status an issue had before its plan started (Backlog) is kept with the
    /// run's saved state, so a plan that goes on after its agent restarted, finding the issue
    /// In Progress, still puts it back to Backlog, with no agent, when it ends with the issue
    /// open.
    #[tokio::test]
    async fn an_issue_in_backlog_before_its_plan_goes_back_to_backlog_when_it_ends_open() {
        let fake = Fake::ready(&[FakeIssue {
            number: 10,
            open: true,
            body: "Small findings, one sub-issue each.".into(),
            status: Some("Backlog".into()),
            item: Some("PVTI10".into()),
            ..FakeIssue::default()
        }]);
        // A repository of its own: claims are per process, and tests run at once.
        let repo = TrackerConfig {
            repo: "acme/backlog".into(),
            ..config()
        };
        let text = "track: #10\nnotes @worker Write the release notes";
        let plan = Plan::parse(text).unwrap();
        let tracking = start_with(fake.clone(), repo.clone(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        assert_eq!(fake.status(10).as_deref(), Some("In Progress"));
        let tracked = tracking.tracked.clone();
        assert_eq!(tracked.status_before.as_deref(), Some("Backlog"));

        // The agent restarts, and the run goes on.
        let Tracking { tx, task, .. } = tracking;
        drop(tx);
        task.await.unwrap();
        assert_eq!(fake.working.runs(&repo.host, "acme/backlog", 10), 0);
        let resumed = resume_with(
            fake.clone(),
            repo,
            &plan,
            "r1",
            "boss",
            None,
            &tracked,
            &PlanInfo::default(),
        )
        .await
        .unwrap();
        assert_eq!(fake.status(10).as_deref(), Some("In Progress"));
        assert_eq!(fake.agent(10).as_deref(), Some("boss"));
        resumed.update("notes", &done("worker", None));
        let states = BTreeMap::from([("notes".to_owned(), done("worker", None))]);
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r1".into();
        let ended = resumed.finish(&record).await;
        assert!(ended.problems.is_empty(), "{:?}", ended.problems);
        assert!(fake.open(10));
        assert_eq!(fake.status(10).as_deref(), Some("Backlog"));
        assert_eq!(fake.agent(10), None);
    }

    #[test]
    fn resuming_uses_the_runs_repository_even_if_it_moves_or_is_unlinked() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let main = TrackerConfig {
            repo: "acme/tasks".into(),
            ..config()
        };
        main.save(&profile.tracker_path()).unwrap();
        config().save(&profile.tasks_tracker_path()).unwrap();
        let plan = Plan::parse("kind: task\ndo @worker Write the brief").unwrap();
        let mut tracked = TrackedRun {
            repo: Some("acme/tasks".into()),
            issue: Some(IssueRef {
                number: 12,
                url: "https://github.com/acme/tasks/issues/12".into(),
            }),
            ..Default::default()
        };
        for repo in [tracked.repo.clone(), None] {
            tracked.repo = repo;
            let (path, config) = resume_config(&profile, &plan, &tracked).unwrap().unwrap();
            assert_eq!(path, OpenRuns::Linked(profile.tracker_path()));
            assert_eq!(config, main);
        }
        assert!(unlink(&profile, Slot::Main).unwrap());
        let (store, config) = resume_config(&profile, &plan, &tracked).unwrap().unwrap();
        assert_eq!(store, OpenRuns::Other(profile.tracker_runs_path()));
        assert_eq!(config.repo, "acme/tasks");
        assert!(config.project.is_none());
    }

    #[tokio::test]
    async fn taking_up_an_unlinked_run_keeps_its_cross_repository_step_issue() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let (fake, repo) = cross_repository_fake(false);
        let plan = Plan::parse(CROSS_REPO_PLAN).unwrap();
        let first = start_with(fake.clone(), repo, &plan, "r1", "boss", None)
            .await
            .unwrap();
        let tracked = first.tracked.clone();
        drop(first);
        let (store, repo) = resume_config(&profile, &plan, &tracked).unwrap().unwrap();
        assert_eq!(store, OpenRuns::Other(profile.tracker_runs_path()));
        let resumed = take_up_with(
            fake.clone(),
            repo,
            &plan,
            "r2",
            "boss",
            Some(store),
            &tracked,
            &resuming("r1"),
        )
        .await
        .unwrap();
        assert_eq!(resumed.tracked.issue, tracked.issue);
        assert_eq!(resumed.tracked.steps, tracked.steps);
        assert_eq!(resumed.refs.get("docs"), ["acme/docs#10"]);
        assert!(
            fake.calls("addComment")
                .iter()
                .any(|call| call["subjectId"] == "I10"
                    && call["body"].as_str().unwrap().contains("resumes run `r1`"))
        );
        assert_eq!(fake.calls("addSubIssue").len(), 1);
        assert!(fake.calls("createIssue").is_empty());
    }

    /// What a step that may hold Microsoft 365 content ends with stays off GitHub, whose
    /// repository may be public: a `workiq=` step's result, an `@workiq` answer, the work of a
    /// step after one, of a step whose evidence names labels, and why a step that read Work
    /// IQ itself failed, or a pull request step whose branch a model couldn't make again. Other
    /// steps' results, and a sign-off's note (its approver's own words), are posted as before.
    #[tokio::test]
    async fn microsoft_365_content_stays_off_github() {
        let fake = Fake::with(&[]);
        let text = "find @worker:app workiq=files Summarize the launch\n\
                    ask @workiq What changed?\n\
                    notes after find @worker:app Write the notes\n\
                    other @worker:app Fix the parser\n\
                    memo @worker:app Recall the plan\n\
                    lost @worker:app mcp=workiq Look it up\n\
                    ship after other pr @worker:app\n\
                    ok after notes approve @me Approve the notes";
        let plan = Plan::parse(text).unwrap();
        let tracking = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        let secret = "The budget is four million";
        let ended = |peer: &str, evidence: Option<Evidence>| StepState::Done {
            peer: peer.into(),
            output: secret.into(),
            evidence,
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        // A worker's memory put labeled knowledge in its task: its signed evidence says so.
        let mut labeled = evidence(None);
        labeled.context.push(crate::evidence::ContextUse {
            source: "memory".into(),
            sha256: "0".repeat(64),
            results: 1,
            labels: vec!["General".into()],
        });
        let lost = StepState::Failed {
            peer: Some("worker".into()),
            error: secret.into(),
            evidence: None,
            verified: false,
            model: None,
            note: None,
            machine_stop: None,
            judged: None,
        };
        let mut states = BTreeMap::new();
        for (id, state) in [
            ("find", ended("worker", None)),
            ("ask", ended("workiq", None)),
            ("notes", ended("worker", None)),
            ("other", ended("worker", None)),
            ("memo", ended("worker", Some(labeled))),
            ("lost", lost.clone()),
            // The answer of the model that made its branch again failed it (#4569).
            ("ship", lost.judged_on(Some(secret.into()))),
            ("ok", ended("you", None)),
        ] {
            tracking.update(id, &state);
            states.insert(id.to_owned(), state);
        }
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r1".into();
        tracking.finish(&record).await;

        let comments: Vec<String> = fake
            .calls("addComment")
            .iter()
            .map(|c| c["body"].as_str().unwrap().to_owned())
            .collect();
        let of = |step: &str| {
            let key = format!("`{step}` of run `r1`");
            comments.iter().find(|c| c.contains(&key)).unwrap().clone()
        };
        let kept = "may hold Microsoft 365 content, so it stays off GitHub: it is in run `r1`'s record with **boss**.";
        for step in ["find", "ask", "notes", "memo", "lost", "ship"] {
            let comment = of(step);
            assert!(
                !comment.contains(secret) && comment.contains(kept),
                "{step}: {comment}"
            );
        }
        assert!(of("lost").contains("Why may hold"), "{}", of("lost"));
        assert!(of("other").contains(secret), "{}", of("other"));
        assert!(of("ok").contains(secret), "{}", of("ok"));
    }

    /// Two runs at the same time on one issue each work on their own sub-issue for a
    /// step they share (#96); once a run has ended, a later run takes its sub-issue up
    /// again, as the same plan run again after a failure does.
    #[tokio::test]
    async fn runs_at_the_same_time_on_an_issue_dont_share_a_steps_sub_issue() {
        let fake = Fake::with(&[
            FakeIssue {
                number: 10,
                open: true,
                body: "The feature".into(),
                ..FakeIssue::default()
            },
            FakeIssue {
                number: 11,
                open: true,
                body: format!("Earlier run\n{}", step_marker("review")),
                parent: Some(10),
                ..FakeIssue::default()
            },
        ]);
        // A repository of its own: claims are per process, and tests run at once.
        let config = || TrackerConfig {
            repo: "acme/claims".into(),
            ..config()
        };
        let plan = Plan::parse("track: #10\nreview @worker Review it").unwrap();
        let first = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        assert_eq!(first.refs.get("review"), ["acme/claims#11"]);
        let second = start_with(fake.clone(), config(), &plan, "r2", "boss", None)
            .await
            .unwrap();
        assert_eq!(
            fake.calls("createIssue").len(),
            1,
            "the second makes its own"
        );
        assert_ne!(second.refs.get("review"), first.refs.get("review"));
        let Tracking { tx, task, .. } = first;
        drop(tx);
        task.await.unwrap();
        let third = start_with(fake.clone(), config(), &plan, "r3", "boss", None)
            .await
            .unwrap();
        assert_eq!(third.refs.get("review"), ["acme/claims#11"]);
        assert_eq!(fake.calls("createIssue").len(), 1);
        drop((second, third));
    }

    #[tokio::test]
    async fn a_run_that_goes_on_after_a_restart_keeps_its_issues_as_they_are() {
        let fake = Fake::with(&[]);
        let plan = Plan::parse(PLAN).unwrap();
        let tracking = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        // `ui` ends before the agent restarts: its issue is closed, and done.
        tracking.update("ui", &done("worker", Some(evidence(None))));
        let tracked = tracking.tracked.clone();
        for _ in 0..200 {
            if !fake.open(3) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(!fake.open(3) && fake.status(3).as_deref() == Some("Done"));
        drop(tracking);
        let calls = |fields: &[&str]| fields.iter().map(|f| fake.calls(f).len()).sum::<usize>();
        let before = calls(&[
            "createIssue",
            "addSubIssue",
            "addProjectV2ItemById",
            "reopenIssue",
        ]);

        let resumed = resume_with(
            fake.clone(),
            config(),
            &plan,
            "r1",
            "boss",
            None,
            &tracked,
            &PlanInfo::default(),
        )
        .await
        .unwrap();
        // The same issues: nothing is made, linked, reopened or put on the board again,
        // and the step that ended stays as it ended.
        assert_eq!(
            calls(&[
                "createIssue",
                "addSubIssue",
                "addProjectV2ItemById",
                "reopenIssue"
            ]),
            before
        );
        assert_eq!(resumed.tracked.issue, tracked.issue);
        assert_eq!(resumed.tracked.steps, tracked.steps);
        assert_eq!(resumed.refs.get("ui"), ["acme/app#3", "acme/app#2"]);
        assert!(!fake.open(3) && fake.status(3).as_deref() == Some("Done"));
        // The run goes on on them.
        let api = done("worker", Some(evidence(Some("0123456789abcdef"))));
        resumed.update("api", &api);
        let mut states = BTreeMap::new();
        states.insert("api".to_owned(), api);
        states.insert("ui".to_owned(), done("worker", Some(evidence(None))));
        states.insert("signoff".to_owned(), done("you", None));
        let mut record = RunRecord::new("boss", "id", PLAN, &plan, &states, 0);
        record.id = "r1".into();
        let ended = resumed.finish(&record).await;
        assert!(ended.problems.is_empty(), "{:?}", ended.problems);
        assert!(fake.open(2) && fake.status(2).as_deref() == Some("👀 In review"));
        let comments: Vec<String> = fake
            .calls("addComment")
            .iter()
            .map(|c| c["body"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            comments.iter().filter(|c| c.contains("step `ui`")).count(),
            1,
            "a step that ended before is told once: {comments:?}"
        );
        assert!(
            comments
                .last()
                .unwrap()
                .contains("- `api`: done by worker (#2)")
        );
    }

    #[tokio::test]
    async fn a_resumed_run_takes_up_the_stopped_runs_issue_and_its_steps_sub_issues() {
        let fake = Fake::with(&[]);
        let plan = Plan::parse(PLAN).unwrap();
        let tracking = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        // Run r1 stops: api is done, ui fails and the sign-off is skipped.
        let failed = StepState::failed(Some("worker".into()), "the checks failed".into());
        let skipped = StepState::Skipped {
            reason: "step ui did not succeed".into(),
        };
        let mut states = BTreeMap::new();
        states.insert(
            "api".to_owned(),
            done("worker", Some(evidence(Some("0123456789abcdef")))),
        );
        states.insert("ui".to_owned(), failed);
        states.insert("signoff".to_owned(), skipped);
        for (step, state) in &states {
            tracking.update(step, state);
        }
        let mut record = RunRecord::new("boss", "id", PLAN, &plan, &states, 0);
        record.id = "r1".into();
        let tracked = tracking.finish(&record).await;
        assert!(fake.open(3) && fake.status(3).as_deref() == Some("Todo"));
        assert!(fake.open(4) && fake.status(4).as_deref() == Some("Todo"));
        let made = |fake: &Fake| {
            ["createIssue", "addSubIssue", "addProjectV2ItemById"]
                .iter()
                .map(|f| fake.calls(f).len())
                .sum::<usize>()
        };
        let before = made(&fake);

        // Run r2 resumes it on the same issues: nothing is made or linked again.
        let resumed = take_up_with(
            fake.clone(),
            config(),
            &plan,
            "r2",
            "boss",
            None,
            &tracked,
            &resuming("r1"),
        )
        .await
        .unwrap();
        assert_eq!(made(&fake), before);
        assert_eq!(resumed.tracked.issue, tracked.issue);
        assert_eq!(resumed.tracked.steps, tracked.steps);
        assert!(fake.open(1) && fake.status(1).as_deref() == Some("🏗 In progress"));
        let comments = |fake: &Fake| -> Vec<String> {
            fake.calls("addComment")
                .iter()
                .map(|c| c["body"].as_str().unwrap().to_owned())
                .collect()
        };
        assert!(
            comments(&fake)
                .last()
                .unwrap()
                .contains("Run `r2` of **boss** resumes run `r1`, which stopped"),
            "{:?}",
            comments(&fake)
        );
        // The failed and skipped steps run again on their sub-issues.
        resumed.update("ui", &running("worker"));
        let ui = done("worker", Some(evidence(None)));
        resumed.update("ui", &ui);
        resumed.update("signoff", &running("you"));
        resumed.update("signoff", &done("you", None));
        states.insert("ui".to_owned(), ui);
        states.insert("signoff".to_owned(), done("you", None));
        let mut record = RunRecord::new("boss", "id", PLAN, &plan, &states, 0);
        record.id = "r2".into();
        record.resumes = Some("r1".into());
        let ended = resumed.finish(&record).await;
        assert!(ended.problems.is_empty(), "{:?}", ended.problems);
        assert!(!fake.open(3) && fake.status(3).as_deref() == Some("Done"));
        assert!(!fake.open(4) && fake.status(4).as_deref() == Some("Done"));
        let all = comments(&fake);
        assert!(
            all.iter()
                .any(|c| c.contains("step `ui`") && c.contains("`r2`"))
        );
        assert!(
            all.last()
                .unwrap()
                .contains("It resumed run `r1`: the steps that finished there were reused"),
            "{all:?}"
        );
    }

    /// What `tracking`'s runner keeps of its issues for a restart, as the web UI keeps them in
    /// `runs-in-progress/<plan>.json` (see [`Tracking::set_keep`]).
    fn kept_for_a_restart(tracking: &Tracking) -> Arc<std::sync::Mutex<Option<TrackedRun>>> {
        let kept = Arc::new(std::sync::Mutex::new(None));
        let keep = kept.clone();
        tracking.set_keep(move |tracked| *keep.lock().unwrap() = Some(tracked.clone()));
        kept
    }

    /// A fake GitHub that refuses the issues of `plan`'s steps as submitted too quickly the
    /// first time, asking to wait a minute.
    fn refusing_step_issues(plan: &Plan) -> Arc<Fake> {
        let quick = plan.steps.iter().map(|s| (step_title(s, false), true));
        Arc::new(Fake {
            quick_titles: std::sync::Mutex::new(quick.collect()),
            quick_wait: Some(Duration::from_secs(60)),
            ..Fake::default()
        })
    }

    /// Issue #1695: the step issues GitHub's limit held back when a run started are kept for
    /// a restart as they are made, and its problems then say they were created. The run that
    /// goes on after its agent restarted takes them up with the others: nothing is made again,
    /// the tasks it sends carry them, and it follows and ends them like the others. Once it
    /// passed and its pull request merged, it closes those the pull request left open, so its
    /// own issue closes too.
    #[tokio::test(start_paused = true)]
    async fn a_run_restarted_after_its_late_step_issues_were_made_takes_them_up() {
        let text = "track: Ship the API\n\
                    api @worker:app Add the API\n\
                    ui after api @worker:app apply=api Show it\n\
                    ship after ui pr @worker:app";
        let plan = Plan::parse(text).unwrap();
        let fake = refusing_step_issues(&plan);
        // A repository of its own: claims are per process, and tests run at once.
        let repo = TrackerConfig {
            repo: "acme/restarted".into(),
            project: None,
            ..config()
        };
        let tracking = start_with(fake.clone(), repo.clone(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        let kept = kept_for_a_restart(&tracking);
        let waiting = "GitHub's limit for creating issues was reached; 3 step issues will be \
                       created when it allows";
        let tracked = kept.lock().unwrap().clone().unwrap();
        assert_eq!(tracked.problems, [waiting]);
        assert_eq!(tracked.late.unwrap().steps, ["api", "ui", "ship"]);
        tracking.update("api", &running("worker"));
        tokio::time::sleep(Duration::from_secs(120)).await;
        // Kept as they were made.
        let tracked = kept.lock().unwrap().clone().unwrap();
        let made = "GitHub's limit for creating issues was reached; 3 step issues were created \
                    when it allowed";
        assert_eq!(tracked.problems, [made]);
        assert_eq!(tracked.late, None);
        let numbers: Vec<(&str, u64)> = tracked
            .steps
            .iter()
            .map(|(step, issue)| (step.as_str(), issue.number))
            .collect();
        assert_eq!(numbers, [("api", 2), ("ship", 4), ("ui", 3)]);

        // The agent restarts, and the run goes on on the issues it kept.
        let Tracking { tx, task, .. } = tracking;
        drop(tx);
        task.await.unwrap();
        let resumed = resume_with(
            fake.clone(),
            repo,
            &plan,
            "r1",
            "boss",
            None,
            &tracked,
            &PlanInfo::default(),
        )
        .await
        .unwrap();
        assert_eq!(resumed.tracked.steps, tracked.steps);
        assert_eq!(resumed.tracked.problems, [made]);
        assert_eq!(
            resumed.refs.get("ui"),
            ["acme/restarted#3", "acme/restarted#2"]
        );
        assert_eq!(fake.calls("createIssue").len(), 4, "each made once");
        // Their work waits for the pull request, which merges: GitHub's (the fake's) closes
        // none of them.
        let work = || done("worker", Some(evidence(Some("0123456789abcdef"))));
        let url = "https://github.com/acme/restarted/pull/9";
        let merged = StepState::Done {
            peer: "worker".into(),
            output: format!("Pull request #9 was merged: {url}"),
            evidence: None,
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        resumed.update("api", &work());
        resumed.update("ui", &running("worker"));
        resumed.update("ui", &work());
        resumed.update("ship", &merged);
        let states = BTreeMap::from([
            ("api".to_owned(), work()),
            ("ui".to_owned(), work()),
            ("ship".to_owned(), merged),
        ]);
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r1".into();
        let ended = resumed.finish(&record).await;
        assert_eq!(ended.problems, [made]);
        assert!(
            !fake.open(2) && !fake.open(3) && !fake.open(4),
            "its step issues are done"
        );
        let said = fake.calls("addComment");
        for (id, step) in [("I2", "api"), ("I3", "ui")] {
            let closed = format!(
                "✅ Run `r1` passed and pull request [#9]({url}) merged, so step `{step}` is \
                 done: this issue is closed as completed."
            );
            assert!(
                said.iter().any(
                    |c| c["subjectId"] == id && c["body"] == said_by_tracking(&closed).as_str()
                ),
                "{said:?}"
            );
        }
        assert!(!fake.open(1), "its own issue closes once it passed");
    }

    /// Issue #1695: a run whose agent restarts before the step issues GitHub's limit held back
    /// were made kept which steps still had none, and makes their issues once it goes on. It
    /// looks first for those GitHub made meanwhile (their marker names the run), so none is
    /// made twice, and each follows its step from where it is, even one that ended before the
    /// restart. The tasks it sends then carry them, they are kept for another restart, and its
    /// problems say they were created when GitHub allowed it.
    #[tokio::test(start_paused = true)]
    async fn a_run_restarted_before_its_late_step_issues_were_made_makes_them_once_after() {
        let text = "track: Document the API\n\
                    api @worker:app Add the API\n\
                    ui after api @worker:app apply=api Show it\n\
                    docs after ui @worker:app Document it";
        let plan = Plan::parse(text).unwrap();
        let title = |i: usize| step_title(&plan.steps[i], false);
        let fake = refusing_step_issues(&plan);
        let repo = TrackerConfig {
            repo: "acme/restarted-early".into(),
            project: None,
            ..config()
        };
        let tracking = start_with(fake.clone(), repo.clone(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        let kept = kept_for_a_restart(&tracking);
        // api ends while its issue waits, then the agent stops before GitHub allows them.
        tracking.update("api", &done("worker", None));
        let tracked = kept.lock().unwrap().clone().unwrap();
        let waiting = "GitHub's limit for creating issues was reached; 3 step issues will be \
                       created when it allows";
        assert_eq!(tracked.problems, [waiting]);
        assert!(tracked.steps.is_empty());
        assert_eq!(tracked.late.as_ref().unwrap().steps, ["api", "ui", "docs"]);
        let Tracking { tx, task, .. } = tracking;
        drop(tx);
        task.await.unwrap();
        assert_eq!(fake.calls("createIssue").len(), 1, "only the run's issue");
        // GitHub made ui's issue all the same: its marker and the run it names say so.
        let ui = FakeIssue {
            number: 2,
            title: title(1),
            open: true,
            body: step_body(&plan.steps[1], "r1", "boss", None, false),
            parent: Some(1),
            ..FakeIssue::default()
        };
        fake.issues.lock().unwrap().insert(2, ui);

        let info = PlanInfo {
            ended: BTreeMap::from([("api".to_owned(), done("worker", None))]),
            ..PlanInfo::default()
        };
        let resumed = resume_with(
            fake.clone(),
            repo,
            &plan,
            "r1",
            "boss",
            None,
            &tracked,
            &info,
        )
        .await
        .unwrap();
        let kept = kept_for_a_restart(&resumed);
        tokio::time::sleep(Duration::from_secs(1)).await;
        // The run uses ui's, and makes api's and docs', once each.
        let created: Vec<String> = fake
            .calls("createIssue")
            .iter()
            .skip(1)
            .map(|c| c["title"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(created, [title(0), title(2)]);
        let tracked = kept.lock().unwrap().clone().unwrap();
        let numbers: Vec<(&str, u64)> = tracked
            .steps
            .iter()
            .map(|(step, issue)| (step.as_str(), issue.number))
            .collect();
        assert_eq!(numbers, [("api", 3), ("docs", 4), ("ui", 2)]);
        let made = "GitHub's limit for creating issues was reached; 3 step issues were created \
                    when it allowed";
        assert_eq!(tracked.problems, [made]);
        assert_eq!(tracked.late, None);
        assert_eq!(
            resumed.refs.get("ui"),
            ["acme/restarted-early#2", "acme/restarted-early#3"]
        );
        // api's issue follows its step's end from before the restart; ui's waits for it.
        assert!(!fake.open(3) && fake.open(2) && fake.open(4));
        let said = fake.calls("addComment");
        assert!(
            said.iter().any(|c| c["subjectId"] == "I3"
                && c["body"].as_str().unwrap().contains("did step `api`")),
            "{said:?}"
        );
        let blocked: Vec<(Value, Value)> = fake
            .calls("addBlockedBy")
            .iter()
            .map(|c| (c["issueId"].clone(), c["blockingIssueId"].clone()))
            .collect();
        assert_eq!(
            blocked,
            [(json!("I2"), json!("I3")), (json!("I4"), json!("I2"))]
        );
    }

    /// Issue #1695: a run whose agent restarts before the step issues GitHub's limit held back
    /// were made, and that ends while GitHub still refuses them for longer than the minute it
    /// gives them, names the steps left without one in its problems, as a run that wasn't
    /// restarted does. None is made.
    #[tokio::test(start_paused = true)]
    async fn a_run_restarted_before_its_late_step_issues_were_made_names_those_left_without_one() {
        let text = "track: Document the API\n\
                    api @worker:app Add the API\n\
                    docs after api @worker:app Document it";
        let plan = Plan::parse(text).unwrap();
        let fake = refusing_step_issues(&plan);
        let repo = TrackerConfig {
            repo: "acme/restarted-refused".into(),
            project: None,
            ..config()
        };
        let tracking = start_with(fake.clone(), repo.clone(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        let tracked = kept_for_a_restart(&tracking)
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(tracked.late.as_ref().unwrap().steps, ["api", "docs"]);
        let Tracking { tx, task, .. } = tracking;
        drop(tx);
        task.await.unwrap();

        // Once the agent restarted, GitHub refuses them again, asking to wait two minutes.
        let wait = Some(Duration::from_secs(120));
        fake.too_quick.lock().unwrap().push_back((0, wait));
        let info = PlanInfo::default();
        let resumed = resume_with(
            fake.clone(),
            repo,
            &plan,
            "r1",
            "boss",
            None,
            &tracked,
            &info,
        )
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(fake.too_quick.lock().unwrap().is_empty(), "it asked again");
        let states = BTreeMap::from([
            ("api".to_owned(), done("worker", None)),
            ("docs".to_owned(), done("worker", None)),
        ]);
        for (step, state) in &states {
            resumed.update(step, state);
        }
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r1".into();
        let ended = resumed.finish(&record).await;
        assert!(ended.steps.is_empty());
        let waiting = "GitHub's limit for creating issues was reached; 2 step issues will be \
                       created when it allows";
        let none = "steps api and docs have no issue: GitHub's limit for creating issues didn't \
                    allow them before the run ended";
        assert_eq!(ended.problems, [waiting, none]);
        assert_eq!(fake.calls("createIssue").len(), 1, "only the run's issue");
    }

    /// Issue #1695: a run that passed once its pull request merged closes its own step issues
    /// still open, even one its saved state lost, as that of a run that went on after its
    /// agent upgraded may have: it finds it by its step's marker among its issue's sub-issues
    /// (naming the run, or the stopped run it resumes), closes it as completed saying which
    /// pull request merged, then closes its own issue. A run whose pull request didn't merge
    /// leaves them open, as before.
    #[tokio::test]
    async fn a_passed_run_closes_a_step_issue_its_saved_state_lost_once_its_pull_request_merged() {
        let text = "track: Ship the API\n\
                    api @worker:app Add the API\n\
                    ship after api pr @worker:app";
        let plan = Plan::parse(text).unwrap();
        let url = "https://github.com/acme/app/pull/9";
        // A repository each: claims are per process, and tests run at once.
        for (repo, run, ending) in [
            ("acme/lost", "r1", "was merged"),
            ("acme/lost-resumed", "r2", "was merged"),
            ("acme/unmerged", "r1", "was closed without being merged"),
        ] {
            let fake = Fake::with(&[]);
            let repo = TrackerConfig {
                repo: repo.into(),
                project: None,
                ..config()
            };
            let tracking = start_with(fake.clone(), repo.clone(), &plan, "r1", "boss", None)
                .await
                .unwrap();
            let mut tracked = tracking.tracked.clone();
            let Tracking { tx, task, .. } = tracking;
            drop(tx);
            task.await.unwrap();
            // Run r1 goes on after its agent restarted, or r2 resumes it once it stopped: either
            // way, what r1 kept lost api's issue.
            assert_eq!(tracked.steps.remove("api").unwrap().number, 2);
            let api = fake.clone();
            let resumed = if run == "r1" {
                let info = PlanInfo::default();
                resume_with(api, repo, &plan, run, "boss", None, &tracked, &info).await
            } else {
                let info = resuming("r1");
                take_up_with(api, repo, &plan, run, "boss", None, &tracked, &info).await
            }
            .unwrap();
            let work = done("worker", Some(evidence(Some("0123456789abcdef"))));
            let pull = StepState::Done {
                peer: "worker".into(),
                output: format!("Pull request #9 {ending}: {url}"),
                evidence: None,
                verified: true,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            };
            resumed.update("api", &work);
            resumed.update("ship", &pull);
            let states = BTreeMap::from([("api".to_owned(), work), ("ship".to_owned(), pull)]);
            let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
            record.id = run.into();
            record.resumes = (run != "r1").then(|| "r1".into());
            let ended = resumed.finish(&record).await;
            assert!(ended.problems.is_empty(), "{run}: {:?}", ended.problems);
            let closed = fake.calls("closeIssue");
            let ids: Vec<&Value> = closed.iter().map(|c| &c["issueId"]).collect();
            if ending != "was merged" {
                assert_eq!(ids, [&json!("I3")], "{run}: only ship's, as it ended");
                assert!(fake.open(2) && fake.open(1), "{run}");
                continue;
            }
            // api's issue (#2), then the run's (#1): ship's (#3) closed as it ended.
            assert_eq!(ids, [&json!("I3"), &json!("I2"), &json!("I1")], "{run}");
            assert_eq!(closed[1]["stateReason"], "COMPLETED");
            let said = format!(
                "✅ Run `{run}` passed and pull request [#9]({url}) merged, so step `api` is done: \
                 this issue is closed as completed."
            );
            let comments = fake.calls("addComment");
            assert!(
                comments.iter().any(
                    |c| c["subjectId"] == "I2" && c["body"] == said_by_tracking(&said).as_str()
                ),
                "{run}: {comments:?}"
            );
        }
    }

    /// The Microsoft 365 changes a step proposes, and how the step that makes them ended,
    /// stay off GitHub; other work doesn't.
    #[test]
    fn proposed_microsoft_365_changes_and_their_outcomes_stay_off_github() {
        let plan = Plan::parse(
            "draft @worker:app Draft the replies\n\
             ok after draft approve @me Send them?\n\
             send after ok @workiq apply=draft\n\
             other @worker:app Fix the parser",
        )
        .unwrap();
        let done = StepState::Done {
            peer: "worker".into(),
            output: "anything".into(),
            evidence: None,
            verified: false,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let held = HashSet::new();
        let holds = |id: &str| {
            let step = plan.steps.iter().find(|s| s.id == id).unwrap();
            holds_m365(&plan, step, &done, &held)
        };
        assert!(holds("draft") && holds("send"));
        assert!(!holds("other"));
    }
}
