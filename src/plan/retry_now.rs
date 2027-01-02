//! Trying a failed step again now, while its run goes on (#2962). A step its timeout cancelled
//! after it made progress runs again in place, from the work its member kept, with twice the
//! timeout its last attempt had: the steps skipped behind it wait again and start as usual
//! once it is done. Only this takes back skipped steps. What a run needs for it, the work each
//! timeout cut short and each step tried again so, is kept with the run's checkpoint, so it
//! outlives a restart of the boss.
//!
//! A run that resumes a stopped one goes on from that work too (#4837): the stopped run's record
//! keeps it, and the resumed run starts with its steps as if tried again now (see
//! [`Retries::go_on`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use super::fan_in::BuiltOn;
use super::left_work::{KeptPatch, Left, MAY_LACK_EARLIER};
use super::step_clock::TimedOut;
use super::{Plan, Step, StepState, timeout_text};
use crate::protocol::Progress;

/// What a step's attempt did before its timeout cancelled it, as its member last reported.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CutWork {
    /// The member that ran it, which keeps its unfinished work on its task's branch.
    pub peer: String,
    /// Its task's id there: the branch holding that work is named after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<u64>,
    /// The edits its model made.
    #[serde(default)]
    pub edits: u64,
    /// The files those edits changed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// The timeout that cut it short, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_at: Option<u64>,
    /// The folder it worked in, whose repository has that branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<String>,
    /// The patch of that work its member handed on when it stopped, to go on from it on another
    /// member (#4837).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<KeptPatch>,
    /// Why it handed on none, if that is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_patch: Option<String>,
    /// Its member said it committed none of it: nothing was left, or the commit was refused.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub none_kept: bool,
    /// None is kept as it undid all of the unfinished work it was given: nothing goes on from
    /// that any more, nor from this.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub undone: bool,
    /// The versions of the earlier steps' work it was built on (see [`BuiltOn`]): once one of
    /// them was done again, nothing goes on from it. None if it was built on none, or by a run
    /// of an earlier release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<BuiltOn>,
    /// The work kept of attempts before it that it may not hold, oldest first, as its member
    /// was only told their branches: those are still needed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub beside: Vec<CutWork>,
}

impl CutWork {
    /// Whether it made progress: work its member kept, as its reports or its answer to the stop
    /// say.
    pub fn progressed(&self) -> bool {
        self.edits > 0
            || !self.files.is_empty()
            || self.patch.is_some()
            || self.no_patch.is_some()
            || self.undone
    }

    /// Whether it was built on other versions of earlier steps' work than `from`.
    fn outdated(&self, from: &BuiltOn) -> bool {
        self.input.as_ref().is_some_and(|input| input != from)
    }

    /// Why `step`, which starts from `from` now, doesn't go on from it.
    fn why_outdated(&self, step: &Step, from: &BuiltOn) -> String {
        let version = |id: &String| self.input.as_ref().and_then(|input| input.get(id));
        match step.apply.iter().find(|id| version(id) != from.get(*id)) {
            Some(id) => format!("step {id}, whose work it builds on, was done again since"),
            None => "the work it builds on was done again since".to_owned(),
        }
    }

    /// What later work that may not hold this keeps beside it: this, and what is beside this.
    fn set_aside(&self) -> Vec<CutWork> {
        let mut works = self.beside.clone();
        if self.progressed() && !self.none_kept {
            works.push(Self {
                beside: Vec::new(),
                ..self.clone()
            });
        }
        works
    }

    /// This work and where it is, as [`GoesOn::kept`] says it.
    pub(super) fn kept(&self) -> String {
        kept_on(self.edits, &self.peer)
    }

    /// The branch that has it, as a task's prompt names it.
    fn branch(&self) -> String {
        match self.task_id {
            Some(task) => format!("a branch whose name ends with /{task}-<stamp> (p2p/…/{task}-…)"),
            None => "its task's branch".to_owned(),
        }
    }
}

fn kept_on(edits: u64, member: &str) -> String {
    match edits {
        0 => format!("the work kept on {member}"),
        1 => format!("1 edit kept on {member}"),
        edits => format!("{edits} edits kept on {member}"),
    }
}

/// How a step of a resumed run goes on from the work an earlier attempt left (see [`GoesOn`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
    /// On the member that kept the work, from its branch there.
    Member,
    /// On another member, given the work as a patch.
    Patch,
    /// It starts over, without that work.
    Over,
}

/// What a step of a resumed run goes on from (#4837): the work its timeout cut short in an
/// earlier attempt. A step without kept work has none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoesOn {
    /// The edits that attempt made.
    pub edits: u64,
    /// The member that kept them.
    pub member: String,
    pub how: How,
    /// Why it starts over, though there is kept work.
    #[serde(default)]
    pub reason: Option<String>,
    /// It starts over only because the member that kept the work is away: it goes on from it
    /// after all if that member is back and takes it as it starts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unless_back: bool,
    /// In a resume's preview: it starts over because of where it would run now, so it may go on
    /// from that work if it is sent to another place.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub elsewhere: bool,
}

impl GoesOn {
    fn of(work: &CutWork, how: How, reason: Option<String>) -> Self {
        Self {
            edits: work.edits,
            member: work.peer.clone(),
            how,
            reason,
            unless_back: false,
            elsewhere: false,
        }
    }

    /// The kept work and where it is: "87 edits kept on belton-devbox".
    pub fn kept(&self) -> String {
        kept_on(self.edits, &self.member)
    }

    /// What its card and result say of it.
    pub fn text(&self) -> String {
        let kept = self.kept();
        match (self.how, &self.reason) {
            (How::Member, _) => format!("goes on from {kept}"),
            (How::Patch, _) => format!("goes on from {kept}, given to it as a patch"),
            (How::Over, Some(why)) => format!("starts over without {kept}: {why}"),
            (How::Over, None) => format!("starts over without {kept}"),
        }
    }
}

/// A step tried again now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retried {
    /// The timeout that cancelled its last attempt, in seconds.
    pub cut_at: u64,
    /// The timeout it runs with now, in seconds: twice that, at most 7 days.
    pub timeout: u64,
    /// What that attempt did, which it goes on from.
    pub work: CutWork,
    /// The member it was sent to is another than the one that kept that work, and is given its
    /// patch (#4837).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub as_patch: bool,
    /// What it was sent with holds that work, so what it makes does too. Otherwise its prompt
    /// only names the branch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub given: bool,
    /// Why the member it was sent to, another than the one that kept that work, isn't given its
    /// patch (#4923).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_given: Option<String>,
    /// The steps skipped behind it that wait again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub taken_back: Vec<String>,
}

/// What a run keeps for trying its failed steps again now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retries {
    /// What each step its timeout cancelled did in its last attempt, by step.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cut: BTreeMap<String, CutWork>,
    /// The steps tried again now, by step.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub retried: BTreeMap<String, Retried>,
    /// In a run that resumes another, what each step with kept work goes on from, by step
    /// (#4837). Runs kept by earlier releases don't say.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub goes_on: BTreeMap<String, GoesOn>,
    /// What each step tried again more than once did in the attempts before the one `retried`
    /// has, and in those since that added nothing to the kept work, oldest first: their branches
    /// are told from it (see [`crate::branch_needs`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub earlier: BTreeMap<String, Vec<CutWork>>,
}

impl Retries {
    pub fn is_empty(&self) -> bool {
        self.cut.is_empty()
            && self.retried.is_empty()
            && self.goes_on.is_empty()
            && self.earlier.is_empty()
    }

    /// The newest work kept of step `id`: what its last attempt did before its timeout cut it
    /// short, or, if that did nothing, what that attempt went on from.
    pub fn kept(&self, id: &str) -> Option<&CutWork> {
        let went_on_from = self.retried.get(id).map(|retried| &retried.work);
        [self.cut.get(id), went_on_from]
            .into_iter()
            .flatten()
            .find(|work| work.progressed())
    }

    /// `step`, of a run that resumes another, goes on from `work` on the member that kept it, as
    /// one tried again now does, with the timeout the resume gives it.
    pub(crate) fn go_on(&mut self, step: &Step, work: CutWork) {
        self.go_on_as(step, work, How::Member, None);
    }

    /// `step`, of a run that resumes another, goes on from `work` on another member than the
    /// one that kept it, which is given its patch.
    pub(crate) fn take_up(&mut self, step: &Step, work: CutWork) {
        self.go_on_as(step, work, How::Patch, None);
    }

    /// `step`, of a run that resumes another, starts over because of `reason`, as the member that
    /// kept `work` is away, unless that member is back and takes it as it starts: it then goes on
    /// from that work (see [`RunRetries::placed`]).
    pub(crate) fn start_over_unless_back(&mut self, step: &Step, work: CutWork, reason: String) {
        self.go_on_as(step, work, How::Over, Some(reason));
        if let Some(goes_on) = self.goes_on.get_mut(&step.id) {
            goes_on.unless_back = true;
        }
    }

