//! The step issues of runs a later plan superseded (#2813): runs on an issue that ended without
//! passing leave their step issues open, and a later plan that did the issue's work closes them
//! as not planned, so their run issues can close too (see [`Tracker::settle`]).
//!
//! Superseding goes issue by issue (#2975). A plan finished an issue of its work when that issue
//! was closed as completed once the plan passed with its pull requests merged (see
//! [`TrackedRun::completed`]): a plan that passed but left its issue open finished nothing, and
//! supersedes nothing. A failed run's step issues close only once the issue they are for is
//! finished, by that plan or by one that ended before it: the run's issue when its plan named it
//! (`track: #N`), else every issue of the run's work, which an issue the run made stands for
//! (see [`work_of`]). The run is superseded whole, and its own issue settles, only once every
//! issue of its work is finished.
//!
//! [`superseded_runs`] finds those runs among the saved ones: a run's record is saved only once
//! it ended, so a running plan is never among them. [`close_superseded`] then closes the step
//! issues of each that Proofkin made for it (their step marker names the run), leaving alone
//! those already closed, those a person named (`issue=#N`), those a later run took over, and
//! those a run in this process still works on (see [`WorkingIssues`]). A run that passed does so when
//! it ends (see [`Run::finish`]), and so does Fix main first once the plan that fixed an
//! incident passed and main is green again (see [`crate::fix_main`]).

use std::collections::BTreeSet;
use std::collections::btree_map::Entry;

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
    /// The issues of its work it finished (see [`TrackedRun::completed`]): it supersedes only
    /// what runs left open on them.
    pub done: Vec<IssueRef>,
}

impl DoneBy {
    /// The plan `run` did an issue's work, if it succeeded as [`Run::finish`] counts it and
    /// each of its pull request steps' pull requests merged (see [`run::merged_pulls`]), with
    /// the issues it finished (see [`completed`]).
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
            done: completed(run),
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

/// What superseding needs of a saved run (#3364), worked out from its record once: the runs
/// index keeps it beside the run's summary (see [`crate::runs::index`]), so the runs later
/// plans superseded are found again from memory as runs change (see [`superseded_in`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunFacts {
    id: String,
    plan: Option<u64>,
    resumes: Option<String>,
    finished_unix: u64,
    tracked: Option<TrackedFacts>,
}

/// What superseding needs of a tracked run: its tracking, its steps without an issue of their
/// own, and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TrackedFacts {
    run: TrackedRun,
    unnamed_steps: Vec<String>,
    ended: Ended,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Ended {
    /// It didn't succeed (see [`succeeded`]): the issues of its work (see [`work_of`]).
    Failed(Work),
    /// It succeeded: the plan that did its work, if it did as [`DoneBy::of`] takes it.
    Succeeded(Option<DoneBy>),
}

impl RunFacts {
    pub(super) fn pending_tracker(&self) -> Option<(&str, &str)> {
        let tracked = self.tracked.as_ref()?;
        if tracked.run.pending_closes.is_empty() || self.done_by().is_none() {
            return None;
        }
        tracked.run.issue.as_ref()?.location()
    }

    /// What superseding needs of `run`.
    pub fn of(run: &RunRecord) -> Self {
        let tracked = run.tracked.as_ref().map(|tracked| TrackedFacts {
            run: tracked.clone(),
            unnamed_steps: run
                .steps
                .iter()
                .filter(|s| s.step.issue.is_none())
                .map(|s| s.step.id.clone())
                .collect(),
            ended: if succeeded(run) {
                Ended::Succeeded(DoneBy::of(run))
            } else {
                Ended::Failed(work_of(run, tracked))
            },
        });
        Self {
            id: run.id.clone(),
            plan: run.plan,
            resumes: run.resumes.clone(),
            finished_unix: run.finished_unix,
            tracked,
        }
    }

    /// Its tracking and the issues of its work, if it was tracked and ended without succeeding
    /// (see [`closed_work`]).
    pub(super) fn unfinished(&self) -> Option<(&TrackedRun, &Work)> {
        let tracked = self.tracked.as_ref()?;
        match &tracked.ended {
            Ended::Failed(work) => Some((&tracked.run, work)),
            Ended::Succeeded(_) => None,
        }
    }

    /// Its tracking, if it was tracked and succeeded.
    pub(super) fn succeeded(&self) -> Option<&TrackedRun> {
        let tracked = self.tracked.as_ref()?;
        matches!(tracked.ended, Ended::Succeeded(_)).then_some(&tracked.run)
    }

    /// When the run ended, in Unix seconds.
    pub(crate) fn finished_unix(&self) -> u64 {
        self.finished_unix
    }

    /// The plan it did, if it was tracked and did its work (see [`DoneBy::of`]).
    fn done_by(&self) -> Option<&DoneBy> {
        match &self.tracked.as_ref()?.ended {
            Ended::Succeeded(by) => by.as_ref(),
            Ended::Failed(_) => None,
        }
    }

    /// When the issue at `at` was finished by the plan it did, in Unix seconds, if it was: as
    /// the run ended, or later (see [`TrackedRun::completed_late`]).
    fn finished_issue(&self, at: &Place) -> Option<u64> {
        let done = &self.done_by()?.done;
        let issue = done.iter().find(|i| place(i).as_ref() == Some(at))?;
        let late = &self.tracked.as_ref()?.run.completed_late;
        let late = late.get(&issue.url).copied().unwrap_or_default();
        Some(late.max(self.finished_unix))
    }
}

/// An ended run that a later plan superseded, whole or in part: its ID, its plan's ID, the
/// repository of the tracker it was tracked in, its issue, the issues of the steps to close, and
/// the IDs of those steps, by which the step issues its saved state lost are found among its
/// issue's sub-issues. Those are its steps without an issue of their own, once the issue they
/// are for is finished (see [`work_of`]); none before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Superseded {
    pub run: String,
    pub plan: Option<u64>,
    pub repo: Option<String>,
    pub issue: Option<IssueRef>,
    pub steps: BTreeMap<String, IssueRef>,
    pub step_ids: Vec<String>,
    /// The issues of its work that are finished, and those still to do (see [`work_of`]).
    pub done: Vec<IssueRef>,
    pub left: Vec<IssueRef>,
}