    fn go_on_as(&mut self, step: &Step, work: CutWork, how: How, reason: Option<String>) {
        let given = step
            .timeout
            .or_else(|| super::fan_in::default_timeout(step))
            .or(work.cut_at)
            .unwrap_or_default();
        self.goes_on
            .insert(step.id.clone(), GoesOn::of(&work, how, reason));
        let retried = Retried {
            cut_at: work.cut_at.unwrap_or(given),
            timeout: given,
            work,
            as_patch: false,
            given: false,
            not_given: None,
            taken_back: Vec::new(),
        };
        self.retried.insert(step.id.clone(), retried);
    }

    /// Step `id`, of a run that resumes another, starts over because of `reason`, though `work`
    /// was kept. That stays its newest work until an attempt leaves other work.
    pub(crate) fn start_over(&mut self, id: &str, work: CutWork, reason: String) {
        self.drop_kept(id, &work, reason);
        self.cut.insert(id.to_owned(), work);
    }

    /// Step `id`, of a run that resumes another, starts over because of `reason`, and nothing
    /// goes on from `work` any more.
    pub(crate) fn drop_kept(&mut self, id: &str, work: &CutWork, reason: String) {
        self.retried.remove(id);
        let over = GoesOn::of(work, How::Over, Some(reason));
        self.goes_on.insert(id.to_owned(), over);
    }

    /// Whether the member step `id` runs on is given the work it goes on from as a patch.
    pub(crate) fn as_patch(&self, id: &str) -> bool {
        match self.goes_on.get(id) {
            Some(goes_on) => goes_on.how == How::Patch,
            None => self.retried.get(id).is_some_and(|retried| retried.as_patch),
        }
    }

    /// The work each timeout cut short, by step, a step's oldest first: what is kept beside newer
    /// work comes before that.
    pub(crate) fn cuts(&self) -> impl Iterator<Item = (&str, &CutWork)> {
        let earlier = self
            .earlier
            .iter()
            .flat_map(|(step, works)| works.iter().map(move |work| (step.as_str(), work)));
        let retried = self
            .retried
            .iter()
            .map(|(step, r)| (step.as_str(), &r.work));
        let cut = self.cut.iter().map(|(step, work)| (step.as_str(), work));
        earlier
            .chain(retried)
            .chain(cut)
            .flat_map(|(step, work)| work.beside.iter().chain([work]).map(move |w| (step, w)))
    }

    /// Whether `step`, of a run that resumes another and starts it from `from`, starts over, as
    /// `work` was built on other versions of earlier steps' work: it then does as when it is sent
    /// (see [`Self::drop_outdated`]), and says so already before that.
    pub(crate) fn over_if_outdated(&mut self, step: &Step, work: &CutWork, from: &BuiltOn) -> bool {
        let outdated = work.outdated(from);
        if outdated {
            self.go_on(step, work.clone());
            self.drop_outdated(step, from);
        }
        outdated
    }

    /// Nothing goes on any more from the work kept of `step` that was built on other versions of
    /// earlier steps' work than `from`, what the step starts from now: it starts over, and says
    /// why. That work's branch is needed until the step passes, as before.
    fn drop_outdated(&mut self, step: &Step, from: &BuiltOn) {
        let id = &step.id;
        let mut dropped = Vec::new();
        if let Some(retried) = self.retried.get_mut(id)
            && retried.work.outdated(from)
        {
            // The step stays one tried again: its timeout goes by that.
            let work = std::mem::take(&mut retried.work);
            (retried.as_patch, retried.given) = (false, false);
            retried.not_given = None;
            let over = GoesOn::of(&work, How::Over, Some(work.why_outdated(step, from)));
            self.goes_on.insert(id.clone(), over);
            dropped.push(work);
        }
        if self.cut.get(id).is_some_and(|work| work.outdated(from)) {
            dropped.extend(self.cut.remove(id));
        }
        if !dropped.is_empty() {
            self.earlier.entry(id.clone()).or_default().extend(dropped);
        }
    }
}

/// Why a step can't be tried again now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotEligible {
    /// It didn't fail because its timeout cancelled it.
    NotTimedOut,
    /// Its timeout cancelled it before it made any progress, or its member kept none of its work:
    /// there is no work to go on from.
    NoProgress,
    /// Its run already ended: resume the run instead.
    RunEnded,
}

impl std::fmt::Display for NotEligible {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotTimedOut => {
                "it didn't time out: only a step its timeout cancelled can be tried again now"
            }
            Self::NoProgress => {
                "it made no progress before its timeout cancelled it, or its member kept none of \
                 it: there is no kept work to go on from"
            }
            Self::RunEnded => "its run already ended: resume the run instead",
        })
    }
}

impl std::error::Error for NotEligible {}

/// Whether step `id` of `plan`, in a run still going whose steps are in `states` and that kept
/// `retries`, can be tried again now: the timeout that cancelled it if so, else why not. Only a
/// step that failed because its timeout cancelled it after it made progress, which its member
/// kept, can; an availability step never can.
pub fn eligible(
    plan: &Plan,
    states: &BTreeMap<String, StepState>,
    retries: &Retries,
    id: &str,
) -> Result<TimedOut, NotEligible> {
    let step = plan.steps.iter().find(|step| step.id == id);
    let timed_out = match (step, states.get(id)) {
        (Some(step), Some(StepState::Failed { error, .. })) if step.availability.is_none() => {
            TimedOut::of_error(error)
        }
        _ => None,
    };
    let timed_out = timed_out.ok_or(NotEligible::NotTimedOut)?;
    match retries.kept(id) {
        Some(work) if !work.none_kept => Ok(timed_out),
        _ => Err(NotEligible::NoProgress),
    }
}

/// The steps of `plan` skipped behind step `id`, directly or through others, that wait again
/// once `id` does: each that waits for no other step that failed, was skipped or cancelled.
pub(super) fn taken_back(
    plan: &Plan,
    states: &BTreeMap<String, StepState>,
    id: &str,
) -> Vec<String> {
    let mut open: BTreeSet<&str> = BTreeSet::from([id]);
    let mut taken = Vec::new();
    loop {
        let before = taken.len();
        for step in &plan.steps {
            if open.contains(step.id.as_str())
                || !matches!(states.get(&step.id), Some(StepState::Skipped { .. }))
            {
                continue;
            }
            let behind = step.after.iter().any(|dep| open.contains(dep.as_str()));
            let blocked = step.after.iter().any(|dep| {
                !open.contains(dep.as_str())
                    && matches!(
                        states.get(dep),
                        Some(
                            StepState::Failed { .. }
                                | StepState::Skipped { .. }
                                | StepState::Cancelled { .. }
                        )
                    )
            });
            if behind && !blocked {
                open.insert(&step.id);
                taken.push(step.id.clone());
            }
        }
        if taken.len() == before {
            return taken;
        }
    }
}

/// Tries step `id` again now in `states`, if it is eligible (see [`eligible`]): it and the
/// steps skipped behind it wait again. What it is tried again with.
pub(crate) fn retry(
    plan: &Plan,
    states: &mut BTreeMap<String, StepState>,
    retries: &Retries,
    id: &str,
) -> Result<Retried, NotEligible> {
    let timed_out = eligible(plan, states, retries, id)?;
    let taken_back = taken_back(plan, states, id);
    for step in std::iter::once(id).chain(taken_back.iter().map(String::as_str)) {
        states.insert(step.to_owned(), StepState::Waiting);
    }
    let work = retries.kept(id).cloned().unwrap_or_default();
    Ok(Retried {
        cut_at: work.cut_at.unwrap_or(timed_out.timeout),
        timeout: timed_out.doubled(),
        work,
        as_patch: false,
        given: false,
        not_given: None,
        taken_back,
    })
}

impl Retried {
    /// What its card and result say of it.
    pub(super) fn note(&self) -> String {
        format!(
            "tried again now with timeout={}: its timeout={} cut it short{}{}",
            timeout_text(self.timeout),
            timeout_text(self.cut_at),
            self.after_edits(),
            self.without()
        )
    }

    /// The kept work the member it was sent to isn't given, and why.
    fn without(&self) -> String {
        let Some(why) = &self.not_given else {
            return String::new();
        };
        let mut text = format!("; it isn't given {}: {why}", self.work.kept());
        if why == MAY_LACK_EARLIER && !self.work.beside.is_empty() {
            let earlier: Vec<String> = self.work.beside.iter().map(CutWork::kept).collect();
            text.push_str(&format!(" ({})", earlier.join(", ")));
        }
        text
    }

    /// The edits the attempt cut short made, if its member reported any.
    fn after_edits(&self) -> String {
        match self.work.edits {
            0 => String::new(),
            1 => " after 1 edit".to_owned(),
            edits => format!(" after {edits} edits"),
        }
    }

    /// What its task's prompt says of the attempt cut short, to go on from its work.
    pub(super) fn prompt(&self) -> String {
        let branch = self.work.branch();
        let files = if self.work.files.is_empty() {
            String::new()
        } else {
            format!(" It changed {}.", self.work.files.join(", "))
        };
        let mut facts = format!(
            "An earlier attempt at this step, on {}, was cancelled by its timeout={}{}.{files} {} \
             kept that unfinished work, committed on {branch} in this repository (its commit's \
             subject ends with \"(unfinished)\").",
            self.work.peer,
            timeout_text(self.cut_at),
            self.after_edits(),
            self.work.peer,
        );
        for work in &self.work.beside {
            facts.push_str(&format!(
                " That work may lack what an attempt before it left: {} kept that on {}.",
                work.peer,
                work.branch()
            ));
        }
        let go_on = if self.given {
            "That work should be in your workspace already, uncommitted: go on from it rather than \
             start over. If it isn't there, bring in the changes of that branch first."
        } else {
            "If that branch is here, bring its changes into your workspace and go on from them \
             rather than start over; else do the task."
        };
        let beside = if self.work.beside.is_empty() {
            ""
        } else {
            " Bring in what it lacks from the branches of the attempts before it too, if they are \
             here."
        };
        format!(
            "{}\n{go_on}{beside} You have timeout={} this time.",
            crate::boundary::wrap("the attempt its timeout cut short", &facts),
            timeout_text(self.timeout)
        )
    }
}

type KeepRetries = Arc<dyn Fn(&Retries, &[String]) + Send + Sync>;

/// What came of an ask to try a step again now: what it is tried again with, once that is
/// kept, or why not.
type Outcome = Result<Retried, NotEligible>;

/// A step asked to be tried again now, with where its run answers.
pub(super) type Asked = (String, Answer);

/// How long a run may take to take an ask before the ask's log line says what the run was
/// doing meanwhile (#4431).
const SLOW_TAKE: Duration = Duration::from_secs(10);

/// What a run is doing, for the log line of an ask it takes late (#4431).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Doing {
    what: &'static str,
    /// The step it does it for, if one.
    step: Option<String>,
}

impl std::fmt::Display for Doing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.step {
            Some(step) => write!(f, "{} step {step}", self.what),
            None => f.write_str(self.what),
        }
    }
}

/// An ask to try a step again now.
struct Ask {
    came: SystemTime,
    since: Instant,
    /// How long its run did each thing while the ask waited to be taken.
    waited: Vec<(Doing, Duration)>,
    /// What its run did the longest meanwhile, once taken, if that took it long.
    held: Option<String>,
    answer: tokio::sync::oneshot::Sender<Outcome>,
}

impl Ask {
    /// Its run did `doing` from `from` until `now`.
    fn waited_for(&mut self, doing: &Doing, from: Instant, now: Instant) {
        let time = now.saturating_duration_since(from.max(self.since));
        match self.waited.iter_mut().find(|(did, _)| did == doing) {
            Some((_, total)) => *total += time,
            None => self.waited.push((doing.clone(), time)),
        }
    }

    /// Its run takes it at `now`: keeps what held the run if that took longer than `slow`.
    fn taken(&mut self, now: Instant, slow: Duration) {
        if now.saturating_duration_since(self.since) > slow {
            let longest = self.waited.iter().max_by_key(|(_, time)| *time);
            self.held = longest.map(|(did, time)| format!("{did} for {}s", time.as_secs()));
        }
    }
}

/// A step asked to be tried again now, until its run answers. Each ask for it meanwhile joins
/// it, so its run tries it again once.
struct Waiting {
    run: String,
    step: String,
    /// When its run took it.
    taken: Option<SystemTime>,
    /// Each ask for it. One whose request ended stays.
    asks: Vec<Ask>,
}

/// Where a run answers the asks for a step it took. Dropped unanswered, they are refused: its
/// run ended.
#[derive(Debug)]
pub(super) struct Answer {
    retries: RunRetries,
    step: Option<String>,
}

impl Answer {
    /// Answers with `outcome`: true when a request still waited for it.
    pub(super) fn send(mut self, outcome: Outcome) -> bool {
        self.answer(outcome)
    }

    fn answer(&mut self, outcome: Outcome) -> bool {
        let Some(step) = self.step.take() else {
            return false;
        };
        let waiting = {
            let mut asks = self.retries.asks.lock().unwrap();
            asks.as_mut().and_then(|asks| {
                let at = asks.iter().position(|waiting| waiting.step == step)?;
                Some(asks.remove(at))
            })
        };
        waiting.is_some_and(|waiting| self.retries.settle(waiting, &outcome))
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        self.answer(Err(NotEligible::RunEnded));
    }
}

/// The boss's log line of an ask to try step `step` of run `run` again now, which came at
/// `came`, which the run took at `taken`, if it did, and which was answered with `answer`. The
/// names are as the request gave them, so they are escaped to stay on the line.
fn log_line(
    run: &str,
    step: &str,
    came: SystemTime,
    taken: Option<SystemTime>,
    answer: &str,
) -> String {
    let time = |at: SystemTime| {
        chrono::DateTime::<chrono::Local>::from(at).format("%Y-%m-%d %H:%M:%S%.3f")
    };
    let taken = match taken {
        Some(at) => format!("taken {}", time(at)),
        None => "never taken".to_owned(),
    };
    format!(
        "try again now, run {} step {}: asked {}, {taken}, answer: {answer}",
        run.escape_debug(),
        step.escape_debug(),
        time(came)
    )
}

/// What [`log_line`] says the answer was.
fn answer_text(outcome: &Outcome) -> String {
    match outcome {
        Ok(retried) => format!("tried again with timeout={}", timeout_text(retried.timeout)),
        Err(why) => format!("refused: {why}"),
    }
}

/// The boss's log line of an ask refused with `why`, which the run never took.
pub(crate) fn refused_line(
    run: &str,
    step: &str,
    came: SystemTime,
    why: &dyn std::fmt::Display,
) -> String {
    log_line(run, step, came, None, &format!("refused: {why}"))
}

/// A plan run's [`Retries`]: its owner asks to try a step again now, its runner does it. Each
/// change is handed to the function [`RunRetries::set_keep`] gave, with the steps it made wait
/// again, if any, so both are kept at once. Each ask is logged once its outcome is known.
#[derive(Clone)]
pub struct RunRetries {
    tx: Arc<tokio::sync::watch::Sender<Retries>>,
    changing: Arc<Mutex<()>>,
    keep: Arc<Mutex<Option<KeepRetries>>>,
    /// What came of taking the patch of each step its timeout just cut short, until its run
    /// keeps that with its work (see [`super::left_work`]).
    left: Arc<Mutex<BTreeMap<String, Left>>>,
    /// The steps asked to be tried again now, not answered yet; none once its run takes no
    /// more.
    asks: Arc<Mutex<Option<Vec<Waiting>>>>,
    /// What its run is doing, and since when. Where both are locked, `asks` is first.
    doing: Arc<Mutex<(Doing, Instant)>>,
    /// [`SLOW_TAKE`], shorter in tests.
    slow: Duration,
    log: Arc<dyn Fn(&str) + Send + Sync>,
}

impl std::fmt::Debug for RunRetries {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("RunRetries").field(&self.now()).finish()
    }
}

impl Default for RunRetries {
    fn default() -> Self {
        Self::new(Retries::default())
    }
}

impl RunRetries {
    /// A run's retries, as its checkpoint kept them.
    pub fn new(retries: Retries) -> Self {
        Self {
            tx: Arc::new(tokio::sync::watch::Sender::new(retries)),
            changing: Arc::default(),
            keep: Arc::default(),
            left: Arc::default(),
            asks: Arc::new(Mutex::new(Some(Vec::new()))),
            doing: Arc::new(Mutex::new((
                Doing {
                    what: "starting the run",
                    step: None,
                },
                Instant::now(),
            ))),
            slow: SLOW_TAKE,
            log: Arc::new(|line| eprintln!("{line}")),
        }
    }

    pub fn now(&self) -> Retries {
        self.tx.borrow().clone()
    }

    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<Retries> {
        self.tx.subscribe()
    }

    /// Has `keep` save the retries with the steps a change made wait again, from now on.
    pub fn set_keep(&self, keep: impl Fn(&Retries, &[String]) + Send + Sync + 'static) {
        let _changing = self.changing.lock().unwrap();
        *self.keep.lock().unwrap() = Some(Arc::new(keep));
    }