impl Superseded {
    /// Whether every issue of its work is finished: only then does its own issue settle, and
    /// does it leave Needs you.
    pub fn whole(&self) -> bool {
        self.left.is_empty()
    }
}

/// What [`close_superseded`] closed: the step issues, and the superseded run's issue when the
/// run was superseded whole and a run made its issue, still open, which then closes once all its
/// sub-issues are (see [`Tracker::settle`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClosedSteps {
    pub issues: Vec<IssueRef>,
    pub(super) ids: Vec<String>,
    pub run_issue: Option<u64>,
    /// The event that last reopened that issue before it was superseded, if one did.
    pub run_issue_reopen: Option<String>,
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

/// Where an issue is, see [`place`].
pub(super) type Place = (String, String, u64);

/// Where the issues `run` was tracked on are: its own issue, the one that issue continues, and
/// its steps'.
pub(super) fn places_of(run: &TrackedRun) -> impl Iterator<Item = Place> + '_ {
    run.issue
        .iter()
        .chain(run.steps.values())
        .cloned()
        .chain(continued(run))
        .filter_map(|i| place(&i))
}

/// Whether `run` was tracked on one of the issues at `on`: its own issue, the one that issue
/// continues, or a step's.
fn tracked_on(run: &TrackedRun, on: &BTreeSet<Place>) -> bool {
    !run.in_boards() && places_of(run).any(|p| on.contains(&p))
}

/// The issue a person named that `run`'s issue continues (see [`TrackedRun::continues`]).
fn continued(run: &TrackedRun) -> Option<IssueRef> {
    let (n, issue) = (run.continues?, run.issue.as_ref()?);
    let (base, _) = issue.url.rsplit_once('/')?;
    Some(IssueRef {
        number: n,
        url: format!("{base}/{n}"),
    })
}

/// What `run`'s record says it finished (see [`TrackedRun::completed`]). A run that did its
/// work saved before #2975 doesn't say: it finished every issue of its work (see [`work_of`]),
/// as the tracker took it then, so the failed runs it superseded stay so.
fn completed(run: &RunRecord) -> Vec<IssueRef> {
    let Some(tracked) = run.tracked.as_ref() else {
        return Vec::new();
    };
    match &tracked.completed {
        Some(done) if !done.is_empty() => {
            // Generated step issues also appear in the close record (#3611). Only
            // the plan's work issues count towards superseding another run (#2975).
            let work = work_of(run, tracked).all;
            done.iter().filter(|i| work.contains(i)).cloned().collect()
        }
        Some(_) => Vec::new(),
        None if succeeded(run) => work_of(run, tracked).all,
        None => Vec::new(),
    }
}

/// The issues of a run's work (#2975), see [`work_of`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Work {
    /// Each issue of its work, once.
    pub(super) all: Vec<IssueRef>,
    /// The issues its steps without an issue of their own are for: each of those steps' issues
    /// is done with once these are.
    pub(super) unnamed: Vec<IssueRef>,
    /// Whether its plan named issues and `all` has every one of them: not when it named none
    /// (`all` is then the issue the run made), nor when the record doesn't say where one is.
    pub(super) named: bool,
}

/// The issues of `run`'s work, tracked as `tracked`: those its steps name (`issue=#N`), and its
/// own issue when its plan named it (`track: #N`, or the issue that one continues). An issue
/// the run made isn't work of its own: it stands for the run's work, so a run with none other
/// works on it alone. The steps without an issue of their own are for the run's issue when its
/// plan named it, else for all of its work. A plan that doesn't parse counts as naming it. In
/// Azure Boards the run's work item is all of it, which only `track: ado:…#N` can name.
pub(super) fn work_of(run: &RunRecord, tracked: &TrackedRun) -> Work {
    #[cfg(test)]
    tests::WORK_READ.with(|n| n.set(n.get() + 1));
    let named = run
        .steps
        .iter()
        .filter(|s| s.step.issue.is_some())
        .filter_map(|s| tracked.steps.get(&s.step.id))
        .cloned();
    let plan = Plan::parse(&run.plan_text);
    let known = plan.is_ok()
        && run
            .steps
            .iter()
            .filter(|s| s.step.issue.is_some())
            .all(|s| tracked.steps.get(&s.step.id).and_then(place).is_some());
    let names_work_item = plan
        .as_ref()
        .is_ok_and(|plan| boards::names_work_item_of(plan, tracked));
    let a_persons = !plan.is_ok_and(|plan| plan.run_issue().is_none());
    let own = tracked
        .issue
        .as_ref()
        .filter(|_| a_persons)
        .map(|issue| continued(tracked).unwrap_or_else(|| issue.clone()));
    let mut seen = BTreeSet::new();
    let mut all: Vec<IssueRef> = own
        .iter()
        .cloned()
        .chain(named)
        .filter(|i| place(i).is_some_and(|p| seen.insert(p)))
        .collect();
    let named = names_work_item
        || (known
            && !all.is_empty()
            && a_persons == own.is_some()
            && own.iter().all(|i| place(i).is_some()));
    if all.is_empty() {
        all.extend(tracked.issue.clone());
    }
    let unnamed = match own {
        Some(own) => vec![own],
        None => all.clone(),
    };
    Work {
        all,
        unnamed,
        named,
    }
}

/// The saved runs in `runs_dir` tracked on one of the issues `on`. Each run's record is read
/// whole only when it is (see [`RunRecord::load`]); records that don't parse are left out.
fn ended_on(runs_dir: &Path, on: &[IssueRef]) -> Vec<RunRecord> {
    let on: BTreeSet<_> = on.iter().filter_map(place).collect();
    tracked_runs(runs_dir, |t| tracked_on(t, &on))
}

/// The saved runs in `runs_dir` whose tracking `keep` keeps, each read whole only then.
fn tracked_runs(runs_dir: &Path, keep: impl Fn(&TrackedRun) -> bool) -> Vec<RunRecord> {
    let ids = tracking_in(runs_dir)
        .into_iter()
        .filter(|t| keep(&t.tracked))
        .map(|t| t.id);
    load_runs(runs_dir, ids)
}

/// A saved run's ID, its tracking and the run it resumes, read without the rest of its record.
struct Tracking {
    id: String,
    tracked: TrackedRun,
    resumes: Option<String>,
}