    /// Asks its run, `run`, to try step `id` again now: the run does it if the step is eligible
    /// then (see [`eligible`]). Answered once the run took it: what it is tried again with,
    /// that kept, or why not; [`NotEligible::RunEnded`] once the run takes no more asks. None
    /// when the run didn't answer within `wait`: the ask stays, and the run takes it at its
    /// next look. An ask for a step already asked for joins that one.
    pub async fn ask_within(
        &self,
        run: &str,
        id: &str,
        wait: Duration,
    ) -> Result<Option<Retried>, NotEligible> {
        let came = SystemTime::now();
        let (answer, answered) = tokio::sync::oneshot::channel();
        let ask = Ask {
            came,
            since: Instant::now(),
            waited: Vec::new(),
            held: None,
            answer,
        };
        let open = match self.asks.lock().unwrap().as_mut() {
            Some(asks) => {
                match asks.iter_mut().find(|waiting| waiting.step == id) {
                    Some(waiting) => waiting.asks.push(ask),
                    None => asks.push(Waiting {
                        run: run.to_owned(),
                        step: id.to_owned(),
                        taken: None,
                        asks: vec![ask],
                    }),
                }
                true
            }
            None => false,
        };
        if !open {
            let refused = NotEligible::RunEnded;
            (self.log)(&refused_line(run, id, came, &refused));
            return Err(refused);
        }
        self.tx.send_modify(|_| {});
        match tokio::time::timeout(wait, answered).await {
            Ok(outcome) => outcome.unwrap_or(Err(NotEligible::RunEnded)).map(Some),
            Err(_) => Ok(None),
        }
    }

    /// Retries that say what held their run once it takes longer than `slow` to take an ask,
    /// with the lines they log.
    #[cfg(test)]
    pub(super) fn logged(retries: Retries, slow: Duration) -> (Self, Arc<Mutex<Vec<String>>>) {
        let lines: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = lines.clone();
        let mut retries = Self::new(retries);
        retries.slow = slow;
        retries.log = Arc::new(move |line| log.lock().unwrap().push(line.to_owned()));
        (retries, lines)
    }

    /// [`RunRetries::ask_within`], for as long as the run takes.
    #[cfg(test)]
    pub(super) async fn ask(&self, id: &str) -> Outcome {
        let answered = self.ask_within("run-1", id, Duration::MAX).await?;
        Ok(answered.expect("the wait never ends"))
    }

    /// Takes the asks as a look of the run of `plan` does, its steps in `states`: how many
    /// steps it tried again.
    #[cfg(test)]
    pub(crate) fn look(&self, plan: &Plan, states: &mut BTreeMap<String, StepState>) -> usize {
        let mut tried = 0;
        for (id, answer) in self.take_asks() {
            let outcome = retry(plan, states, &self.now(), &id);
            if let Ok(retried) = &outcome {
                self.retried(&id, retried.clone());
                tried += 1;
            }
            answer.send(outcome);
        }
        tried
    }

    /// Its run does `what` from now on, for `step` if given: what it did until now.
    pub(super) fn doing(&self, what: &'static str, step: Option<&str>) -> Doing {
        self.goes_on_with(Doing {
            what,
            step: step.map(str::to_owned),
        })
    }

    /// Its run does `next` from now on: what it did until now.
    pub(super) fn goes_on_with(&self, next: Doing) -> Doing {
        let mut asks = self.asks.lock().unwrap();
        self.count_waits(asks.as_deref_mut().unwrap_or_default());
        std::mem::replace(&mut self.doing.lock().unwrap().0, next)
    }

    /// Counts what its run did until now for each of `asks` it hasn't taken yet: the time now.
    fn count_waits(&self, asks: &mut [Waiting]) -> Instant {
        let now = Instant::now();
        let mut doing = self.doing.lock().unwrap();
        let (did, from) = &mut *doing;
        for ask in asks
            .iter_mut()
            .filter(|waiting| waiting.taken.is_none())
            .flat_map(|waiting| &mut waiting.asks)
        {
            ask.waited_for(did, *from, now);
        }
        *from = now;
        now
    }

    /// The steps asked to be tried again now, once.
    pub(super) fn take_asks(&self) -> Vec<Asked> {
        let now = SystemTime::now();
        let mut asks = self.asks.lock().unwrap();
        let at = self.count_waits(asks.as_deref_mut().unwrap_or_default());
        asks.iter_mut()
            .flatten()
            .filter(|waiting| waiting.taken.is_none())
            .map(|waiting| {
                waiting.taken = Some(now);
                for ask in &mut waiting.asks {
                    ask.taken(at, self.slow);
                }
                let answer = Answer {
                    retries: self.clone(),
                    step: Some(waiting.step.clone()),
                };
                (waiting.step.clone(), answer)
            })
            .collect()
    }

    /// Logs and answers each ask of `waiting` with `outcome`: true when a request still waited
    /// for it.
    fn settle(&self, waiting: Waiting, outcome: &Outcome) -> bool {
        let mut heard = false;
        let said = answer_text(outcome);
        for ask in waiting.asks {
            let (run, step) = (&waiting.run, &waiting.step);
            // One that joined after the run took the step's ask is taken as it comes.
            let taken = waiting.taken.map(|taken| taken.max(ask.came));
            let mut line = log_line(run, step, ask.came, taken, &said);
            if let Some(held) = &ask.held {
                line.push_str("; the run was ");
                line.push_str(held);
            }
            (self.log)(&line);
            heard |= ask.answer.send(outcome.clone()).is_ok();
        }
        heard
    }

    /// Its run takes no more asks, if none waits to be taken: true then. Each asked later is
    /// refused, its run having ended.
    pub(super) fn close_if_none_asked(&self) -> bool {
        let mut asks = self.asks.lock().unwrap();
        if asks.as_ref().is_some_and(|asks| !asks.is_empty()) {
            return false;
        }
        *asks = None;
        true
    }

    /// Its run takes no more asks: those not taken yet are refused, its run having ended.
    pub(super) fn close(&self) {
        let left = self.asks.lock().unwrap().take();
        for waiting in left.into_iter().flatten() {
            self.settle(waiting, &Err(NotEligible::RunEnded));
        }
    }

    /// Step `id`'s attempt its timeout cancelled did `work`. If that is nothing, or its member
    /// kept none of it, the work an earlier attempt left stays the newest, and this attempt's
    /// branch, if it has one, is still told of. Otherwise that is kept beside `work`, unless this
    /// attempt was given it, so that `work` holds it. One that undid all it was given is the
    /// newest too, so that nothing goes on from that; its branches are still told of.
    pub(crate) fn cut(&self, id: &str, mut work: CutWork) {
        self.change(&[], |retries| {
            let left = work.progressed() && !work.none_kept;
            if left || work.undone {
                work.beside = match (retries.retried.get(id), retries.cut.get(id)) {
                    (Some(retried), _) if retried.given && !work.undone => {
                        retried.work.beside.clone()
                    }
                    (Some(Retried { work: before, .. }), _) | (None, Some(before)) => {
                        before.set_aside()
                    }
                    (None, None) => Vec::new(),
                };
            }
            if left || work.undone || retries.kept(id).is_none_or(|kept| kept.none_kept) {
                retries.cut.insert(id.to_owned(), work);
            } else if !work.none_kept {
                let earlier = retries.earlier.entry(id.to_owned()).or_default();
                earlier.push(work);
            }
        });
    }

    /// Keeps `left` until the run takes in that step `id`'s timeout cut it short.
    pub(super) fn keep_left(&self, id: &str, left: Left) {
        self.left.lock().unwrap().insert(id.to_owned(), left);
    }

    /// What came of taking the patch of step `id`'s work, once.
    pub(super) fn take_left(&self, id: &str) -> Left {
        self.left.lock().unwrap().remove(id).unwrap_or_default()
    }

    /// `step` is sent to start from `from`, the versions of the earlier steps' work it builds
    /// on. Kept work built on other versions is dropped (see [`Retries::drop_outdated`]), such as
    /// a review's once the work it reviews was done again for what it found.
    pub(super) fn starts_from(&self, step: &Step, from: &BuiltOn) {
        self.change_if_needed(|retries| retries.drop_outdated(step, from));
    }

    /// Whether what step `id` is sent with, such as its own earlier work, `holds` what its
    /// timeout cut short before; or, once it is cut short again, whether what it left does.
    pub(super) fn given(&self, id: &str, holds: bool) {
        self.change_if_needed(|retries| {
            if let Some(retried) = retries.retried.get_mut(id) {
                retried.given = holds;
                retried.not_given = None;
            }
        });
    }

    /// Step `id` is sent to `peer`. If there is kept work of it to go on from, it is given the
    /// patch of that work, kept in `runs_dir`, also on the member that kept it: that work and the
    /// patch then. If there is none, or `refusal` says why `peer` can't take it, its prompt names
    /// the branch; but a resumed step sent to another member starts over instead, and says why.
    pub(super) fn placed(
        &self,
        id: &str,
        peer: &str,
        runs_dir: Option<&Path>,
        refusal: impl FnOnce() -> Option<String>,
    ) -> Option<(CutWork, String)> {
        let now = self.now();
        let work = &now.retried.get(id)?.work;
        if !work.progressed() {
            return None;
        }
        let here = work.peer == peer;
        let patch = match here {
            true => work.patch_in(runs_dir),
            false => work.patch_elsewhere(runs_dir),
        };
        let patch = patch.and_then(|patch| refusal().map_or(Ok(patch), Err));
        if !here
            && let Some(GoesOn { how, reason, .. }) = now.goes_on.get(id)
            && let Err(why) = &patch
        {
            let reason = match how {
                How::Member => format!("{} couldn't take it when it started, and {why}", work.peer),
                How::Patch => why.clone(),
                How::Over => reason.as_ref().unwrap_or(why).clone(),
            };
            self.change(&[], |retries| retries.start_over(id, work.clone(), reason));
            return None;
        }
        self.change_if_needed(|retries| {
            let how = if here { How::Member } else { How::Patch };
            let resumed = retries.goes_on.get_mut(id);
            if let Some(retried) = retries.retried.get_mut(id) {
                retried.given = patch.is_ok();
                retried.as_patch = resumed.is_none() && patch.is_ok() && !here;
                retried.not_given = patch.as_ref().err().filter(|_| !here).cloned();
            }
            if let Some(goes_on) = resumed.filter(|goes_on| goes_on.how != how) {
                *goes_on = GoesOn::of(work, how, None);
            }
        });
        patch.ok().map(|patch| (work.clone(), patch))
    }

    /// Step `id`'s member couldn't apply the patch of the work it was to go on from, because of
    /// `why` in its words: it started over. Its member says so with each report. The member that
    /// kept that work has its branch still, which the prompt names.
    pub(super) fn patch_refused(&self, id: &str, why: &str) {
        let now = self.now();
        let Some(retried) = now.retried.get(id) else {
            return;
        };
        if !now.as_patch(id) {
            self.given(id, false);
            return;
        }
        let why = crate::runs::one_line(&crate::redact::redact(why).0);
        let why: String = why.chars().filter(|c| !c.is_control()).take(200).collect();
        let reason = format!("its patch doesn't apply there: {why}");
        let work = retried.work.clone();
        self.change(&[], |retries| retries.start_over(id, work, reason));
    }

    /// `report`, step `id`'s, with these retries taking in first that its member started over
    /// (see [`Self::patch_refused`]): so its result, which comes after, finds it said.
    pub(super) fn hearing(
        self,
        id: String,
        mut report: impl FnMut(Progress),
    ) -> impl FnMut(Progress) {
        move |progress| {
            if let Some(why) = &progress.patch_refused {
                self.patch_refused(&id, why);
            }
            report(progress);
        }
    }

    /// What step `id`'s card and result say of the attempt before it, if it was tried again now
    /// or a resume found kept work of it.
    pub(super) fn note(&self, id: &str) -> Option<String> {
        let now = self.tx.borrow();
        match now.goes_on.get(id) {
            Some(goes_on) => Some(goes_on.text()),
            None => now.retried.get(id).map(Retried::note),
        }
    }

    /// Step `id` is tried again now as `retried` says.
    pub(crate) fn retried(&self, id: &str, retried: Retried) {
        let again: Vec<String> = std::iter::once(id.to_owned())
            .chain(retried.taken_back.iter().cloned())
            .collect();
        self.change(&again, |retries| {
            retries.cut.remove(id);
            retries.goes_on.remove(id);
            let before = retries.retried.insert(id.to_owned(), retried);
            if let Some(before) = before.filter(|before| before.work.progressed()) {
                let earlier = retries.earlier.entry(id.to_owned()).or_default();
                earlier.push(before.work);
            }
        });
    }

    /// Makes `change`, and keeps it, only if it changes something.
    fn change_if_needed(&self, change: impl Fn(&mut Retries)) {
        let now = self.now();
        let mut next = now.clone();
        change(&mut next);
        if next != now {
            self.change(&[], change);
        }
    }

    fn change(&self, again: &[String], change: impl FnOnce(&mut Retries)) {
        let _changing = self.changing.lock().unwrap();
        self.tx.send_modify(change);
        let keep = self.keep.lock().unwrap().clone();
        if let Some(keep) = keep {
            keep(&self.now(), again);
        }
    }

    /// Step `id`, tried again now, if it was.
    pub fn of(&self, id: &str) -> Option<Retried> {
        self.tx.borrow().retried.get(id).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asks `retries` to try step `id` again now, in the background, once the ask waits.
    async fn asking(
        retries: &RunRetries,
        id: &'static str,
    ) -> tokio::task::JoinHandle<Result<Retried, NotEligible>> {
        let asked = retries.clone();
        let task = tokio::spawn(async move { asked.ask(id).await });
        while !retries
            .asks
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|asks| asks.iter().any(|waiting| waiting.step == id))
        {
            tokio::task::yield_now().await;
        }
        task
    }

    /// Issue #2962: an ask to try a step again now is answered only once its run took it, with
    /// what the run says; the run doesn't stop taking asks while one waits, and one it didn't
    /// take before it stopped, or made after, is refused as its run ended.
    #[tokio::test]
    async fn an_ask_is_answered_by_its_run_or_refused_once_the_run_takes_no_more() {
        let retries = RunRetries::default();
        let first = asking(&retries, "a").await;
        assert!(!retries.close_if_none_asked(), "a waits to be taken");
        let tried = Retried {
            cut_at: 60,
            timeout: 120,
            work: CutWork::default(),
            as_patch: false,
            given: false,
            not_given: None,
            taken_back: vec!["c".into()],
        };
        let [(step, answer)] = <[Asked; 1]>::try_from(retries.take_asks()).unwrap();
        assert_eq!(step, "a");
        assert!(answer.send(Ok(tried.clone())), "its request waits for it");
        assert_eq!(first.await.unwrap(), Ok(tried));

        let left = asking(&retries, "b").await;
        retries.close();
        assert_eq!(left.await.unwrap(), Err(NotEligible::RunEnded));
        assert_eq!(retries.ask("b").await, Err(NotEligible::RunEnded));

        let idle = RunRetries::default();
        assert!(idle.close_if_none_asked());
        assert_eq!(idle.ask("a").await, Err(NotEligible::RunEnded));
        assert!(idle.take_asks().is_empty());
    }

    /// Issue #4837: what a run going on kept before resumes went on from cut-short work still
    /// loads, so the run is taken up after its boss was upgraded, and its work is still there to
    /// go on from.
    #[test]
    fn retries_an_earlier_release_kept_still_load() {
        let work = serde_json::json!({ "peer": "w", "task_id": 7, "edits": 3 });
        let kept = serde_json::json!({
            "cut": { "a": work },
            "retried": { "b": { "cut_at": 60, "timeout": 120, "work": work } },
        });
        let kept: Retries = serde_json::from_value(kept).unwrap();
        assert!(kept.goes_on.is_empty());
        for step in ["a", "b"] {
            assert_eq!(kept.kept(step).unwrap().edits, 3, "{step}");
        }
    }

    /// Issue #4837: a resumed step whose member can't take it any more as it starts goes to
    /// another. With no patch of the work, it starts over there and says why; the work stays for
    /// the next resume. Sent to its member, it goes on.
    #[test]
    fn a_resumed_step_sent_to_another_member_starts_over_and_keeps_the_work() {
        let plan = Plan::parse("a #any:app timeout=1h Build it").unwrap();
        let work = CutWork {
            peer: "w1".into(),
            task_id: Some(7),
            edits: 1,
            ..CutWork::default()
        };
        let mut resumed = Retries::default();
        resumed.go_on(&plan.steps[0], work.clone());
        let retries = RunRetries::new(resumed.clone());
        let placed = |peer: &str| retries.placed("a", peer, None, || None);
        assert_eq!(placed("w1"), None);
        assert_eq!(retries.now(), resumed);
        assert_eq!(retries.note("a").unwrap(), "goes on from 1 edit kept on w1");

        assert_eq!(placed("w2"), None);
        assert_eq!(retries.of("a"), None, "its prompt names no earlier attempt");
        assert_eq!(
            retries.note("a").unwrap(),
            "starts over without 1 edit kept on w1: w1 couldn't take it when it started, and \
             there is no patch of that work"
        );
        assert_eq!(retries.now().kept("a"), Some(&work));
    }