/// The tracking of each saved run in `runs_dir` that was tracked; records that don't parse are
/// left out.
fn tracking_in(runs_dir: &Path) -> Vec<Tracking> {
    #[derive(Deserialize)]
    struct Tracked {
        #[serde(default)]
        tracked: Option<TrackedRun>,
        #[serde(default)]
        resumes: Option<String>,
    }
    let Ok(entries) = std::fs::read_dir(runs_dir) else {
        return Vec::new();
    };
    let mut runs = Vec::new();
    for entry in entries.flatten() {
        let Ok(text) = std::fs::read_to_string(entry.path().join("run.json")) else {
            continue;
        };
        let Ok(Tracked {
            tracked: Some(tracked),
            resumes,
        }) = serde_json::from_str::<Tracked>(&text)
        else {
            continue;
        };
        let id = entry.file_name().to_string_lossy().into_owned();
        runs.push(Tracking {
            id,
            tracked,
            resumes,
        });
    }
    runs
}

/// The saved runs `ids` in `runs_dir`, read whole (see [`RunRecord::load`]); those that don't
/// parse are left out.
fn load_runs(runs_dir: &Path, ids: impl IntoIterator<Item = String>) -> Vec<RunRecord> {
    ids.into_iter()
        .filter_map(|id| RunRecord::load(runs_dir, &id).ok())
        .collect()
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

/// The ended runs that `by` superseded, whole or in part, among the saved runs in `runs_dir`
/// (see [`superseded_among`]). Only the runs tracked on an issue `by` finished are read whole,
/// with those tracked on an issue one of those was tracked on, the only ones that may have
/// finished an issue of their work (see [`completed`]), and the runs they and `by` resume, one
/// after another.
pub fn superseded_runs(runs_dir: &Path, by: &DoneBy) -> Vec<Superseded> {
    let on: BTreeSet<_> = by.done.iter().filter_map(place).collect();
    if on.is_empty() {
        return Vec::new();
    }
    let all = tracking_in(runs_dir);
    let near: BTreeSet<Place> = all
        .iter()
        .filter(|r| tracked_on(&r.tracked, &on))
        .flat_map(|r| places_of(&r.tracked))
        .collect();
    let mut read: BTreeSet<&str> = all
        .iter()
        .filter(|r| tracked_on(&r.tracked, &near))
        .map(|r| r.id.as_str())
        .collect();
    let resumes: HashMap<&str, &str> = all
        .iter()
        .filter_map(|r| Some((r.id.as_str(), r.resumes.as_deref()?)))
        .collect();
    let mut next: Vec<&str> = read.iter().copied().collect();
    next.extend(by.resumes.as_deref().filter(|id| read.insert(id)));
    while let Some(id) = next.pop() {
        if let Some(&resumed) = resumes.get(id)
            && read.insert(resumed)
        {
            next.push(resumed);
        }
    }
    let saved = load_runs(runs_dir, read.into_iter().map(str::to_owned));
    let facts: Vec<RunFacts> = saved.iter().map(RunFacts::of).collect();
    superseded_among(&Saved::new(&facts), by)
}

/// What [`superseded_among`] needs of the saved runs, worked out once for a pass over them all,
/// since each run's work is read from its plan (see [`work_of`]), and found by issue.
pub(super) struct Saved<'a> {
    /// The run each resumes, by ID.
    resumes: HashMap<&'a str, &'a str>,
    /// The tracked runs that didn't pass, each with its tracking and its work.
    failed: Vec<(&'a RunFacts, &'a TrackedFacts, &'a Work)>,
    /// Those of [`Saved::failed`] by each issue of their work.
    failed_on: BTreeMap<Place, Vec<usize>>,
    /// The runs that did their work (see [`DoneBy::of`]) and finished issues (see
    /// [`completed`]), each with the runs it resumes, one after another.
    doers: Vec<(&'a RunFacts, BTreeSet<String>)>,
    /// Those of [`Saved::doers`] by each issue they finished.
    doers_on: BTreeMap<Place, Vec<usize>>,
}

impl<'a> Saved<'a> {
    pub(super) fn new(saved: impl IntoIterator<Item = &'a RunFacts>) -> Self {
        let saved: Vec<&'a RunFacts> = saved.into_iter().collect();
        let resumes = saved
            .iter()
            .filter_map(|r| Some((r.id.as_str(), r.resumes.as_deref()?)))
            .collect();
        let mut this = Self {
            resumes,
            failed: Vec::new(),
            failed_on: BTreeMap::new(),
            doers: Vec::new(),
            doers_on: BTreeMap::new(),
        };
        for run in saved {
            let Some(tracked) = run.tracked.as_ref() else {
                continue;
            };
            let by = match &tracked.ended {
                Ended::Failed(work) => {
                    for at in work.all.iter().filter_map(place) {
                        this.failed_on
                            .entry(at)
                            .or_default()
                            .push(this.failed.len());
                    }
                    this.failed.push((run, tracked, work));
                    continue;
                }
                // Only a plan that did its work, as [`DoneBy::of`] takes it, finished issues.
                Ended::Succeeded(None) => continue,
                Ended::Succeeded(Some(by)) => by,
            };
            // As [`completed`] says.
            let done: BTreeSet<Place> = by.done.iter().filter_map(place).collect();
            if done.is_empty() {
                continue;
            }
            for at in done {
                this.doers_on.entry(at).or_default().push(this.doers.len());
            }
            let chain = this.chain(&run.id, run.resumes.as_deref());
            this.doers.push((run, chain));
        }
        this
    }

    /// The run `id`, which resumes `resumes`, and the runs it resumes, one after another.
    fn chain(&self, id: &str, resumes: Option<&str>) -> BTreeSet<String> {
        let mut chain = BTreeSet::from([id.to_owned()]);
        let mut next = resumes;
        while let Some(id) = next.take() {
            if !chain.insert(id.to_owned()) {
                break;
            }
            next = self.resumes.get(id).copied();
        }
        chain
    }

    /// The plans other than `by` that finished the issue at `at` by the time `by` ended, after
    /// `run` ended, without resuming it.
    fn others_on(
        &self,
        at: &Place,
        run: &RunFacts,
        by: &DoneBy,
    ) -> impl Iterator<Item = &'a RunFacts> {
        let doers = self.doers_on.get(at).into_iter().flatten();
        doers
            .map(move |&d| &self.doers[d])
            .filter(move |(doer, resumes)| {
                doer.id != by.run
                    && by.finished.is_none_or(|ended| doer.finished_unix <= ended)
                    && doer.finished_unix >= run.finished_unix
                    && !resumes.contains(&run.id)
            })
            .map(|(doer, _)| *doer)
    }
}

/// The ended runs among `saved` that `by` superseded, whole or in part (#2975): those with an
/// issue of their work that `by` finished (see [`DoneBy::done`] and [`work_of`]) that didn't
/// pass and ended by the time `by` did (see [`DoneBy::finished`]), other than `by` itself and
/// the runs it resumes, one after another. An issue of a run's work is finished when `by`
/// finished it, or when a plan among `saved` that did its work (see [`DoneBy::of`]) did that
/// ended after the run, by the time `by` did, and doesn't resume it. A run's steps without an
/// issue of their own are to close once all the issues they are for are finished (see
/// [`Work::unnamed`]); their issues leave out those of the work itself.
pub(super) fn superseded_among(saved: &Saved, by: &DoneBy) -> Vec<Superseded> {
    let now: BTreeSet<_> = by.done.iter().filter_map(place).collect();
    if now.is_empty() {
        return Vec::new();
    }
    let chain = saved.chain(&by.run, by.resumes.as_deref());
    let by_then = |run: &RunFacts| by.finished.is_none_or(|ended| run.finished_unix <= ended);
    let on_now: BTreeSet<usize> = now
        .iter()
        .filter_map(|at| saved.failed_on.get(at))
        .flatten()
        .copied()
        .collect();
    let mut superseded = Vec::new();
    for &(run, facts, work) in on_now.into_iter().map(|i| &saved.failed[i]) {
        if chain.contains(&run.id) || !by_then(run) {
            continue;
        }
        let tracked = &facts.run;
        let done_since = |at: &Place| saved.others_on(at, run, by).next().is_some();
        let is_done =
            |issue: &IssueRef| place(issue).is_some_and(|at| now.contains(&at) || done_since(&at));
        let (done, left): (Vec<IssueRef>, Vec<IssueRef>) =
            work.all.iter().cloned().partition(is_done);
        let step_ids: Vec<String> = if work.unnamed.iter().all(is_done) {
            facts.unnamed_steps.clone()
        } else {
            Vec::new()
        };
        let at: BTreeSet<_> = work.all.iter().filter_map(place).collect();
        superseded.push(Superseded {
            run: run.id.clone(),
            plan: run.plan,
            repo: tracked.repo.clone(),
            issue: tracked.issue.clone(),
            steps: tracked
                .steps
                .iter()
                .filter(|(step, issue)| {
                    step_ids.contains(step) && place(issue).is_some_and(|p| !at.contains(&p))
                })
                .map(|(step, issue)| (step.clone(), issue.clone()))
                .collect(),
            step_ids,
            done,
            left,
        });
    }
    superseded.sort_by(|a, b| a.run.cmp(&b.run));
    superseded
}

/// The plan that superseded a saved run (see [`superseded_by`]), the issues of the run's work
/// that plan finished, those other plans finished, and those still to do (none, once it is
/// superseded whole).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupersededBy {
    pub by: DoneBy,
    pub issues: Vec<IssueRef>,
    pub others: Vec<IssueRef>,
    pub left: Vec<IssueRef>,
    /// When the last issue of the run's work was finished, in Unix seconds, once none is left:
    /// it may be after `by` ended (see [`TrackedRun::completed_late`]).
    pub at: Option<u64>,
}