    /// Issue #4837: a resumed step whose member was away starts over, for the reason its resume
    /// gave, when another member gets it. It goes on from its work when that member is back and
    /// gets it.
    #[test]
    fn a_resumed_step_goes_on_from_its_work_once_its_member_is_back() {
        let plan = Plan::parse("a #any:app timeout=1h Build it").unwrap();
        let work = CutWork {
            peer: "w1".into(),
            task_id: Some(7),
            edits: 1,
            ..CutWork::default()
        };
        let mut resumed = Retries::default();
        let why = "w1 isn't connected, and there is no patch of that work";
        resumed.start_over_unless_back(&plan.steps[0], work.clone(), why.into());
        let over = format!("starts over without 1 edit kept on w1: {why}");

        let back = RunRetries::new(resumed.clone());
        assert_eq!(back.note("a").unwrap(), over);
        assert_eq!(back.placed("a", "w1", None, || None), None);
        assert_eq!(back.note("a").unwrap(), "goes on from 1 edit kept on w1");
        assert_eq!(back.of("a").unwrap().work, work, "its prompt names it");

        let away = RunRetries::new(resumed);
        assert_eq!(away.placed("a", "w2", None, || None), None);
        assert_eq!(away.note("a").unwrap(), over);
        assert_eq!(away.of("a"), None, "its prompt names no earlier attempt");
        assert_eq!(away.now().kept("a"), Some(&work));
    }

    /// Issue #4837: a resumed step is given the patch of its kept work, on the member that kept
    /// it and on any other, however often it moves. Once another member says the patch doesn't
    /// apply, or when it has unresolved conflicts, the step starts over and says why.
    #[test]
    fn a_resumed_step_starts_over_once_its_patch_is_refused_or_has_conflicts() {
        let runs = tempfile::tempdir().unwrap();
        let plan = Plan::parse("a #any:app timeout=1h Build it").unwrap();
        let resumed = |patch: &str| {
            let work = CutWork {
                peer: "w1".into(),
                task_id: Some(7),
                edits: 1,
                patch: Some(KeptPatch::save(runs.path(), "run-1", patch).unwrap()),
                ..CutWork::default()
            };
            let mut resumed = Retries::default();
            resumed.go_on(&plan.steps[0], work.clone());
            (RunRetries::new(resumed), work)
        };
        let (retries, work) = resumed("a patch");
        let placed = |peer: &str| retries.placed("a", peer, Some(runs.path()), || None);
        let how = || retries.now().goes_on["a"].how;
        let given = Some((work.clone(), "a patch".to_owned()));
        assert_eq!((placed("w2"), how()), (given.clone(), How::Patch));
        // The member that kept the work has its branch too, so there it doesn't start over.
        assert_eq!((placed("w1"), how()), (given.clone(), How::Member));
        assert!(retries.of("a").unwrap().given);
        retries.patch_refused("a", "it conflicts");
        assert_eq!(
            (retries.of("a").unwrap().given, how()),
            (false, How::Member)
        );
        assert_eq!((placed("w3"), how()), (given, How::Patch));

        retries.patch_refused("a", "it conflicts\nin `a.txt`");
        let over = retries.now();
        assert_eq!(over.goes_on["a"].how, How::Over);
        assert_eq!(
            over.goes_on["a"].reason.as_deref(),
            Some("its patch doesn't apply there: it conflicts in `a.txt`")
        );
        assert_eq!(over.kept("a"), Some(&work), "the next resume can try it");
        retries.patch_refused("a", "said again");
        assert_eq!((placed("w2"), retries.now()), (None, over));

        let (retries, _) = resumed("+<<<<<<< ours\n+=======\n");
        assert_eq!(retries.placed("a", "w2", Some(runs.path()), || None), None);
        let reason = retries.now().goes_on["a"].reason.clone().unwrap();
        assert!(reason.ends_with("and that work has unresolved conflicts"));
    }

    /// Issue #4837: a step that went on from a patch and is tried again now is given that patch
    /// again on another member than the one that kept the work, which may be offline, and on that
    /// member too.
    #[test]
    fn a_step_tried_again_now_away_from_its_kept_work_is_given_its_patch_again() {
        let runs = tempfile::tempdir().unwrap();
        let plan = Plan::parse("a #any:app timeout=1h Build it").unwrap();
        let work = CutWork {
            peer: "w1".into(),
            task_id: Some(7),
            edits: 1,
            patch: Some(KeptPatch::save(runs.path(), "run-1", "a patch").unwrap()),
            ..CutWork::default()
        };
        let mut resumed = Retries::default();
        resumed.take_up(&plan.steps[0], work.clone());
        let retries = RunRetries::new(resumed);
        let again = Retried {
            cut_at: 3600,
            timeout: 7200,
            work: work.clone(),
            as_patch: false,
            given: false,
            not_given: None,
            taken_back: Vec::new(),
        };
        retries.retried("a", again);
        assert!(retries.now().goes_on.is_empty(), "its card says it anew");
        let placed = |peer: &str| {
            let given = retries.placed("a", peer, Some(runs.path()), || None);
            (given, retries.now().as_patch("a"))
        };
        let given = Some((work, "a patch".to_owned()));
        assert_eq!(placed("w2"), (given.clone(), true));
        assert_eq!(placed("w1"), (given, false));
        let old = || Some("w3 is too old".to_owned());
        assert_eq!(retries.placed("a", "w3", Some(runs.path()), old), None);
        assert_eq!(retries.of("a").unwrap().timeout, 7200, "from the branch");

        assert!(placed("w2").1);
        retries.patch_refused("a", "it conflicts");
        assert_eq!(retries.now().goes_on["a"].how, How::Over);
        assert_eq!(placed("w2"), (None, false));
    }

    /// Issue #4837: the patch of work that may lack what an attempt before it left isn't given to
    /// another member, which would go on without that: a resumed step starts over there and says
    /// why, and one tried again now is told of both branches. The member that kept both gets it.
    #[test]
    fn a_patch_that_may_lack_earlier_work_isnt_given_to_another_member() {
        let runs = tempfile::tempdir().unwrap();
        let plan = Plan::parse("a #any:app timeout=1h Build it").unwrap();
        let earlier = CutWork {
            peer: "w1".into(),
            task_id: Some(7),
            edits: 1,
            ..CutWork::default()
        };
        let work = CutWork {
            task_id: Some(8),
            patch: Some(KeptPatch::save(runs.path(), "run-1", "a patch").unwrap()),
            beside: vec![earlier.clone()],
            ..earlier
        };
        let mut resumed = Retries::default();
        resumed.go_on(&plan.steps[0], work.clone());
        let retries = RunRetries::new(resumed);
        let placed = |peer: &str| retries.placed("a", peer, Some(runs.path()), || None);
        assert!(placed("w1").is_some());
        assert_eq!(placed("w2"), None);
        assert_eq!(
            retries.now().goes_on["a"].reason.as_deref(),
            Some(
                "w1 couldn't take it when it started, and its patch may lack what an attempt \
                 before it left"
            )
        );

        let again = Retried {
            cut_at: 3600,
            timeout: 7200,
            work,
            as_patch: false,
            given: false,
            not_given: None,
            taken_back: Vec::new(),
        };
        retries.retried("a", again);
        let note = "tried again now with timeout=2h: its timeout=1h cut it short after 1 edit";
        assert_eq!(retries.note("a").unwrap(), note);
        assert_eq!(placed("w2"), None);
        assert!(!retries.now().as_patch("a"));
        let prompt = retries.of("a").unwrap().prompt();
        assert!(prompt.contains("/7-<stamp>") && prompt.contains("/8-<stamp>"));
        // Issue #4923: its note says so, until the member that kept both gets it.
        assert_eq!(
            retries.note("a").unwrap(),
            format!(
                "{note}; it isn't given 1 edit kept on w1: its patch may lack what an attempt \
                 before it left (1 edit kept on w1)"
            )
        );
        assert!(placed("w1").is_some());
        assert_eq!(retries.note("a").unwrap(), note);
    }