/// The plan that superseded each saved run in `runs_dir` that a later plan superseded, whole or
/// in part, by the run's ID (#2785, #2975): each run that did its issues' work (see
/// [`DoneBy::of`]) supersedes the runs [`superseded_runs`] finds for it, as it does when it
/// closes their step issues, so a plan's card says what its tracker does. A run is named with
/// the plan that finished the last issue of its work once none is left, the one that settled
/// its own issue; else with the first plan after it that finished one. Of the finished issues,
/// only those that plan finished are its; the others other plans finished. The runs are read
/// once.
pub fn superseded_by(runs_dir: &Path) -> BTreeMap<String, SupersededBy> {
    let saved = tracked_runs(runs_dir, |t| !t.in_boards());
    let facts: Vec<RunFacts> = saved.iter().map(RunFacts::of).collect();
    superseded_in(&facts)
}

/// [`superseded_by`] among the saved runs `runs`, from what superseding needs of each (#3364):
/// no record is read.
pub fn superseded_in<'a>(
    runs: impl IntoIterator<Item = &'a RunFacts>,
) -> BTreeMap<String, SupersededBy> {
    let mut saved: Vec<&RunFacts> = runs
        .into_iter()
        .filter(|run| run.tracked.as_ref().is_some_and(|t| !t.run.in_boards()))
        .collect();
    saved.sort_by(|a, b| a.finished_unix.cmp(&b.finished_unix).then(a.id.cmp(&b.id)));
    let facts = Saved::new(saved.iter().copied());
    // The finished issues `done` that `by` finished, and those other plans did.
    let split = |by: &DoneBy, done: Vec<IssueRef>| -> (Vec<IssueRef>, Vec<IssueRef>) {
        let its: BTreeSet<Place> = by.done.iter().filter_map(place).collect();
        done.into_iter()
            .partition(|i| place(i).is_some_and(|at| its.contains(&at)))
    };
    let mut found: BTreeMap<String, SupersededBy> = BTreeMap::new();
    for run in &saved {
        let Some(by) = run.done_by() else {
            continue;
        };
        for earlier in superseded_among(&facts, by) {
            let whole = earlier.whole();
            let (done, left) = (earlier.done, earlier.left);
            match found.entry(earlier.run) {
                Entry::Vacant(entry) => {
                    let (issues, others) = split(by, done);
                    let by = by.clone();
                    entry.insert(SupersededBy {
                        by,
                        issues,
                        others,
                        left,
                        at: None,
                    });
                }
                Entry::Occupied(mut entry) => {
                    let known = entry.get_mut();
                    if known.left.is_empty() {
                        continue;
                    }
                    if whole {
                        known.by = by.clone();
                    }
                    (known.issues, known.others) = split(&known.by, done);
                    known.left = left;
                }
            }
        }
    }
    let by_id: HashMap<&str, &RunFacts> = saved.iter().map(|run| (run.id.as_str(), *run)).collect();
    for (id, whole) in found.iter_mut().filter(|(_, s)| s.left.is_empty()) {
        let (run, by) = (by_id[id.as_str()], by_id[whole.by.run.as_str()]);
        let finished = |at: Place| {
            let doers = facts.others_on(&at, run, &whole.by).chain([by]);
            doers.filter_map(|doer| doer.finished_issue(&at)).min()
        };
        let issues = whole.issues.iter().chain(&whole.others);
        let last = issues.filter_map(place).filter_map(finished).max();
        whole.at = last.filter(|_| whole.by.finished.is_some());
    }
    found
}

/// Keeps on the saved record of run `run` in `runs_dir` that it finished `issue` too (see
/// [`TrackedRun::completed`]), as Fix main first finds once the issue it worked on is resolved
/// (see [`crate::fix_main`]), so the runs it superseded there stay superseded. A record saved
/// before #2975, which doesn't say what it finished, counts as having finished it already.
pub fn keep_finished(runs_dir: &Path, run: &str, issue: &IssueRef) -> Result<()> {
    RunRecord::update_saved(runs_dir, run, |record| {
        let Some(tracked) = record.tracked.as_mut() else {
            return Ok(false);
        };
        let Some(done) = tracked.completed.as_mut() else {
            return Ok(false);
        };
        let at = place(issue);
        if done
            .iter()
            .any(|d| d.url == issue.url || (at.is_some() && place(d) == at))
        {
            return Ok(false);
        }
        done.push(issue.clone());
        let now = crate::runs::unix_now();
        tracked.completed_late.insert(issue.url.clone(), now);
        Ok(true)
    })
}

/// Those of the issues `work` that are closed as completed now, the issues a plan of that work
/// finished, read on `tracker`'s host: one on another host can't be read, so it isn't counted.
pub(super) async fn finished_issues(tracker: &Tracker, work: &[IssueRef]) -> Result<Vec<IssueRef>> {
    let host = &tracker.config.host;
    let mut by_repo: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
    for issue in work {
        if let Some((at, repo)) = issue.location()
            && at.eq_ignore_ascii_case(host)
        {
            by_repo.entry(repo).or_default().push(issue.number);
        }
    }
    let mut done = Vec::new();
    for (repo, numbers) in by_repo {
        let (found, _) = tracker.find_issues_in(repo, &numbers).await?;
        done.extend(
            work.iter()
                .filter(|i| i.location().is_some_and(|(_, r)| r == repo))
                .filter(|i| found.get(&i.number).is_some_and(|f| f.completed))
                .cloned(),
        );
    }
    Ok(done)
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
/// sub-issues, each with the marker of one of its steps to close that names it (see
/// [`made_for_step`]). Issues on another host than the tracker's are left as they are, and so
/// are those a run in this process works on (see [`WorkingIssues`]). Each closes only once its comment
/// is made, so one whose comment GitHub refused stays open, for the next try. Its own issue is
/// settled only when it was superseded whole (see [`Superseded::whole`]). Fails, closing
/// nothing, when the issues can't be read; a comment or a close GitHub refused is in
/// [`ClosedSteps::problems`].
pub async fn close_superseded(
    tracker: &Tracker,
    run: &Superseded,
    by: &DoneBy,
) -> Result<ClosedSteps> {
    // A run superseded in part with none of its step issues done with yet has nothing to close.
    if run.step_ids.is_empty() && run.steps.is_empty() && !run.whole() {
        return Ok(ClosedSteps::default());
    }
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
        if !issue.open
            || tracker
                .api
                .working()
                .step_in_use(&host, &issue.repo, issue.number)
            || !seen.insert(issue.id.clone())
        {
            continue;
        }
        comments.push(tracking_comment(
            &issue.id,
            &superseded_comment(run, step, by),
        ));
        closing.push(issue);
    }
    let to_settle = run_issue
        .as_ref()
        .filter(|i| run.whole() && i.open && made_by_a_run(i));
    let mut closed = ClosedSteps {
        run_issue: to_settle.map(|i| i.number),
        run_issue_reopen: to_settle.and_then(|i| i.last_reopen.clone()),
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
/// close once all their sub-issues are (see [`settle_tracker`]), unless a person reopens them
/// after `reopen`, the event that last reopened the issue before.
pub(super) fn keep_to_settle(
    store: &OpenRuns,
    config: &TrackerConfig,
    number: u64,
    reopen: Option<String>,
) -> Result<()> {
    store.update(config, |numbers, reopens| {
        let new = !numbers.contains(&number);
        if new {
            numbers.push(number);
        }
        let accepted = reopen.is_some() && reopens.get(&number) != reopen.as_ref();
        reopens.extend(reopen.map(|event| (number, event)));
        new || accepted
    })
}

/// Settles the issue `number` of a run `close_superseded` closed the step issues of, in
/// `tracker`'s repository (see [`ClosedSteps::run_issue`]): closed now if all its sub-issues are,
/// else kept among the profile's open run issues, settled later (see [`settle`]). `reopen` is
/// its [`ClosedSteps::run_issue_reopen`].
pub async fn settle_superseded(
    profile: &Profile,
    tracker: &Tracker,
    number: u64,
    reopen: Option<String>,
) -> Result<()> {
    let config = &tracker.config;
    let (store, _) = Slot::for_repo(profile, &config.repo, &config.host, Slot::Main)?;
    keep_to_settle(&store, config, number, reopen)?;
    let (_, reopens) = store.load(config)?;
    let mut tracker = tracker.clone();
    tracker.config.open_runs = vec![number];
    tracker.config.accepted_reopens = reopens;
    settle_tracker(&store, &mut tracker).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{Fake, FakeIssue, config, done, said_by_tracking};
    use crate::tracker::tracking::{start_planned, start_with, take_up_with};

    const PULL: &str = "https://github.com/acme/app/pull/9";

    thread_local! {
        /// How many times [`work_of`] read a run's work on this thread.
        pub(super) static WORK_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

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

    /// Runs plan `text` as run `id` in tracker `repo` (its store at `path`, its saved runs in
    /// `runs`), its steps ending in `states`, and saves its record, ended at `finished`.
    #[allow(clippy::too_many_arguments)]
    async fn run_to_end(
        fake: &Arc<Fake>,
        repo: &TrackerConfig,
        path: &Path,
        runs: &Path,
        id: &str,
        text: &str,
        states: &[(&str, StepState)],
        finished: u64,
    ) -> TrackedRun {
        let plan = Plan::parse(text).unwrap();
        let info = PlanInfo {
            runs: Some(runs.to_owned()),
            ..PlanInfo::default()
        };
        let store = Some(OpenRuns::Linked(path.to_owned()));
        let tracking = start_planned(fake.clone(), repo.clone(), &plan, id, "boss", store, &info)
            .await
            .unwrap();
        let states: BTreeMap<String, StepState> = states
            .iter()
            .map(|(step, state)| ((*step).to_owned(), state.clone()))
            .collect();
        for (step, state) in &states {
            tracking.update(step, state);
        }
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = id.into();
        let tracked = tracking.finish(&record).await;
        record.tracked = Some(tracked.clone());
        record.finished_unix = finished;
        record.save(runs).unwrap();
        tracked
    }

    /// Issue #2975: superseding goes issue by issue. Run r1 works on #10 (`track: #10`) and
    /// #20 (`invoices issue=#20`), and run r2, on an issue it made, on both too; both fail. A
    /// plan that finishes #10 closes as not planned r1's `layout` step issue, made for #10, but
    /// not r2's `check`, made for both of r2's issues, and neither run leaves Needs you: each
    /// says #10 is finished and #20 still to do. Once a later plan finishes #20 too, r2's step
    /// issue closes, both runs are superseded whole, and r2's own issue settles.
    #[tokio::test]
    async fn a_plan_that_finishes_one_of_a_failed_runs_issues_closes_only_that_issues_step_issues()
    {
        let open = |number: u64, title: &str| FakeIssue {
            number,
            title: title.into(),
            open: true,
            body: "To do.".into(),
            ..FakeIssue::default()
        };
        let fake = Fake::with(&[open(10, "The page layout"), open(20, "The invoices")]);
        // A repository of its own: claims are per process, and tests run at once.
        let repo = TrackerConfig {
            repo: "acme/perissue".into(),
            project: None,
            ..config()
        };
        let dir = tempfile::tempdir().unwrap();
        let (runs, path) = (dir.path().join("runs"), dir.path().join("tracker.json"));
        repo.save(&path).unwrap();
        let skipped = || StepState::Skipped {
            reason: "an earlier step did not succeed".into(),
        };

        let r1 = run_to_end(
            &fake,
            &repo,
            &path,
            &runs,
            "r1",
            "track: #10\nlayout @worker:app Lay out the page\n\
             invoices after layout @worker:app issue=#20 Fix the invoices",
            &[("layout", failed()), ("invoices", skipped())],
            100,
        )
        .await;
        let layout = r1.steps["layout"].number;
        let r2 = run_to_end(
            &fake,
            &repo,
            &path,
            &runs,
            "r2",
            "check @worker:app Find what breaks\n\
             page after check @worker:app issue=#10 Fix the page\n\
             bill after check @worker:app issue=#20 Fix the invoices",
            &[
                ("check", failed()),
                ("page", skipped()),
                ("bill", skipped()),
            ],
            110,
        )
        .await;
        let (check, r2_issue) = (r2.steps["check"].number, r2.issue.as_ref().unwrap().number);
        assert!(fake.open(layout) && fake.open(check) && fake.open(r2_issue));

        // Run r3 finishes #10: its fix step closes it, and its pull request merged.
        let r3 = run_to_end(
            &fake,
            &repo,
            &path,
            &runs,
            "r3",
            "fix @worker:app issue=#10 Fix the page\nship after fix pr @worker:app",
            &[("fix", done("worker", None)), ("ship", merged())],
            200,
        )
        .await;
        assert_eq!(
            r3.completed,
            Some(vec![issue(10), r3.steps["ship"].clone(), r3.issue.unwrap()])
        );
        assert!(!fake.open(10));
        let not_planned = || -> Vec<String> {
            fake.calls("closeIssue")
                .iter()
                .filter(|c| c["stateReason"] == "NOT_PLANNED")
                .map(|c| c["issueId"].as_str().unwrap_or_default().to_owned())
                .collect()
        };
        assert_eq!(not_planned(), [format!("I{layout}")]);
        assert!(!fake.open(layout));
        assert!(fake.open(20) && fake.open(check) && fake.open(r2_issue));
        let found = superseded_by(&runs);
        assert_eq!(found.keys().collect::<Vec<_>>(), ["r1", "r2"]);
        for run in ["r1", "r2"] {
            assert_eq!(found[run].by.run, "r3", "{run}");
            assert_eq!(found[run].issues, [issue(10)], "{run}");
            assert_eq!(found[run].left, [issue(20)], "{run}");
        }

        // Run r4 finishes #20 too: r2's step issue closes, and r2's issue with it.
        let r4 = run_to_end(
            &fake,
            &repo,
            &path,
            &runs,
            "r4",
            "bill @worker:app issue=#20 Fix the invoices\nmerge after bill pr @worker:app",
            &[("bill", done("worker", None)), ("merge", merged())],
            300,
        )
        .await;
        assert_eq!(
            r4.completed,
            Some(vec![
                issue(20),
                r4.steps["merge"].clone(),
                r4.issue.unwrap()
            ])
        );
        assert_eq!(not_planned(), [format!("I{layout}"), format!("I{check}")]);
        assert!(!fake.open(check) && !fake.open(r2_issue));
        let found = superseded_by(&runs);
        for run in ["r1", "r2"] {
            assert_eq!(found[run].by.run, "r4", "{run}");
            // r4 finished #20; r3, another plan, finished #10.
            assert_eq!(found[run].issues, [issue(20)], "{run}");
            assert_eq!(found[run].others, [issue(10)], "{run}");
            assert!(found[run].left.is_empty(), "{run}");
        }
    }

    /// Issue #2975: a plan that passes with its pull request merged but leaves its issue open
    /// finished nothing, so it supersedes nothing: the step issue a failed run on the same
    /// issue left open stays open, and that run still needs its owner.
    #[tokio::test]
    async fn a_plan_that_passes_but_leaves_its_issue_open_supersedes_nothing() {
        let fake = Fake::with(&[FakeIssue {
            number: 30,
            title: "The settings page".into(),
            open: true,
            body: "Several parts.".into(),
            ..FakeIssue::default()
        }]);
        // A repository of its own: claims are per process, and tests run at once.
        let repo = TrackerConfig {
            repo: "acme/partial".into(),
            project: None,
            ..config()
        };
        let dir = tempfile::tempdir().unwrap();
        let (runs, path) = (dir.path().join("runs"), dir.path().join("tracker.json"));
        repo.save(&path).unwrap();

        let r1 = run_to_end(
            &fake,
            &repo,
            &path,
            &runs,
            "r1",
            "track: #30\nform @worker:app Build the settings form",
            &[("form", failed())],
            100,
        )
        .await;
        let form = r1.steps["form"].number;

        // Run r2 does one part of #30, which a person named, so it stays open.
        let r2 = run_to_end(
            &fake,
            &repo,
            &path,
            &runs,
            "r2",
            "track: #30\nsave @worker:app Save the settings\nship after save pr @worker:app",
            &[("save", done("worker", None)), ("ship", merged())],
            200,
        )
        .await;
        assert_eq!(
            r2.completed,
            Some(vec![r2.steps["save"].clone(), r2.steps["ship"].clone()])
        );
        assert!(fake.open(30));
        assert!(fake.open(form));
        let closed = fake.calls("closeIssue");
        assert!(
            closed.iter().all(|c| c["stateReason"] != "NOT_PLANNED"),
            "{closed:?}"
        );
        assert!(superseded_by(&runs).is_empty());
    }

    /// A plan named with `track: #N` on the issue a failed run made passes with its pull request
    /// merged: it closes that issue as completed as it ends, so it finished it, and closes as
    /// not planned the step issue the failed run left open under it, which would keep the issue
    /// open. The failed run leaves Needs you, superseded by it.
    #[tokio::test]
    async fn a_plan_on_the_issue_a_failed_run_made_finishes_that_issue_as_it_closes_it() {
        let fake = Fake::with(&[]);
        // A repository of its own: claims are per process, and tests run at once.
        let repo = TrackerConfig {
            repo: "acme/takeover".into(),
            project: None,
            ..config()
        };
        let dir = tempfile::tempdir().unwrap();
        let (runs, path) = (dir.path().join("runs"), dir.path().join("tracker.json"));
        repo.save(&path).unwrap();

        let r1 = run_to_end(
            &fake,
            &repo,
            &path,
            &runs,
            "r1",
            "check @worker:app Find what breaks",
            &[("check", failed())],
            100,
        )
        .await;
        let (check, own) = (r1.steps["check"].number, r1.issue.clone().unwrap());
        assert!(fake.open(check) && fake.open(own.number));

        let r2 = run_to_end(
            &fake,
            &repo,
            &path,
            &runs,
            "r2",
            &format!(
                "track: #{}\nfix @worker:app Fix it\nship after fix pr @worker:app",
                own.number
            ),
            &[("fix", done("worker", None)), ("ship", merged())],
            200,
        )
        .await;
        assert_eq!(
            r2.completed,
            Some(vec![
                r2.steps["fix"].clone(),
                r2.steps["ship"].clone(),
                own.clone(),
            ])
        );
        let closed = fake.calls("closeIssue");
        let reason = |id: String| {
            closed
                .iter()
                .find(|c| c["issueId"] == id.as_str())
                .map(|c| c["stateReason"].clone())
        };
        assert_eq!(reason(format!("I{check}")), Some(json!("NOT_PLANNED")));
        assert_eq!(reason(format!("I{}", own.number)), Some(json!("COMPLETED")));
        assert!(!fake.open(check) && !fake.open(own.number));
        let found = superseded_by(&runs);
        assert_eq!(found["r1"].by.run, "r2");
        assert_eq!(found["r1"].issues, [own]);
        assert!(found["r1"].left.is_empty());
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
        keep_to_settle(&store, &repo, 11, None).unwrap();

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
        // A plan that passed finished its work issue.
        let finished = |work: u64, own: u64| TrackedRun {
            completed: Some(vec![issue(work)]),
            ..on(work, own)
        };
        save(runs, "r1", text, &broke, on(10, 11), None, 1);
        save(runs, "r2", text, &broke, on(10, 12), None, 2);
        save(runs, "r3", text, &broke, on(10, 12), Some("r2"), 3);
        save(runs, "r4", text, &fixed, finished(10, 12), Some("r3"), 6);
        save(runs, "r5", text, &fixed, finished(10, 13), None, 5);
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
                done: vec![issue(10)],
            }
        );
        let superseded = superseded_runs(runs, &by);
        assert_eq!(superseded.len(), 1, "{superseded:?}");
        assert_eq!(superseded[0].run, "r1");
        assert_eq!(superseded[0].issue, Some(issue(11)));
        // The work issue is the plan's to close, not one of r1's step issues.
        assert!(superseded[0].steps.is_empty());
        assert_eq!(superseded[0].step_ids, ["ship"]);
        assert!(superseded[0].whole());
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

    /// Issue #2975: a plan that passed, saved before #2975 without what it finished, counts as
    /// having finished every issue of its work, as the tracker took it then: the failed run it
    /// superseded stays out of Needs you after the upgrade. One saved since, which finished
    /// nothing, supersedes nothing.
    #[test]
    fn a_plan_saved_before_issue_by_issue_superseding_still_supersedes_its_failed_runs() {
        let dir = tempfile::tempdir().unwrap();
        let runs = dir.path();
        let text = "fix @worker:app issue=#10 Fix it\nship after fix pr @worker:app";
        let broke = BTreeMap::from([("fix".to_owned(), failed())]);
        let fixed = BTreeMap::from([
            ("fix".to_owned(), done("worker", None)),
            ("ship".to_owned(), merged()),
        ]);
        let on = |work: u64, own: u64, completed: Option<Vec<IssueRef>>| TrackedRun {
            repo: Some("acme/app".into()),
            issue: Some(issue(own)),
            steps: BTreeMap::from([("fix".to_owned(), issue(work))]),
            completed,
            ..TrackedRun::default()
        };
        save(runs, "r1", text, &broke, on(10, 11, None), None, 1);
        save(runs, "r2", text, &fixed, on(10, 12, None), None, 2);
        save(runs, "r3", text, &broke, on(20, 13, None), None, 3);
        save(
            runs,
            "r4",
            text,
            &fixed,
            on(20, 14, Some(Vec::new())),
            None,
            4,
        );

        let found = superseded_by(runs);
        assert_eq!(found.keys().collect::<Vec<_>>(), ["r1"]);
        assert_eq!(found["r1"].by.run, "r2");
        assert_eq!(found["r1"].issues, [issue(10)]);
        assert!(found["r1"].left.is_empty());
    }

    /// Issue #4182: an issue found finished once its run ended, as Fix main first finds one, is
    /// kept with when, once; the runs that plan superseded are superseded from then.
    #[test]
    fn an_issue_finished_after_its_run_ended_is_kept_with_when() {
        let dir = tempfile::tempdir().unwrap();
        let runs = dir.path();
        let text = "fix @worker:app issue=#10 Fix it\nship after fix pr @worker:app";
        let broke = BTreeMap::from([("fix".to_owned(), failed())]);
        let fixed = BTreeMap::from([
            ("fix".to_owned(), done("worker", None)),
            ("ship".to_owned(), merged()),
        ]);
        let on = |own: u64, completed: Option<Vec<IssueRef>>| TrackedRun {
            repo: Some("acme/app".into()),
            issue: Some(issue(own)),
            steps: BTreeMap::from([("fix".to_owned(), issue(10))]),
            completed,
            ..TrackedRun::default()
        };
        save(runs, "r1", text, &broke, on(11, None), None, 1);
        save(runs, "r2", text, &fixed, on(12, Some(Vec::new())), None, 2);
        assert!(superseded_by(runs).is_empty());

        let before = crate::runs::unix_now();
        keep_finished(runs, "r2", &issue(10)).unwrap();
        let late = || {
            let tracked = RunRecord::load(runs, "r2").unwrap().tracked.unwrap();
            tracked.completed_late
        };
        let kept = late();
        let at = kept[&issue(10).url];
        assert!(at >= before, "{kept:?}");
        assert_eq!(superseded_by(runs)["r1"].at, Some(at));
        keep_finished(runs, "r2", &issue(10)).unwrap();
        assert_eq!(late(), kept);
    }

    /// A plan that passed without merging a pull request didn't do its issues' work as the
    /// tracker takes it (see [`DoneBy::of`]), saved before #2975 or not: it finishes none of
    /// the issues of a failed run, which stays in Needs you with those still to do.
    #[test]
    fn a_plan_that_passed_without_merging_a_pull_request_finishes_no_issue() {
        let dir = tempfile::tempdir().unwrap();
        let runs = dir.path();
        let tracked =
            |own: u64, steps: &[(&str, u64)], completed: Option<Vec<IssueRef>>| TrackedRun {
                repo: Some("acme/app".into()),
                issue: Some(issue(own)),
                steps: steps
                    .iter()
                    .map(|(step, n)| ((*step).to_owned(), issue(*n)))
                    .collect(),
                completed,
                ..TrackedRun::default()
            };
        let both = "a @worker:app issue=#10 Do A\nb @worker:app issue=#20 Do B";
        let broke = BTreeMap::from([("a".to_owned(), failed())]);
        let on_both = tracked(11, &[("a", 10), ("b", 20)], None);
        save(runs, "r1", both, &broke, on_both, None, 1);
        let one = "b @worker:app issue=#20 Do B";
        let did = BTreeMap::from([("b".to_owned(), done("worker", None))]);
        save(
            runs,
            "r2",
            one,
            &did,
            tracked(12, &[("b", 20)], None),
            None,
            2,
        );
        let fix = "a @worker:app issue=#10 Do A\nship after a pr @worker:app";
        let fixed = BTreeMap::from([
            ("a".to_owned(), done("worker", None)),
            ("ship".to_owned(), merged()),
        ]);
        let finished = tracked(13, &[("a", 10)], Some(vec![issue(10)]));
        save(runs, "r3", fix, &fixed, finished, None, 3);

        let found = superseded_by(runs);
        assert_eq!(found.keys().collect::<Vec<_>>(), ["r1"]);
        assert_eq!(found["r1"].by.run, "r3");
        assert_eq!(found["r1"].issues, [issue(10)]);
        assert_eq!(found["r1"].left, [issue(20)]);
    }

    /// The run lists' rebuild and a plan's superseding read each saved run's work from its plan
    /// once a pass, not once for each plan that passed: with 150 issues, each with a failed run
    /// and a plan saved before #2975 that did its work, naming the plans that superseded them
    /// reads each run's work about once, and a plan's own pass reads only the runs on its issue.
    #[test]
    fn superseding_reads_each_saved_runs_work_once_a_pass() {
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
        let issues = 150;
        for k in 0..issues {
            let (work, at) = (100 + k, 2 * k);
            save(
                runs,
                &format!("f{k:03}"),
                text,
                &broke,
                on(work, 1000 + k),
                None,
                at + 1,
            );
            save(
                runs,
                &format!("p{k:03}"),
                text,
                &fixed,
                on(work, 2000 + k),
                None,
                at + 2,
            );
        }

        WORK_READ.with(|n| n.set(0));
        let found = superseded_by(runs);
        let read = WORK_READ.with(std::cell::Cell::get);
        assert_eq!(found.len(), issues as usize);
        assert_eq!(found["f007"].by.run, "p007");
        assert_eq!(found["f007"].issues, [issue(107)]);
        assert!(read <= 4 * issues as usize, "{read} reads");

        let by = DoneBy::of(&RunRecord::load(runs, "p007").unwrap()).unwrap();
        WORK_READ.with(|n| n.set(0));
        let superseded = superseded_runs(runs, &by);
        let read = WORK_READ.with(std::cell::Cell::get);
        assert_eq!(superseded.len(), 1, "{superseded:?}");
        assert_eq!(superseded[0].run, "f007");
        assert!(read <= 2, "{read} reads");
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
            done: vec![issue(10)],
            left: Vec::new(),
        };
        let by = DoneBy {
            run: "r2".into(),
            plan: Some(5),
            resumes: None,
            pulls: vec![(9, PULL.to_owned())],
            finished: None,
            done: vec![issue(10)],
        };
        let key = ("github.com".to_owned(), "acme/app".to_owned(), busy);
        fake.working.steps().insert(key.clone(), 1);
        let closed = close_superseded(&tracker, &run, &by).await;
        fake.working.steps().remove(&key);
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
            done: vec![issue(10)],
            left: Vec::new(),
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