    /// Issue #4923: a step tried again now moves, as the member that kept its work is offline. Its
    /// card and result say which work the other member isn't given, and why: that work may lack
    /// what an attempt before it left. Its prompt names both branches.
    #[tokio::test]
    async fn a_step_tried_again_now_elsewhere_says_which_work_it_isnt_given() {
        use crate::plan::{RunContext, SquadStore, run_plan_with};
        let runs = tempfile::tempdir().unwrap();
        let version = crate::llm::TAKEN_UP_SINCE;
        let agent = crate::plan::testing::boss_with(&format!(
            r#"{{ "name": "w2", "trust": {{ "own": true }},
                 "hello": {{ "capabilities": ["copilot"], "version": "{version}",
                             "shares": [{{ "name": "app", "access": "workspace-write",
                                           "worktrees": true }}] }},
                 "messages": [{{ "type": "load", "running": 0, "queued": 0, "slots": 2 }}],
                 "steps": {{ "a": {{ "result": {{ "output": "built" }} }} }} }},
               {{ "name": "w1", "online": false }}"#
        ))
        .await;
        let plan = Plan::parse("a #any:app timeout=1h Build it").unwrap();
        let earlier = CutWork {
            peer: "w1".into(),
            task_id: Some(7),
            edits: 3,
            ..CutWork::default()
        };
        let work = CutWork {
            task_id: Some(8),
            edits: 1,
            cut_at: Some(3600),
            patch: Some(KeptPatch::save(runs.path(), "run-1", "a patch").unwrap()),
            beside: vec![earlier.clone()],
            ..earlier
        };
        let error = "cancelled: it took longer than its timeout=1h";
        let failed = StepState::failed(Some("w1".into()), error.into());
        let mut states = BTreeMap::from([("a".to_owned(), failed)]);
        let kept = Retries {
            cut: BTreeMap::from([("a".to_owned(), work)]),
            ..Retries::default()
        };
        let retried = retry(&plan, &mut states, &kept, "a").unwrap();
        let retries = RunRetries::new(kept);
        retries.retried("a", retried);
        let mut ctx = RunContext {
            retries,
            ..RunContext::default()
        };
        ctx.recipients.runs_dir = Some(runs.path().to_path_buf());

        let mut cards = Vec::new();
        let squads = SquadStore::default();
        let run = run_plan_with(&agent, &squads, &plan, &ctx, |_, state| {
            if let StepState::Running {
                progress: Some(progress),
                ..
            } = state
            {
                cards.push(progress.text.clone());
            }
        });
        let states = tokio::time::timeout(Duration::from_secs(60), run).await;
        let states = states.expect("the run ends");
        let note = "tried again now with timeout=2h: its timeout=1h cut it short after 1 edit; it \
                    isn't given 1 edit kept on w1: its patch may lack what an attempt before it \
                    left (3 edits kept on w1)";
        assert!(cards.iter().any(|card| card.contains(note)), "{cards:?}");
        let StepState::Done {
            peer,
            note: Some(said),
            ..
        } = &states["a"]
        else {
            panic!("{:?}", states["a"]);
        };
        assert_eq!(peer, "w2");
        assert!(said.contains(note), "{said}");
        let task = crate::test_peers::sent(agent.id(), "a").pop().unwrap();
        assert!(task.taken_up.is_none());
        let named = |task_id: u64| task.prompt.contains(&format!("/{task_id}-<stamp>"));
        assert!(named(7) && named(8), "{}", task.prompt);
        agent.shutdown().await;
    }

    /// Issue #4837: a review's kept work holds the version of the work it reviewed. Once that
    /// was done again, as for what the review found, nothing goes on from it, be it what the
    /// review went on from or what a timeout cut short since: it starts over, and says why. Its
    /// timeout stays, and its branch is told of until it passes.
    #[test]
    fn kept_work_isnt_gone_on_from_once_the_work_it_builds_on_was_done_again() {
        let runs = tempfile::tempdir().unwrap();
        let plan = Plan::parse(
            "build @w1:app Build it\ncheck after build #any:app apply=build timeout=1h Review it",
        )
        .unwrap();
        let check = &plan.steps[1];
        let version = |of: &str| BuiltOn::from([("build".to_owned(), of.to_owned())]);
        let work = |task_id: u64, input: Option<BuiltOn>| CutWork {
            peer: "w1".into(),
            task_id: Some(task_id),
            edits: 1,
            patch: Some(KeptPatch::save(runs.path(), "run-1", "build's first version").unwrap()),
            input,
            ..CutWork::default()
        };
        let resumed = |work: CutWork| {
            let mut resumed = Retries::default();
            resumed.go_on(check, work);
            RunRetries::new(resumed)
        };
        let placed = |retries: &RunRetries, peer: &str| {
            (retries.placed("check", peer, Some(runs.path()), || None)).is_some()
        };

        let retries = resumed(work(7, Some(version("first"))));
        retries.starts_from(check, &version("first"));
        assert!(placed(&retries, "w1") && placed(&retries, "w2"));
        retries.starts_from(check, &version("second"));
        assert!(!placed(&retries, "w1") && !placed(&retries, "w2"));
        let now = retries.now();
        assert_eq!(now.kept("check"), None, "for Try again now neither");
        assert!(!now.as_patch("check"));
        assert_eq!(
            retries.note("check").unwrap(),
            "starts over without 1 edit kept on w1: step build, whose work it builds on, was \
             done again since"
        );
        let again = retries.of("check").unwrap();
        assert_eq!((again.timeout, again.work.progressed()), (3600, false));
        let told = now.cuts().filter_map(|(_, work)| work.task_id);
        assert_eq!(told.collect::<Vec<_>>(), [7]);

        // What it does on the new version is gone on from while that is the newest.
        retries.cut("check", work(8, Some(version("second"))));
        retries.starts_from(check, &version("second"));
        assert_eq!(retries.now().kept("check").unwrap().task_id, Some(8));
        assert!(retries.now().cut["check"].beside.is_empty());
        retries.starts_from(check, &version("third"));
        assert_eq!(retries.now().kept("check"), None);

        // A run of an earlier release didn't say what its work was built on.
        let unknown = resumed(work(9, None));
        unknown.starts_from(check, &version("second"));
        assert!(placed(&unknown, "w1"));
    }

    /// Issue #4837: an attempt only told of the branch with the work before it may leave work
    /// without it, so both are kept: the next is told both branches. What an attempt given that
    /// work leaves has it already.
    #[test]
    fn work_an_attempt_was_only_told_of_is_kept_beside_what_it_left() {
        let plan = Plan::parse("a @w:app timeout=1h Build it").unwrap();
        let work = |task_id: u64, edits: u64| CutWork {
            peer: "w".into(),
            task_id: Some(task_id),
            edits,
            ..CutWork::default()
        };
        let resumed = |work: CutWork| {
            let mut resumed = Retries::default();
            resumed.go_on(&plan.steps[0], work);
            RunRetries::new(resumed)
        };
        let kept = |retries: &RunRetries| {
            let kept = retries.now().kept("a").unwrap().clone();
            let beside: Vec<_> = kept.beside.iter().filter_map(|work| work.task_id).collect();
            (kept.task_id.unwrap(), beside)
        };
        let first = resumed(work(7, 87));
        assert_eq!(first.placed("a", "w", None, || None), None);
        first.cut("a", work(8, 1));
        assert_eq!(kept(&first), (8, vec![7]));

        // One that did nothing leaves that as it was; so does each resume.
        let second = resumed(first.now().kept("a").unwrap().clone());
        let prompt = second.of("a").unwrap().prompt();
        for task in [7, 8] {
            let branch = format!("a branch whose name ends with /{task}-<stamp>");
            assert!(prompt.contains(&branch), "{prompt}");
        }
        second.cut("a", work(9, 0));
        assert_eq!(kept(&second), (8, vec![7]));
        let told = second.now();
        let told: Vec<_> = told.cuts().filter_map(|(_, work)| work.task_id).collect();
        assert_eq!(
            told,
            [9, 7, 8],
            "its branch is told of, before the kept work"
        );
        second.cut("a", work(10, 2));
        assert_eq!(kept(&second), (10, vec![7, 8]));

        let given = resumed(work(7, 87));
        given.given("a", true);
        given.cut("a", work(8, 1));
        assert_eq!(kept(&given), (8, vec![]));
    }

    /// Issue #4837: once an attempt undid all of the work it was given, nothing goes on from that
    /// again, though its branch is still told of. One that kept nothing for another reason, such
    /// as a refused commit, leaves that work the newest.
    #[test]
    fn work_an_attempt_undid_isnt_gone_on_from_again() {
        let plan = Plan::parse("a @w:app timeout=1h Build it").unwrap();
        let work = |task_id: u64| CutWork {
            peer: "w".into(),
            task_id: Some(task_id),
            edits: 1,
            ..CutWork::default()
        };
        for (undone, kept) in [(false, 7), (true, 8)] {
            let mut resumed = Retries::default();
            resumed.go_on(&plan.steps[0], work(7));
            let retries = RunRetries::new(resumed);
            retries.given("a", true);
            let left = CutWork {
                none_kept: true,
                undone,
                ..work(8)
            };
            retries.cut("a", left);
            let now = retries.now();
            let newest = now.kept("a").unwrap();
            assert_eq!((newest.task_id, newest.none_kept), (Some(kept), undone));
            if undone {
                let beside: Vec<_> = newest.beside.iter().map(|work| work.task_id).collect();
                assert_eq!(beside, [Some(7)], "its branch isn't taken for replaced");
            }
        }
    }

    /// How long an ask waits for its run in these tests, and the page's own limit.
    const WAIT: Duration = Duration::from_secs(3);
    const PAGE_LIMIT: Duration = Duration::from_secs(15);

    /// A run whose step a its timeout=1h cancelled after 3 edits, b skipped behind it, with the
    /// lines its retries log and the steps each change it kept made wait again.
    struct FakeRun {
        plan: Plan,
        states: BTreeMap<String, StepState>,
        retries: RunRetries,
        lines: Arc<Mutex<Vec<String>>>,
        kept: Arc<Mutex<Vec<Vec<String>>>>,
    }

    impl FakeRun {
        fn new() -> Self {
            let states = serde_json::json!({
                "a": {
                    "status": "failed",
                    "peer": "w",
                    "error": "cancelled: it took longer than its timeout=1h",
                },
                "b": { "status": "skipped", "reason": "a failed" },
            });
            let work = CutWork {
                peer: "w".into(),
                task_id: Some(7),
                edits: 3,
                ..CutWork::default()
            };
            let cut = Retries {
                cut: BTreeMap::from([("a".to_owned(), work)]),
                ..Retries::default()
            };
            let (retries, lines) = RunRetries::logged(cut, SLOW_TAKE);
            let kept: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
            let keep = kept.clone();
            retries.set_keep(move |_, again| keep.lock().unwrap().push(again.to_vec()));
            Self {
                plan: Plan::parse("a @w:app timeout=1h Build it\nb after a @w:app Then").unwrap(),
                states: serde_json::from_value(states).unwrap(),
                retries,
                lines,
                kept,
            }
        }

        fn look(&mut self) -> usize {
            self.retries.look(&self.plan, &mut self.states)
        }

        /// The one line logged since the last look at them.
        fn line(&self) -> String {
            let mut lines = self.lines.lock().unwrap();
            assert_eq!(lines.len(), 1, "{lines:?}");
            lines.remove(0)
        }
    }

    /// The time after `word` in log line `line`.
    fn time_after(line: &str, word: &str) -> chrono::NaiveDateTime {
        let (_, rest) = line.split_once(word).unwrap_or_else(|| panic!("{line}"));
        let time = rest.split(',').next().unwrap();
        chrono::NaiveDateTime::parse_from_str(time, "%Y-%m-%d %H:%M:%S%.3f")
            .unwrap_or_else(|e| panic!("{e}: {line}"))
    }

    /// Issue #4431: a run busy for longer than the page waits doesn't keep an ask's request
    /// waiting: it is told in time that the ask waits. The ask stays with the run, which takes
    /// it at its next look, tries the step again once and keeps that.
    #[tokio::test(start_paused = true)]
    async fn an_ask_a_busy_run_takes_late_is_told_so_in_time_and_retried_once() {
        let mut run = FakeRun::new();
        let retries = run.retries.clone();
        let busy = tokio::spawn(async move {
            tokio::time::sleep(PAGE_LIMIT * 2).await;
            (run.look(), run.look(), run)
        });
        let asked = tokio::time::Instant::now();
        assert_eq!(retries.ask_within("run-1", "a", WAIT).await, Ok(None));
        assert!(asked.elapsed() < PAGE_LIMIT, "{:?}", asked.elapsed());
        assert_eq!(retries.of("a"), None, "the run is still busy");

        let (first, second, run) = busy.await.unwrap();
        assert_eq!((first, second), (1, 0));
        assert_eq!(*run.kept.lock().unwrap(), [["a", "b"]]);
        assert_eq!(retries.of("a").unwrap().timeout, 7200);
        assert!(matches!(run.states["a"], StepState::Waiting));
        run.line();
    }

    /// Issue #4431: asks for a step already asked for join that ask, whether its request was
    /// told that it waits, still waits, or the run took it and hasn't answered yet: the run
    /// tries the step again once, and each request still waiting gets its one answer.
    #[tokio::test(start_paused = true)]
    async fn asks_for_a_step_already_asked_for_join_it_and_retry_it_once() {
        let mut run = FakeRun::new();
        let retries = run.retries.clone();
        let ask = || retries.ask_within("run-1", "a", WAIT);
        assert_eq!(ask().await, Ok(None));
        let (second, third, tried) = tokio::join!(ask(), ask(), async { run.look() });
        assert_eq!(tried, 1);
        assert_eq!(second.unwrap().unwrap().timeout, 7200);
        assert_eq!(third.unwrap(), retries.of("a"));
        assert_eq!(run.look(), 0);
        assert_eq!(run.kept.lock().unwrap().len(), 1);
        assert_eq!(run.lines.lock().unwrap().len(), 3, "a line for each ask");

        let mut run = FakeRun::new();
        let retries = run.retries.clone();
        let first = asking(&retries, "a").await;
        let [(_, answer)] = <[Asked; 1]>::try_from(retries.take_asks()).unwrap();
        // The logged times are the real clock's, to the millisecond.
        std::thread::sleep(Duration::from_millis(5));
        let (joined, ()) = tokio::join!(retries.ask("a"), async {
            assert_eq!(run.look(), 0, "it is taken already");
            answer.send(Err(NotEligible::NoProgress));
        });
        assert_eq!(joined, Err(NotEligible::NoProgress));
        assert_eq!(first.await.unwrap(), Err(NotEligible::NoProgress));
        let lines = std::mem::take(&mut *run.lines.lock().unwrap());
        let [first, joined] = <[String; 2]>::try_from(lines).unwrap();
        let (came, taken) = (time_after(&joined, "asked "), time_after(&joined, "taken "));
        assert!(time_after(&first, "taken ") < came, "{first}\n{joined}");
        assert!(came <= taken, "not taken before it came: {joined}");
        assert!(retries.close_if_none_asked());
    }

    /// Issue #4431: the boss logs a line for each ask once its outcome is known, its request
    /// over or not: its run and step, when it came, when the run took it, and the answer: that
    /// the step is tried again, a refusal, or that the run ended before it took it.
    #[tokio::test(start_paused = true)]
    async fn each_ask_is_logged_with_when_it_came_when_it_was_taken_and_its_answer() {
        let mut run = FakeRun::new();
        let retries = run.retries.clone();
        let ask = || retries.ask_within("run-1", "a", WAIT);
        assert_eq!(ask().await, Ok(None));
        assert!(run.lines.lock().unwrap().is_empty(), "no outcome yet");
        // The logged times are the real clock's, to the millisecond.
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(run.look(), 1);
        let tried = run.line();
        assert!(
            tried.starts_with("try again now, run run-1 step a: asked "),
            "{tried}"
        );
        let (came, taken) = (time_after(&tried, "asked "), time_after(&tried, "taken "));
        assert!(came < taken, "{tried}");
        assert!(
            tried.ends_with(", answer: tried again with timeout=2h"),
            "{tried}"
        );

        // It already waits to run again: a late refusal.
        assert_eq!(ask().await, Ok(None));
        assert_eq!(run.look(), 0);
        let refused = run.line();
        time_after(&refused, "asked ");
        time_after(&refused, "taken ");
        assert!(
            refused.contains(", answer: refused: it didn't time out"),
            "{refused}"
        );

        let never = ", never taken, answer: refused: its run already ended";
        assert_eq!(ask().await, Ok(None));
        retries.close();
        let ended = run.line();
        time_after(&ended, "asked ");
        assert!(ended.contains(never), "{ended}");
        assert_eq!(ask().await, Err(NotEligible::RunEnded));
        let late = run.line();
        assert!(late.contains(never), "{late}");
    }

    /// Issue #4431: an ask the run takes after more than 10 seconds has in its log line what
    /// the run did the longest while that ask waited; one taken sooner doesn't, though it
    /// joined one that waited long.
    #[tokio::test(start_paused = true)]
    async fn an_ask_taken_late_is_logged_with_what_held_the_run() {
        let advance = |secs| tokio::time::advance(Duration::from_secs(secs));
        let mut run = FakeRun::new();
        let retries = run.retries.clone();
        // The run did this the longest, but before the ask came.
        retries.doing("waiting for its steps", None);
        advance(60).await;
        let first = asking(&retries, "a").await;
        advance(1).await;
        retries.doing("starting", Some("b"));
        advance(12).await;
        let before = retries.doing("saving the run", None);
        advance(15).await;
        // It counts with what the run did of it before.
        retries.goes_on_with(before);
        advance(6).await;
        let joined = tokio::spawn({
            let retries = retries.clone();
            async move { retries.ask("a").await }
        });
        tokio::task::yield_now().await;
        advance(2).await;
        retries.doing("moving steps", None);
        assert_eq!(run.look(), 1);
        first.await.unwrap().unwrap();
        joined.await.unwrap().unwrap();
        let lines = std::mem::take(&mut *run.lines.lock().unwrap());
        let [late, soon] = <[String; 2]>::try_from(lines).unwrap();
        assert!(
            late.ends_with("timeout=2h; the run was starting step b for 20s"),
            "{late}"
        );
        assert!(soon.ends_with("timeout=2h"), "{soon}");
    }
}
