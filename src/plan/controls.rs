//! A run's controls: cancelling it, pausing it or its steps, holding merges, and moving steps
//! (#1035, #1050, #1125, #1309).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use super::checking::unable;
use super::pull_requests::pr_branch_sources;
use super::routing::Work;
use super::{
    Overlap, Plan, SquadStore, Step, StepState, Target, TimedOut, WORKIQ_TARGET, Wait, WaitOn,
    merge_queue, waits,
};
use crate::agent::{Agent, Delivered, PeerInfo};
use crate::profile::validate_name;

/// Stops a plan without dropping its runner, so the caller still gets its final states.
#[derive(Debug, Clone)]
pub struct RunCancellation(pub(super) tokio::sync::watch::Sender<Option<Cancellation>>);

#[derive(Debug, Clone)]
pub(super) struct Cancellation {
    pub by: String,
    pub why: Option<String>,
}

/// A reason for moving a step or cancelling work, as kept in its record.
pub fn control_reason(why: Option<&str>) -> Result<Option<String>, String> {
    let why = why.map(crate::runs::one_line).filter(|s| !s.is_empty());
    if why.as_ref().is_some_and(|s| s.chars().count() > 300) {
        return Err("say why in at most 300 characters".into());
    }
    Ok(why)
}

pub(crate) fn cancellation_text(by: &str, why: Option<&str>) -> String {
    match why {
        Some(why) => format!("Cancelled by {by}: {why}"),
        None => format!("Cancelled by {by}."),
    }
}

impl Default for RunCancellation {
    fn default() -> Self {
        Self(tokio::sync::watch::Sender::new(None))
    }
}

impl RunCancellation {
    /// Requests cancellation by `by`. The first request wins.
    pub fn request(&self, by: &str) -> bool {
        self.request_with_reason(by, None)
    }

    pub fn request_with_reason(&self, by: &str, why: Option<&str>) -> bool {
        self.0.send_if_modified(|asked| {
            if asked.is_some() {
                return false;
            }
            *asked = Some(Cancellation {
                by: by.to_owned(),
                why: why.map(str::to_owned),
            });
            true
        })
    }

    pub(super) fn requested(&self) -> bool {
        self.0.borrow().is_some()
    }

    /// Runs `then` unless cancellation was requested, and holds a request off until it
    /// returns: what it does comes before any request, or not at all.
    pub(super) fn unless_requested<T>(&self, then: impl FnOnce() -> T) -> Option<T> {
        let asked = self.0.borrow();
        asked.is_none().then(then)
    }

    pub(crate) async fn cancelled(&self) {
        let _ = self.0.subscribe().wait_for(Option::is_some).await;
    }
}

/// What its owner can do to a running plan as a whole from its card (#5226).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanAction {
    /// **Run after it**, and any other wait added by hand.
    RunAfter,
    StartWithoutWaiting,
    /// **Not a real overlap**, on a wait that names the files both change.
    NotOverlap,
    Pause,
    /// **Move to…** on the plan, which moves each of its steps that hasn't ended.
    Move,
    Priority,
    Cancel,
}

/// What [`plan_actions`] goes by: where the steps and waits of a running plan are now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlanNow {
    /// Its steps that haven't started, nor ended.
    pub unstarted: usize,
    /// Its steps that haven't ended, started or not.
    pub unfinished: usize,
    /// Whether one of its pull request steps runs.
    pub pull_step_runs: bool,
    /// Whether a step of it that started may wait for room again.
    pub queues_again: bool,
    /// Whether it waits for something its owner hasn't cleared.
    pub waits: bool,
}

/// What its owner can do now to a running plan that is at `now` (#5226): its card offers these,
/// and the boss refuses the others (see [`PlanAction::refusal`]).
pub fn plan_actions(now: &PlanNow) -> Vec<PlanAction> {
    let starts = now.unstarted > 0;
    [
        (PlanAction::RunAfter, starts),
        (PlanAction::StartWithoutWaiting, now.waits),
        (PlanAction::NotOverlap, now.waits),
        (PlanAction::Pause, starts || now.pull_step_runs),
        (PlanAction::Move, now.unfinished >= 2),
        (PlanAction::Priority, starts || now.queues_again),
        (PlanAction::Cancel, true),
    ]
    .into_iter()
    .filter_map(|(action, can)| can.then_some(action))
    .collect()
}

impl PlanAction {
    /// Why running plan `plan` doesn't take it now, where [`plan_actions`] leaves it out.
    pub fn refusal(self, plan: u64) -> String {
        match self {
            Self::RunAfter => {
                format!("plan {plan} has no step left to start, so it can't wait for anything")
            }
            Self::StartWithoutWaiting | Self::NotOverlap => format!("plan {plan} doesn't wait"),
            Self::Pause => format!(
                "plan {plan} has nothing to pause: it has no step left to start, and no pull \
                 request step runs"
            ),
            Self::Move => format!(
                "plan {plan} has fewer than two steps that haven't ended: move the step itself"
            ),
            Self::Priority => format!(
                "plan {plan} has no step left that waits for room, so its priority changes nothing"
            ),
            Self::Cancel => format!("plan {plan} isn't running here"),
        }
    }
}

/// Who paused a plan or one of its steps, and when (unix seconds).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pause {
    pub by: String,
    pub at: u64,
    /// Where a merge hold (#1198) or a pause (#4359) came from, kept so that a run resuming
    /// this one says it as this one did (#2454); none where it isn't known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<crate::audit::MergeHoldFrom>,
    /// The web UI page or Idea a pause came from, when that is known (#4359).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<crate::audit::PausePlace>,
}

impl Pause {
    pub(crate) fn now(by: &str) -> Self {
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Self {
            by: by.to_owned(),
            at,
            from: None,
            place: None,
        }
    }

    /// Whether the plan's own `merge=hold` took it, as a run without the web UI takes it too.
    pub(crate) fn planned(&self) -> bool {
        self.by == super::merges::PLANNED_HOLD
    }
}

/// The holds a plan run had when it ended (#2454), kept with its record: the run that resumes
/// it holds them again, as they were (see [`crate::resume::Resumed::carried_holds`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunHolds {
    /// Its pull request steps' merge holds (see [`Paused::merge_holds`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub merges: BTreeMap<String, Pause>,
    /// Its held or paused steps (see [`Paused::steps`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub steps: BTreeMap<String, Pause>,
    /// The steps `merge=hold` held once (see [`Paused::planned_holds`]): released there, they
    /// stay released.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub planned: BTreeSet<String>,
    /// The whole plan's pause (see [`Paused::plan`]): a paused plan doesn't merge either.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<Pause>,
    /// The `.proofkin/` changes its owner approved with Merge as owner (see
    /// [`Paused::owner_merges`], #3040), kept as the run's evidence of who approved which
    /// change. A run that resumes it doesn't take them over: its owner approves again there.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub owner_merges: BTreeMap<String, OwnerMergeApproval>,
    /// Owner decisions only, never instructions to resolve threads again on resume.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marked_handled: Vec<HandledReviews>,
    /// The owner's replies in bots' review threads that asked for a round (#4455): what was
    /// decided, as in `marked_handled`, never posted again on resume.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replied_reviews: Vec<HandledReviews>,
}

impl RunHolds {
    /// What `paused` holds, kept even when that is nothing (`{}`): only a record saved before
    /// #2454 has none, and only such a record falls back to [`RunHolds::audited`].
    pub fn of(paused: &Paused) -> Self {
        Self {
            merges: paused.merge_holds.clone(),
            steps: paused.steps.clone(),
            planned: paused.planned_holds.clone(),
            plan: paused.plan.clone(),
            owner_merges: paused.owner_merges.clone(),
            marked_handled: paused.marked_handled.clone(),
            replied_reviews: paused.replied_reviews.clone(),
        }
    }

    /// The merge holds run `run` had when it ended as the audit log at `audit` says them, for
    /// a run whose record kept none (one saved before #2454). Each hold of one of its steps
    /// that no release followed, with its who, from where and since when, and the steps
    /// `merge=hold` held. A record of run `run` counts, and so does one of no run (the web
    /// UI's, a lead's, `proofkin pr`'s or the API's before #2454) of a step whose pull request
    /// `pulls` (step to URL, from the run's receipts) says. Holds a resume carried over
    /// don't count. Step holds weren't audited then (they are since #4359): none of them.
    pub fn audited(
        audit: &std::path::Path,
        run: &str,
        pulls: &BTreeMap<String, String>,
    ) -> Option<Self> {
        use std::io::BufRead;

        use crate::audit::{MergeHoldEvent, MergeHoldRecord};

        let same_pull = |a: &str, b: &str| {
            let url = |u: &str| u.trim().trim_end_matches('/').to_ascii_lowercase();
            url(a) == url(b)
        };
        let file = std::fs::File::open(audit).ok()?;
        let mut holds = Self::default();
        for line in std::io::BufReader::new(file)
            .lines()
            .map_while(std::result::Result::ok)
        {
            if !line.contains("\"merge_hold\"") {
                continue;
            }
            let Ok(record) = serde_json::from_str::<MergeHoldRecord>(&line) else {
                continue;
            };
            let Some(step) = record.step else {
                continue;
            };
            let ours = match (&record.run, &record.pull) {
                (Some(of), _) => of == run,
                (None, Some(pull)) => pulls.get(&step).is_some_and(|url| same_pull(url, pull)),
                (None, None) => false,
            };
            if !ours || record.carried.is_some() {
                continue;
            }
            match record.merge_hold {
                MergeHoldEvent::Hold => {
                    if record.by == super::merges::PLANNED_HOLD {
                        holds.planned.insert(step.clone());
                    }
                    let pause = Pause {
                        by: record.by,
                        at: record.ts_ms / 1000,
                        from: record.from,
                        place: None,
                    };
                    holds.merges.insert(step, pause);
                }
                MergeHoldEvent::Release => {
                    holds.merges.remove(&step);
                }
                _ => {}
            }
        }
        (!holds.merges.is_empty() || !holds.planned.is_empty()).then_some(holds)
    }
}

/// What of a plan run is paused (#1035): the whole plan (no step that hasn't started starts,
/// and its pull request steps make no round and don't merge), and single steps (a waiting
/// one is held, a running one stopped, a pull request step makes no round). Kept with the
/// run, so it stays paused across restarts; nothing resumes it but its owner.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paused {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<Pause>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub steps: BTreeMap<String, Pause>,
    /// Pull request steps whose merge its owner held (#1125). Not a pause: the step keeps
    /// its pull request up to date and ready, and the boss doesn't merge it until released.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub merge_holds: BTreeMap<String, Pause>,
    /// Steps `merge=hold` held once when the run started: released, they stay released.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub planned_holds: BTreeSet<String>,
    /// What each step's pull request was last told of its hold (one comment per change).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub merge_told: BTreeMap<String, HoldTold>,
    /// What its `wait:` lines hold the whole plan for, until each is met (#1094), as its card
    /// says it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waits: Vec<WaitOn>,
    /// The waits that were met, in the order they were: they hold nothing, and the plan view
    /// says so (#1399).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub met: Vec<Wait>,
    /// Of those met, the waits for an overlap that ended before the plan waited for did, and why
    /// (#4172).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settled: Vec<SettledWait>,
    /// The waits its owner cleared as not a real overlap (#2346), as they were: the plan's
    /// watch over its waits drops them (see [`RunPauses::drop_cleared`]), the check at its start
    /// doesn't make it wait for the same again for those files (see [`Self::clears`]), and the
    /// plan view says why it no longer waits for them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_overlaps: Vec<WaitOn>,
    /// Manual releases, even if the same wait is added again later.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub released_waits: Vec<crate::runs::ReleasedWait>,
    /// Changes to its waits made by hand that aren't known to be in the audit log yet, in
    /// order: kept in the same write as the change, so a restart records those left.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unaudited_waits: Vec<crate::audit::PlanWaitRecord>,
    /// Its pauses and resumes that aren't known to be in the audit log yet, kept as those are.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unaudited_pauses: Vec<crate::audit::PlanPauseRecord>,
    /// The running plans and open pull requests that touch the files its steps name (#1094):
    /// a warning on its card, which holds nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlaps: Vec<Overlap>,
    /// Pull request steps whose owner asked the boss to try again a merge it left to them
    /// (#1132), until the boss takes the request up.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub merge_retries: BTreeSet<String>,
    /// The head each of those asks was for, as its card showed it (#2623): the boss tries the
    /// merge again only while the pull request's ready head is still that one. Asks kept by an
    /// older release name none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub merge_retry_heads: BTreeMap<String, String>,
    /// Pull request steps whose owner released them from the merge hold of a failing main with
    /// Merge anyway (#1879), and the issue that held them: the boss merges them while that issue
    /// is open; a new break holds them again.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub merged_anyway: BTreeMap<String, u64>,
    /// The ready head each of those clicks was for, as its card showed it, where a project's or
    /// a repository's setting keeps the merge with its owner (#4620): the boss makes that merge
    /// for them while the ready head is that one. A click without one only releases the pull
    /// request from main's hold.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub merged_anyway_heads: BTreeMap<String, String>,
    /// Pull request steps whose `.proofkin/` change its owner approved with Merge as owner
    /// (#3040): the boss merges such a step's pull request in its turn while what it changes
    /// in `.proofkin/` hashes the same, and drops the approval once it doesn't.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub owner_merges: BTreeMap<String, OwnerMergeApproval>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marked_handled: Vec<HandledReviews>,
    /// The owner's replies in review threads with Reply and address (#4455).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replied_reviews: Vec<HandledReviews>,
}

/// A wait for an overlap that ended before the plan it was for did (see [`Paused::settled`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettledWait {
    pub wait: Wait,
    /// As [`waits::Running::settled`] says it.
    pub why: String,
}

/// The owner's decision to mark these review threads handled (#3976), or to reply in one and
/// have a round address it (#4455).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandledReviews {
    pub step: String,
    pub pull: String,
    pub head: String,
    pub by: String,
    pub threads: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Whether the note is in the thread but the round it is for isn't asked for yet: the
    /// request made again doesn't post it again, even if another round answered it meanwhile.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unasked: bool,
}

impl HandledReviews {
    /// Whether `other` is the same note in the same thread.
    fn same_reply(&self, other: &Self) -> bool {
        self.pull == other.pull && self.threads == other.threads && self.note == other.note
    }
}

/// Its owner's approval of the `.proofkin/` change of a pull request step (see
/// [`Paused::owner_merges`]): who, when, the head, base and files their card showed, and the
/// hash the boss checks again after either tip moves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerMergeApproval {
    pub by: String,
    pub at: u64,
    pub head: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_commit: String,
    pub files: Vec<String>,
    pub diff_hash: String,
}

/// That pull request `pull` (its URL) was told its merge is held, or released.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HoldTold {
    pub pull: String,
    pub held: bool,
}

impl Paused {
    /// Whether nothing is paused (merge holds aren't pauses: see [`Paused::merge_holds`]).
    pub fn is_empty(&self) -> bool {
        self.plan.is_none()
            && self.steps.is_empty()
            && self.waits.is_empty()
            && self.overlaps.is_empty()
    }

    /// Whether no step that hasn't started may start: the plan is paused, or waits.
    pub fn holds_plan(&self) -> bool {
        self.plan.is_some() || !self.waits.is_empty()
    }

    fn holds(&self, id: &str) -> bool {
        self.holds_plan() || self.steps.contains_key(id)
    }

    /// Whether there is nothing to keep: no pause, and no merge hold or what goes with one,
    /// and no wait that was met or cleared.
    pub fn is_unset(&self) -> bool {
        self.is_empty()
            && self.merge_holds.is_empty()
            && self.planned_holds.is_empty()
            && self.merge_told.is_empty()
            && self.merge_retries.is_empty()
            && self.merge_retry_heads.is_empty()
            && self.merged_anyway.is_empty()
            && self.merged_anyway_heads.is_empty()
            && self.owner_merges.is_empty()
            && self.marked_handled.is_empty()
            && self.replied_reviews.is_empty()
            && self.met.is_empty()
            && self.settled.is_empty()
            && self.not_overlaps.is_empty()
            && self.released_waits.is_empty()
            && self.unaudited_waits.is_empty()
            && self.unaudited_pauses.is_empty()
    }

    /// Whether its owner cleared a wait for what `on` waits for as not a real overlap
    /// ([`Self::not_overlaps`]), which named each of the files `on` names: the check at the
    /// plan's start doesn't make it wait for that again, but for a file it didn't name (#2346).
    pub fn clears(&self, on: &WaitOn) -> bool {
        self.not_overlaps.iter().any(|cleared| {
            cleared.wait == on.wait
                && on.files.iter().all(|file| {
                    cleared
                        .files
                        .iter()
                        .any(|named| waits::same_file(named, file))
                })
        })
    }

    /// Whether its owner cleared its wait for `wait` as not a real overlap (#2346), and the plan
    /// hasn't waited for that again since. Until the plan's watch over its waits drops such a
    /// wait (see [`RunPauses::drop_cleared`]), it still holds the plan, but its card no longer
    /// shows it.
    pub fn cleared(&self, wait: &Wait) -> bool {
        self.not_overlaps
            .iter()
            .any(|cleared| cleared.wait == *wait)
    }

    /// Why its wait for `wait` ended before the plan it was for did, if it did (#4172).
    pub fn settled_by(&self, wait: &Wait) -> Option<&str> {
        self.settled
            .iter()
            .find(|settled| settled.wait == *wait)
            .map(|settled| settled.why.as_str())
    }

    /// Only the pauses, without merge holds.
    pub fn pauses_only(&self) -> Self {
        Self {
            plan: self.plan.clone(),
            steps: self.steps.clone(),
            ..Self::default()
        }
    }
}

type KeepPauses = Arc<dyn Fn(&Paused) + Send + Sync>;

/// A plan run's pauses (see [`Paused`]): its owner changes them, its runner waits on them.
/// Each change is handed to the function [`RunPauses::set_keep`] gave, which saves it.
#[derive(Clone)]
pub struct RunPauses {
    tx: Arc<tokio::sync::watch::Sender<Paused>>,
    changing: Arc<Mutex<()>>,
    /// See [`RunPauses::in_turn`].
    turn: Arc<Mutex<()>>,
    keep: Arc<Mutex<Option<KeepPauses>>>,
}

impl std::fmt::Debug for RunPauses {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("RunPauses").field(&self.now()).finish()
    }
}

impl Default for RunPauses {
    fn default() -> Self {
        Self::new(Paused::default())
    }
}

impl RunPauses {
    pub fn new(paused: Paused) -> Self {
        Self {
            tx: Arc::new(tokio::sync::watch::Sender::new(paused)),
            changing: Arc::default(),
            turn: Arc::default(),
            keep: Arc::default(),
        }
    }

    /// Held by who pauses or resumes until that is audited and said, so the records of a run's
    /// pauses are in the order they were made.
    pub(crate) fn in_turn(&self) -> std::sync::MutexGuard<'_, ()> {
        self.turn.lock().unwrap()
    }

    /// What is paused now.
    pub fn now(&self) -> Paused {
        self.tx.borrow().clone()
    }

    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<Paused> {
        self.tx.subscribe()
    }

    /// Has `keep` save what is paused now, then each change (never two at once).
    pub fn set_keep(&self, keep: impl Fn(&Paused) + Send + Sync + 'static) {
        let _changing = self.changing.lock().unwrap();
        keep(&self.now());
        *self.keep.lock().unwrap() = Some(Arc::new(keep));
    }

    fn change(&self, f: impl FnOnce(&mut Paused) -> bool) -> bool {
        let _changing = self.changing.lock().unwrap();
        if !self.tx.send_if_modified(f) {
            return false;
        }
        let now = self.now();
        let keep = self.keep.lock().unwrap().clone();
        if let Some(keep) = keep {
            keep(&now);
        }
        true
    }

    /// Pauses the plan; false if it already was.
    pub fn pause_plan(&self, by: &str) -> bool {
        self.pause_plan_as(Pause::now(by), None)
    }

    /// [`Self::pause_plan`], keeping `pause`: who asked, and from where (#4359), and `record`
    /// with it until that is audited (see [`Self::pause_audited`]).
    pub(crate) fn pause_plan_as(
        &self,
        pause: Pause,
        record: Option<&crate::audit::PlanPauseRecord>,
    ) -> bool {
        self.change(|p| {
            if p.plan.is_some() {
                return false;
            }
            p.plan = Some(pause);
            p.unaudited_pauses.extend(record.cloned());
            true
        })
    }

    /// Resumes the plan; false if it wasn't paused.
    pub fn resume_plan(&self) -> bool {
        self.resume_plan_as(None)
    }

    /// [`Self::resume_plan`], keeping `record` until it is audited.
    pub(crate) fn resume_plan_as(&self, record: Option<&crate::audit::PlanPauseRecord>) -> bool {
        self.change(|p| {
            if p.plan.take().is_none() {
                return false;
            }
            p.unaudited_pauses.extend(record.cloned());
            true
        })
    }

    /// Pauses step `id`; false if it already was.
    pub fn pause_step(&self, id: &str, by: &str) -> bool {
        self.pause_step_as(id, Pause::now(by), None)
    }

    /// [`Self::pause_step`], keeping `pause` and `record` as [`Self::pause_plan_as`] does.
    pub(crate) fn pause_step_as(
        &self,
        id: &str,
        pause: Pause,
        record: Option<&crate::audit::PlanPauseRecord>,
    ) -> bool {
        self.change(|p| {
            if p.steps.contains_key(id) {
                return false;
            }
            p.steps.insert(id.to_owned(), pause);
            p.unaudited_pauses.extend(record.cloned());
            true
        })
    }

    /// Resumes step `id`; false if it wasn't paused.
    pub fn resume_step(&self, id: &str) -> bool {
        self.resume_step_as(id, None)
    }

    /// [`Self::resume_step`], keeping `record` until it is audited.
    pub(crate) fn resume_step_as(
        &self,
        id: &str,
        record: Option<&crate::audit::PlanPauseRecord>,
    ) -> bool {
        self.change(|p| {
            if p.steps.remove(id).is_none() {
                return false;
            }
            p.unaudited_pauses.extend(record.cloned());
            true
        })
    }

    /// Notes that `record`, kept with the pause or resume it is of, was audited.
    pub(crate) fn pause_audited(&self, record: &crate::audit::PlanPauseRecord) {
        self.change(|p| {
            let at = p.unaudited_pauses.iter().position(|kept| kept == record);
            at.map(|at| p.unaudited_pauses.remove(at)).is_some()
        });
    }

    /// Holds step `id`'s merge (#1125); false if it already was.
    pub fn hold_merge(&self, id: &str, by: &str) -> bool {
        self.hold_merge_from(id, by, None)
    }

    /// [`Self::hold_merge`], asked from `from` (#1198), which the hold keeps.
    pub fn hold_merge_from(
        &self,
        id: &str,
        by: &str,
        from: Option<crate::audit::MergeHoldFrom>,
    ) -> bool {
        self.change(|p| {
            if p.merge_holds.contains_key(id) {
                return false;
            }
            p.merge_holds.insert(
                id.to_owned(),
                Pause {
                    from,
                    ..Pause::now(by)
                },
            );
            true
        })
    }

    /// Releases step `id`'s merge hold; false if it wasn't held.
    pub fn release_merge(&self, id: &str) -> bool {
        self.change(|p| p.merge_holds.remove(id).is_some())
    }

    /// Asks the boss to try again the merge of step `id` it left to its owner (#1132); false
    /// if that was asked already.
    pub fn retry_merge(&self, id: &str) -> bool {
        self.change(|p| p.merge_retries.insert(id.to_owned()))
    }

    /// Asks the boss to try again the merge of step `id` it left to its owner, of head `head`
    /// alone, as its card showed it (#2623): a later head isn't merged on this ask. False if
    /// that was asked already, for that head.
    pub fn retry_merge_of(&self, id: &str, head: &str) -> bool {
        self.change(|p| {
            let head_changed =
                p.merge_retry_heads.insert(id.to_owned(), head.to_owned()) != Some(head.to_owned());
            p.merge_retries.insert(id.to_owned()) || head_changed
        })
    }

    /// Takes up the request to try step `id`'s merge again: none if there was none, else the
    /// head it was asked for, if it named one.
    pub(crate) fn take_merge_retry(&self, id: &str) -> Option<Option<String>> {
        if !self.tx.borrow().merge_retries.contains(id) {
            return None;
        }
        let mut head = None;
        let taken = self.change(|p| {
            head = p.merge_retry_heads.remove(id);
            p.merge_retries.remove(id)
        });
        taken.then_some(head)
    }

    /// Releases step `id`'s pull request from the merge hold of failing main's issue `issue`
    /// (#1879, Merge anyway); false if it was released from it already.
    pub fn merge_anyway(&self, id: &str, issue: u64) -> bool {
        self.change(|p| {
            let had_head = p.merged_anyway_heads.remove(id).is_some();
            p.merged_anyway.insert(id.to_owned(), issue) != Some(issue) || had_head
        })
    }

    /// [`Self::merge_anyway`] where a project's or a repository's setting keeps the merge with
    /// its owner (#4620): the boss makes it for them, of ready head `head` alone, as its card
    /// showed it. False if they asked for that already.
    pub fn merge_anyway_of(&self, id: &str, issue: u64, head: &str) -> bool {
        self.change(|p| {
            let head_changed = p
                .merged_anyway_heads
                .insert(id.to_owned(), head.to_owned())
                .as_deref()
                != Some(head);
            p.merged_anyway.insert(id.to_owned(), issue) != Some(issue) || head_changed
        })
    }

    /// The issue of a failing main whose merge hold step `id`'s owner released it from.
    pub fn merged_anyway(&self, id: &str) -> Option<u64> {
        self.tx.borrow().merged_anyway.get(id).copied()
    }

    /// The ready head step `id`'s owner asked the boss to merge for them, though a setting keeps
    /// the merge with them (see [`Self::merge_anyway_of`]).
    pub fn merged_anyway_head(&self, id: &str) -> Option<String> {
        self.tx.borrow().merged_anyway_heads.get(id).cloned()
    }

    /// Drops step `id`'s click that was for head `head`, or that named none: whether there was
    /// one.
    pub(crate) fn drop_merge_anyway(&self, id: &str, head: Option<&str>) -> bool {
        self.change(|p| {
            if p.merged_anyway_heads.get(id).map(String::as_str) != head {
                return false;
            }
            p.merged_anyway_heads.remove(id);
            p.merged_anyway.remove(id).is_some()
        })
    }

    /// Has step `id`'s click only release it from main's hold, as no setting keeps its merge
    /// with its owner any more: one made later finds no click to go by.
    pub(crate) fn unbind_merge_anyway(&self, id: &str) {
        self.change(|p| p.merged_anyway_heads.remove(id).is_some());
    }

    /// Notes its owner's approval of step `id`'s `.proofkin/` change (#3040, Merge as owner);
    /// false if they approved that change already, at the same head and base. An approval of
    /// the same change at another revision replaces the earlier one, which no longer confirms
    /// the card.
    pub fn approve_owner_merge(&self, id: &str, approval: OwnerMergeApproval) -> bool {
        self.change(|p| {
            let same = p.owner_merges.get(id).is_some_and(|kept| {
                kept.diff_hash == approval.diff_hash
                    && kept.head == approval.head
                    && kept.base == approval.base
                    && kept.base_commit == approval.base_commit
            });
            if !same {
                p.owner_merges.insert(id.to_owned(), approval);
            }
            !same
        })
    }

    /// Its owner's approval of step `id`'s `.proofkin/` change, if any.
    pub fn owner_merge(&self, id: &str) -> Option<OwnerMergeApproval> {
        self.tx.borrow().owner_merges.get(id).cloned()
    }

    pub(crate) fn record_handled(&self, decision: HandledReviews) {
        self.change(|p| {
            p.marked_handled.push(decision);
            true
        });
    }

    /// Records the owner's reply in a review thread (#4455): `posted` now, or found there
    /// already, when an earlier record of it only takes over whether its round is `unasked`.
    pub(crate) fn record_replied(&self, reply: HandledReviews, posted: bool) {
        self.change(|p| {
            let mut kept = p.replied_reviews.iter_mut().rev();
            if let Some(kept) = kept.find(|kept| !posted && kept.same_reply(&reply)) {
                let changed = kept.unasked != reply.unasked;
                kept.unasked = reply.unasked;
                return changed;
            }
            p.replied_reviews.push(reply);
            true
        });
    }

    /// Whether `reply` was posted by a request that then failed to ask for its round.
    pub(crate) fn reply_unasked(&self, reply: &HandledReviews) -> bool {
        let paused = self.tx.borrow();
        let mut kept = paused.replied_reviews.iter().rev();
        kept.find(|kept| kept.same_reply(reply))
            .is_some_and(|kept| kept.unasked)
    }

    /// Drops its owner's approval of step `id`'s `.proofkin/` change, which no longer is what
    /// the pull request changes there: what was dropped.
    pub(crate) fn drop_owner_merge(&self, id: &str) -> Option<OwnerMergeApproval> {
        let dropped = self.owner_merge(id)?;
        self.change(|p| p.owner_merges.remove(id).is_some())
            .then_some(dropped)
    }

    /// Holds step `id`'s merge for its plan's `merge=hold`, once per run: false if it was
    /// held so before (and maybe released since), or is held already.
    pub fn hold_planned(&self, id: &str, by: &str) -> bool {
        self.change(|p| {
            if !p.planned_holds.insert(id.to_owned()) {
                return false;
            }
            p.merge_holds
                .entry(id.to_owned())
                .or_insert_with(|| Pause::now(by));
            true
        })
    }

    /// Who held step `id`'s merge, and when.
    pub fn merge_hold(&self, id: &str) -> Option<Pause> {
        self.tx.borrow().merge_holds.get(id).cloned()
    }

    /// What step `id`'s pull request was last told of its hold.
    pub fn merge_told(&self, id: &str) -> Option<HoldTold> {
        self.tx.borrow().merge_told.get(id).cloned()
    }

    /// Notes what step `id`'s pull request was told.
    pub fn set_merge_told(&self, id: &str, told: HoldTold) {
        self.change(|p| p.merge_told.insert(id.to_owned(), told.clone()) != Some(told));
    }

    pub fn plan_paused(&self) -> bool {
        self.tx.borrow().plan.is_some()
    }

    pub fn step_paused(&self, id: &str) -> bool {
        self.tx.borrow().steps.contains_key(id)
    }

    /// Whether step `id` may do nothing now: the plan or the step is paused, or the plan
    /// waits.
    pub fn holds(&self, id: &str) -> bool {
        self.tx.borrow().holds(id)
    }

    pub(super) fn any(&self) -> bool {
        let paused = self.tx.borrow();
        paused.holds_plan() || !paused.steps.is_empty()
    }

    /// What the plan waits for now (see [`Paused::waits`]).
    pub fn waits(&self) -> Vec<WaitOn> {
        self.tx.borrow().waits.clone()
    }

    /// Holds the plan until what `on` waits for is met as well, and drops the overlaps it
    /// settles; false if the plan waits for it already, but for a wait its owner cleared as not
    /// a real overlap that is still to be dropped: `on` takes its place. `on` names the files
    /// that make it wait (#2034) and what made the guesses that the plans change them (#2346);
    /// one that names no files takes those of the overlaps it settles, with their guesses.
    /// Waited for again, it is no longer one its owner cleared.
    pub fn wait_for(&self, on: WaitOn) -> bool {
        self.wait_for_audited(on, None)
    }

    /// [`Self::wait_for`], asked by hand: keeps `record` with the wait until it is audited (see
    /// [`Self::wait_audited`]).
    pub(crate) fn wait_for_audited(
        &self,
        mut on: WaitOn,
        record: Option<&crate::audit::PlanWaitRecord>,
    ) -> bool {
        self.change(|p| {
            let at = p.waits.iter().position(|w| w.wait == on.wait);
            if at.is_some() && !p.cleared(&on.wait) {
                return false;
            }
            if on.files.is_empty() {
                for overlap in p.overlaps.iter().filter(|o| o.waited_by(&on.wait)) {
                    for file in &overlap.files {
                        if !on.files.contains(file) {
                            on.files.push(file.clone());
                        }
                    }
                    for guess in &overlap.guesses {
                        if !on.guesses.contains(guess) {
                            on.guesses.push(guess.clone());
                        }
                    }
                }
            }
            p.overlaps.retain(|o| !o.waited_by(&on.wait));
            p.met.retain(|met| *met != on.wait);
            p.settled.retain(|settled| settled.wait != on.wait);
            p.not_overlaps.retain(|cleared| cleared.wait != on.wait);
            match at {
                Some(at) => p.waits[at] = on,
                None => p.waits.push(on),
            }
            p.unaudited_waits.extend(record.cloned());
            true
        })
    }

    /// Notes that `record`, kept with the change to the waits it is of, was audited.
    pub(crate) fn wait_audited(&self, record: &crate::audit::PlanWaitRecord) {
        self.change(|p| {
            let at = p.unaudited_waits.iter().position(|kept| kept == record);
            at.map(|at| p.unaudited_waits.remove(at)).is_some()
        });
    }

    /// Lets the plan start without waiting any more; false if it didn't wait.
    pub fn stop_waiting(&self) -> bool {
        self.release_waits(None, None)
    }

    /// Its owner's **Not a real overlap** on its wait for `wait` (#2346): keeps that wait in
    /// [`Paused::not_overlaps`]. The plan's watch over its waits then drops it, once the check
    /// at the plan's start has run if nothing else holds the plan, and that check doesn't make
    /// it wait for the same again (see [`Paused::clears`]). False if the plan doesn't wait for
    /// it, its owner cleared it already, or it isn't a wait for an overlap: it names no files
    /// that make the plan wait, as a `wait:` line of the plan's own.
    pub fn not_overlapping(&self, wait: &Wait) -> bool {
        self.release_waits(Some(wait), None)
    }

    /// Capture the waits and checkpoint their release in the same change that wakes the
    /// runner. The watcher may have met a wait or still be dropping a cleared overlap.
    pub(crate) fn release_waits(
        &self,
        only: Option<&Wait>,
        record: Option<&mut crate::audit::PlanWaitRecord>,
    ) -> bool {
        self.change(|p| {
            let waits = if let Some(wait) = only {
                if p.cleared(wait) {
                    return false;
                }
                let found = p.waits.iter().find(|on| on.wait == *wait);
                let Some(on) = found.filter(|on| !on.files.is_empty()).cloned() else {
                    return false;
                };
                p.not_overlaps.push(on);
                vec![wait.clone()]
            } else {
                let waits: Vec<_> = p
                    .waits
                    .iter()
                    .filter(|on| !p.cleared(&on.wait))
                    .map(|on| on.wait.clone())
                    .collect();
                if waits.is_empty() {
                    return false;
                }
                p.waits.clear();
                waits
            };
            if let Some(record) = record {
                record.waits = waits;
                for wait in &record.waits {
                    p.released_waits.push(crate::runs::ReleasedWait {
                        wait: wait.clone(),
                        action: record.plan_wait,
                        by: record.by.clone(),
                        from: record.from,
                        ts_ms: record.ts_ms,
                    });
                }
                p.unaudited_waits.push(record.clone());
            }
            true
        })
    }

    /// Drops the waits its owner cleared as not a real overlap ([`Self::not_overlapping`]) and
    /// hasn't had the plan wait for again since: those it dropped.
    pub fn drop_cleared(&self) -> Vec<Wait> {
        let mut dropped = Vec::new();
        self.change(|p| {
            let (cleared, kept): (Vec<WaitOn>, Vec<WaitOn>) = std::mem::take(&mut p.waits)
                .into_iter()
                .partition(|on| p.cleared(&on.wait));
            p.waits = kept;
            dropped = cleared.into_iter().map(|on| on.wait).collect();
            !dropped.is_empty()
        });
        dropped
    }

    /// Whether what its owner cleared as not a real overlap covers `on` (see
    /// [`Paused::clears`]).
    pub fn clears(&self, on: &WaitOn) -> bool {
        self.tx.borrow().clears(on)
    }

    /// Takes in what each wait's dependency is now: a met wait no longer holds the plan, the
    /// others say why it still waits. Gives the waits met now and the texts of those that
    /// newly wait for the owner.
    pub fn saw(&self, seen: Vec<(Wait, waits::Status)>) -> (Vec<Wait>, Vec<String>) {
        let mut met = Vec::new();
        let mut blocked = Vec::new();
        self.change(|p| {
            let mut changed = false;
            for (wait, status) in seen {
                // The owner may have cleared this overlap while the watcher was looking.
                if p.cleared(&wait) {
                    continue;
                }
                let Some(at) = p.waits.iter().position(|w| w.wait == wait) else {
                    continue;
                };
                if let waits::Status::Settled(why) = &status {
                    // The owner may have cleared it and asked for it by hand (Run after it)
                    // meanwhile: that wait is for all of the plan.
                    if !p.waits[at].is_overlap() {
                        continue;
                    }
                    p.settled.push(SettledWait {
                        wait: wait.clone(),
                        why: why.clone(),
                    });
                }
                let (text, is_blocked) = match status {
                    waits::Status::Met | waits::Status::Settled(_) => {
                        p.waits.remove(at);
                        if !p.met.contains(&wait) {
                            p.met.push(wait.clone());
                        }
                        met.push(wait);
                        changed = true;
                        continue;
                    }
                    waits::Status::Waiting(text) => (text, false),
                    waits::Status::Blocked(text) => (text, true),
                };
                let on = &mut p.waits[at];
                if is_blocked && !on.blocked {
                    blocked.push(text.clone());
                }
                if on.text != text || on.blocked != is_blocked {
                    on.text = text;
                    on.blocked = is_blocked;
                    changed = true;
                }
            }
            changed
        });
        (met, blocked)
    }

    /// Shows `overlaps` on the plan's card in place of those it showed, but those its waits
    /// settle.
    pub fn set_overlaps(&self, mut overlaps: Vec<Overlap>) {
        self.change(|p| {
            overlaps.retain(|o| !p.waits.iter().any(|w| o.waited_by(&w.wait)));
            if p.overlaps == overlaps {
                return false;
            }
            p.overlaps = overlaps;
            true
        });
    }

    /// Shows only what `still` leaves of the overlaps the plan's card shows now (#5226).
    pub fn keep_overlaps(&self, still: impl FnOnce(&[Overlap]) -> Vec<Overlap>) {
        self.change(|p| {
            let left = still(&p.overlaps);
            if p.overlaps == left {
                return false;
            }
            p.overlaps = left;
            true
        });
    }

    /// A flag that is true while step `id` [`holds`](Self::holds), and the future that keeps
    /// it so (it never ends: run it beside what reads the flag).
    pub(super) fn hold_flag(
        &self,
        id: &str,
    ) -> (
        tokio::sync::watch::Receiver<bool>,
        impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        let (tx, rx) = tokio::sync::watch::channel(self.holds(id));
        let mut changes = self.subscribe();
        let id = id.to_owned();
        let forward = async move {
            loop {
                let held = changes.borrow_and_update().holds(&id);
                tx.send_if_modified(|was| std::mem::replace(was, held) != held);
                if changes.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        };
        (rx, forward)
    }
}

/// Holds every merge of `profile`'s plan runs for `by`, or with `frozen` false releases them
/// (#1125; merges held one by one stay held): the record to audit, or none if it already was
/// so. The caller sets where it came from (`from`, #1198).
pub fn freeze_merges(
    profile: &crate::profile::Profile,
    frozen: bool,
    by: &str,
) -> Result<Option<crate::audit::MergeHoldRecord>> {
    if !profile.set_plan_merge_freeze(frozen.then_some(by))? {
        return Ok(None);
    }
    Ok(Some(crate::audit::MergeHoldRecord {
        ts_ms: merge_queue::now_ms(),
        merge_hold: if frozen {
            crate::audit::MergeHoldEvent::Freeze
        } else {
            crate::audit::MergeHoldEvent::Thaw
        },
        by: by.to_owned(),
        from: None,
        run: None,
        step: None,
        pull: None,
        carried: None,
    }))
}

/// Where a plan run's steps that hadn't started were moved, by step (#1050): by their
/// owner (Move to…, `proofkin plan move`), or by their fallback (`@peer or #squad`). Kept
/// with the run, so a move holds across restarts.
pub type Moves = BTreeMap<String, Target>;

type KeepMoves = Arc<dyn Fn(&Moves) + Send + Sync>;

/// Who moved a step, and why if they said (#1309): the step's card and its run record say
/// so, with the peer it was moved from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveAsk {
    pub by: String,
    pub why: Option<String>,
}

impl MoveAsk {
    /// "by you from w1: w1 is overloaded": who moved the step from `peer`, and why.
    pub(super) fn said_for(&self, peer: &str) -> String {
        match &self.why {
            Some(why) => format!("by {} from {peer}: {why}", self.by),
            None => format!("by {} from {peer}", self.by),
        }
    }
}

/// A move its owner asked for once a running step's attempt, or a pull request step's round
/// in progress, has ended (#1600): the step goes on on `from` until then, then moves to `to`
/// as a step moved now does, for `ask`; it doesn't move if that attempt or round finished it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveAfter {
    pub to: Target,
    pub ask: MoveAsk,
    /// The peer it runs on.
    pub from: String,
    /// The attempt its model was on when asked, for a step that isn't a pull request step;
    /// none before its peer said (its first).
    pub attempt: Option<u32>,
    /// What ends first, in words: "attempt 1 of 2", "review round 1 of 3".
    pub what: String,
}

impl MoveAfter {
    /// Whether it moves now that its step `step` is in `state`: `Some(true)` once the attempt
    /// or round it waits for has ended (a later attempt began, a pull request step waits for
    /// something again, or the step no longer runs on `from`), `Some(false)` while that runs,
    /// and none once the step ended: that attempt or round finished it, and it stays.
    pub(super) fn due(&self, step: &Step, state: Option<&StepState>) -> Option<bool> {
        match state? {
            state if state.finished() => None,
            StepState::Running { peer, progress } if *peer == self.from => {
                Some(progress.as_ref().is_some_and(|progress| {
                    if step.pr {
                        progress.waiting.is_some()
                    } else {
                        progress
                            .attempt
                            .is_some_and(|attempt| attempt > self.attempt.unwrap_or(1))
                    }
                }))
            }
            _ => Some(true),
        }
    }

    /// What its step's card says until it moves: "moves to @w2 once attempt 1 of 2 ends
    /// (moved by you)".
    pub(super) fn note(&self) -> String {
        format!(
            "moves to {} once {} ends (moved by {})",
            self.to, self.what, self.ask.by
        )
    }
}

/// Moves the running steps of `plan` its owner moved once their attempt or round ends
/// (#1600), as `states` has them: one whose attempt or round has ended moves now, as one moved
/// now does (see [`RunMoves::move_step_for`]); one that attempt or round finished stays where
/// it ran; one still on it says on its card where it goes then, `show` showing its state.
pub(super) fn move_after_attempts(
    moves: &RunMoves,
    plan: &Plan,
    states: &mut BTreeMap<String, StepState>,
    mut show: impl FnMut(&str, &StepState),
) {
    for (id, after) in moves.afters() {
        let step = plan.steps.iter().find(|step| step.id == id);
        match step.and_then(|step| after.due(step, states.get(&id))) {
            Some(true) => {
                moves.take_after(&id);
                moves.move_step_for(&id, after.to, after.ask);
            }
            Some(false) => {
                let note = after.note();
                if let Some(StepState::Running {
                    progress: Some(progress),
                    ..
                }) = states.get_mut(&id)
                    && !progress.text.contains(&note)
                {
                    progress.text = format!("{}; {note}", progress.text);
                    show(&id, &states[&id]);
                }
            }
            None => {
                moves.take_after(&id);
            }
        }
    }
}

/// A plan run's moves (see [`Moves`]): its owner or its runner changes them, its runner
/// follows them. Each change is handed to the function [`RunMoves::set_keep`] gave.
#[derive(Clone)]
pub struct RunMoves {
    tx: Arc<tokio::sync::watch::Sender<Moves>>,
    changing: Arc<Mutex<()>>,
    keep: Arc<Mutex<Option<KeepMoves>>>,
    /// Who asked for the moves not applied yet, by step (#1309).
    asks: Arc<Mutex<HashMap<String, MoveAsk>>>,
    /// Why each running pull request step can't move with the open pull request it follows,
    /// by step, as its runner says (#1519): Move to… refuses it up front.
    pull_refusals: Arc<Mutex<HashMap<String, String>>>,
    /// The moves asked for once a running step's attempt or round ends, by step (#1600).
    /// Not kept with the run: after a restart, the step stays where it runs.
    after: Arc<Mutex<HashMap<String, MoveAfter>>>,
    /// The running steps to start again on the peer they run on (#4360), until the runner takes
    /// them. Not kept with the run: after a restart, the step goes on where it runs.
    again: Arc<Mutex<BTreeSet<String>>>,
}

impl std::fmt::Debug for RunMoves {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("RunMoves").field(&self.now()).finish()
    }
}

impl Default for RunMoves {
    fn default() -> Self {
        Self::new(Moves::new())
    }
}

impl RunMoves {
    pub fn new(moves: Moves) -> Self {
        Self {
            tx: Arc::new(tokio::sync::watch::Sender::new(moves)),
            changing: Arc::default(),
            keep: Arc::default(),
            asks: Arc::default(),
            pull_refusals: Arc::default(),
            after: Arc::default(),
            again: Arc::default(),
        }
    }

    /// Moves step `id` to `to` for `ask` (#1309): a running step stops on its peer and runs
    /// there, and its card and run record say who moved it, from where and why. False if it
    /// already goes there. It takes the place of a move asked for once its attempt ends.
    pub fn move_step_for(&self, id: &str, to: Target, ask: MoveAsk) -> bool {
        let before = self.asks.lock().unwrap().insert(id.to_owned(), ask);
        let moved = self.move_step(id, to);
        if moved {
            self.after.lock().unwrap().remove(id);
        } else {
            let mut asks = self.asks.lock().unwrap();
            match before {
                Some(before) => asks.insert(id.to_owned(), before),
                None => asks.remove(id),
            };
        }
        moved
    }

    /// Starts running step `id` again on `to`, the peer it runs on, for `ask` (#4360): its
    /// attempt there stops first, and its card and run record say who moved it, from where and
    /// why, as for a move. It takes the place of a move asked for once its attempt ends.
    pub fn start_again_for(&self, id: &str, to: Target, ask: MoveAsk) {
        let _changing = self.changing.lock().unwrap();
        self.asks.lock().unwrap().insert(id.to_owned(), ask);
        self.after.lock().unwrap().remove(id);
        self.tx.send_modify(|moves| {
            moves.insert(id.to_owned(), to);
            self.again.lock().unwrap().insert(id.to_owned());
        });
        self.keep_now();
    }

    /// Where each moved step goes now, and the steps to start again where they run (#4360),
    /// once: the runner takes them as it applies them.
    pub(super) fn take(&self) -> (Moves, BTreeSet<String>) {
        let moves = self.tx.borrow();
        let again = std::mem::take(&mut *self.again.lock().unwrap());
        (moves.clone(), again)
    }

    /// Moves running step `id` once the attempt or round `after` names ends (#1600): it goes
    /// on where it runs until then, then moves as [`Self::move_step_for`] moves it, unless
    /// that attempt or round finished it. False if that move is already asked for.
    pub fn move_after(&self, id: &str, after: MoveAfter) -> bool {
        {
            let mut asked = self.after.lock().unwrap();
            if asked.get(id).is_some_and(|before| before.to == after.to) {
                return false;
            }
            asked.insert(id.to_owned(), after);
        }
        // Its runner looks at it now: its card says so, and the attempt may have ended.
        self.tx.send_modify(|_| {});
        true
    }

    /// The move asked for once running step `id`'s attempt or round ends, if any (#1600).
    pub fn after_of(&self, id: &str) -> Option<MoveAfter> {
        self.after.lock().unwrap().get(id).cloned()
    }

    /// Every move asked for once a running step's attempt or round ends, by step.
    fn afters(&self) -> HashMap<String, MoveAfter> {
        self.after.lock().unwrap().clone()
    }

    /// Drops the move asked for once step `id`'s attempt or round ends.
    fn take_after(&self, id: &str) -> Option<MoveAfter> {
        self.after.lock().unwrap().remove(id)
    }

    /// Who asked for step `id`'s latest move, once: the runner takes it as it applies it.
    pub(super) fn take_ask(&self, id: &str) -> Option<MoveAsk> {
        self.asks.lock().unwrap().remove(id)
    }

    /// Why running pull request step `id` can't move with the open pull request it follows,
    /// if its runner says so (#1519): the pull request can't be taken over elsewhere, so the
    /// step keeps running where it is.
    pub fn pull_refusal(&self, id: &str) -> Option<String> {
        self.pull_refusals.lock().unwrap().get(id).cloned()
    }

    /// Says why running pull request step `id` can't move with the open pull request it
    /// follows (#1519), or, with none, that nothing keeps it from moving with it.
    pub(crate) fn set_pull_refusal(&self, id: &str, why: Option<String>) {
        let mut refusals = self.pull_refusals.lock().unwrap();
        match why {
            Some(why) => refusals.insert(id.to_owned(), why),
            None => refusals.remove(id),
        };
    }

    /// Where each moved step goes now.
    pub fn now(&self) -> Moves {
        self.tx.borrow().clone()
    }

    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<Moves> {
        self.tx.subscribe()
    }

    /// Has `keep` save the moves now, then each change (never two at once).
    pub fn set_keep(&self, keep: impl Fn(&Moves) + Send + Sync + 'static) {
        let _changing = self.changing.lock().unwrap();
        keep(&self.now());
        *self.keep.lock().unwrap() = Some(Arc::new(keep));
    }

    /// Moves step `id` to `to`; false if it already goes there.
    pub fn move_step(&self, id: &str, to: Target) -> bool {
        let _changing = self.changing.lock().unwrap();
        let changed = self.tx.send_if_modified(|moves| {
            if moves.get(id) == Some(&to) {
                return false;
            }
            moves.insert(id.to_owned(), to);
            true
        });
        if changed {
            self.keep_now();
        }
        changed
    }

    /// Has the moves saved as they are now.
    fn keep_now(&self) {
        let now = self.now();
        let keep = self.keep.lock().unwrap().clone();
        if let Some(keep) = keep {
            keep(&now);
        }
    }
}

/// Why step `step` of `plan` can't move to `to` (Move to…, #1050), with `peers` connected:
/// it must be a step a model runs on a peer (not a sign-off, team, availability or
/// `@workiq` step, nor one with `pin=own`, #3053), and `to` must be able to run it (provider,
/// folder, checks and access),
/// and the pull request steps that open its branch with it. A pull request step moves once
/// its pull request (`pull`) is open, to a place that can take it over (#1309).
pub fn move_refusal(
    plan: &Plan,
    step: &Step,
    to: &Target,
    peers: &[PeerInfo],
    squads: &SquadStore,
    pull: Option<&crate::pulls::retry::PullRef>,
) -> Option<String> {
    let kind = if step.approve {
        Some("a sign-off waits for its person")
    } else if step.pr && pull.is_none() {
        Some(
            "a pull request step moves once its pull request is open, to take it over; until \
             then it stays with the peer that holds its branch",
        )
    } else if step.team.is_some() {
        Some("a team step needs its lead")
    } else if step.availability.is_some() {
        Some("an availability step changes its own peer")
    } else if step.is_workiq() {
        Some("a @workiq step is asked of Work IQ")
    } else if step.pin.own {
        Some("pin=own keeps it on the peer it names")
    } else {
        None
    };
    if let Some(why) = kind {
        return Some(format!("step {} can't move: {why}", step.id));
    }
    if let (true, Some(pull)) = (step.pr, pull) {
        let refusal = |peer: &PeerInfo| takeover_refusal(step, pull, peer);
        return place_refusal(to, peers, squads, &refusal);
    }
    // The pull request steps that open its branch go with it to the peer that makes it.
    let follow: Vec<&Step> = plan
        .steps
        .iter()
        .filter(|pr| pr.pr && pr_branch_sources(plan, pr).iter().any(|s| s.id == step.id))
        .collect();
    let refusal = |peer: &PeerInfo| {
        unable(step, peer).or_else(|| {
            follow.iter().find_map(|pr| {
                unable(pr, peer).map(|why| format!("for pull request step {} ({why})", pr.id))
            })
        })
    };
    place_refusal(to, peers, squads, &refusal)
}

/// Why `to` can't take a moved step, where `refusal` says why a peer can't.
fn place_refusal(
    to: &Target,
    peers: &[PeerInfo],
    squads: &SquadStore,
    refusal: &dyn Fn(&PeerInfo) -> Option<String>,
) -> Option<String> {
    match to {
        Target::Workiq => Some("a step moves to a peer or a squad, not @workiq".to_owned()),
        Target::Peer(name) if name == "me" => {
            Some("@me can only approve; a step moves to a peer or a squad".to_owned())
        }
        Target::Peer(name) => match peers.iter().find(|p| &p.name == name) {
            None => Some(format!("{name} is not connected")),
            Some(peer) => refusal(peer),
        },
        Target::Squad(name) => match squads.online(name, peers) {
            None => Some(format!("there is no squad #{name}")),
            Some(online) if online.is_empty() => Some(format!("no member of #{name} is online")),
            Some(online) => {
                let reasons: Vec<String> = online.iter().filter_map(|p| refusal(p)).collect();
                (reasons.len() == online.len()).then(|| {
                    format!(
                        "no online member of #{name} can run it: {}",
                        reasons.join("; ")
                    )
                })
            }
        },
    }
}

/// Why `peer` can't take over pull request `pull` of moved pull request step `step`
/// (#1309): the step's folder there must take over pull requests (pull requests, worktrees
/// and edit access) and be linked to the pull request's repository, as a resumed run's
/// takeover needs.
fn takeover_refusal(
    step: &Step,
    pull: &crate::pulls::retry::PullRef,
    peer: &PeerInfo,
) -> Option<String> {
    use crate::llm::Access;
    let folder = step.share.as_deref().unwrap_or_default();
    let Some(share) = peer.shares.iter().find(|s| s.name == folder) else {
        return Some(format!(
            "{} shares no folder '{folder}' with you, so it can't take over pull request #{}",
            peer.name, pull.number
        ));
    };
    let takes = share.pull_request_takeover
        && share.pull_requests
        && share.worktrees
        && share.access >= Access::WorkspaceWrite;
    if !takes {
        return Some(format!(
            "folder '{folder}' on {} doesn't take over pull requests (it needs pull requests, \
             worktrees and edit access)",
            peer.name
        ));
    }
    let linked = share
        .repo_parts()
        .is_some_and(|(host, slug)| pull.in_repo(host, slug));
    (!linked).then(|| {
        format!(
            "folder '{folder}' on {} isn't linked to the repository of pull request #{}",
            peer.name, pull.number
        )
    })
}

/// Where Move to… sends a step: `@peer` or `#squad`, without a folder (it keeps its own).
pub fn parse_move_target(text: &str) -> Result<Target> {
    let text = text.trim();
    let Some(name) = text.strip_prefix('@').or_else(|| text.strip_prefix('#')) else {
        bail!("say where it goes: @peer or #squad, got {text:?}");
    };
    if name.contains(':') {
        bail!("a moved step keeps its folder: give @peer or #squad without one, got {text:?}");
    }
    validate_name(name).map_err(|_| anyhow!("invalid peer or squad {text:?}"))?;
    Ok(if text.starts_with('@') {
        if name == WORKIQ_TARGET {
            Target::Workiq
        } else {
            Target::Peer(name.to_owned())
        }
    } else {
        Target::Squad(name.to_owned())
    })
}

/// A running step its owner stopped by pausing it (#1035): it waits until resumed.
#[derive(Debug)]
pub struct StepStopped;

impl std::fmt::Display for StepStopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("stopped by its owner until it is resumed")
    }
}

impl std::error::Error for StepStopped {}

/// A running step its owner moved (#1309): its peer was told to stop it (its model and
/// checks; a pull request step's conflict round drops what it changed), and it runs where it
/// moved, with who moved it, from where and why (`why`). A pull request step's review or
/// CI-fix round in progress hands on what it changed and hadn't committed (`round`, #1600),
/// for the peer the step moves to to go on with.
#[derive(Debug)]
pub struct StepMoved {
    pub why: String,
    pub round: Option<Box<crate::pulls::MovedRound>>,
}

impl std::fmt::Display for StepMoved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "moved {}", self.why)
    }
}

impl std::error::Error for StepMoved {}

/// Whether a running step stops on its peer to move (#1309): a step a model runs, but not
/// one making Microsoft 365 changes (none is made again), and a pull request step, which
/// takes its pull request over where it moves.
pub(super) fn stops_to_move(step: &Step) -> bool {
    (step.runs_model() && step.applies_changes().is_none()) || step.pr
}

/// What stops a running step on its peer to move it (#1309): who moved it, from where and why
/// (`why`). It moves only once its peer answered that it stopped if it is a pull request step
/// (`pull`), whose peer hands on its round (#1600), or starts again on the same peer (`again`,
/// #4360), so its attempts never run in its folder at once. `again` fires if its owner moves it
/// to another peer meanwhile, such as when its peer is away and can't answer.
#[derive(Debug)]
pub(super) struct Stop {
    pub why: String,
    pub pull: bool,
    pub again: Option<tokio::sync::oneshot::Receiver<()>>,
}

/// `work`, unless its owner moves the step first (#1309): then [`StepMoved`], and dropping
/// `work` tells its peer to stop. Where the [`Stop`] waits, `work` is told to stop it with
/// `hand_over` instead, which says whether it starts again there (see
/// [`crate::agent::Delegation::stopping`]), and waited for: a pull request step's peer
/// hands on a review or CI-fix round in progress with its answer (#1600). One that finished
/// meanwhile is done (see [`ended_to_start_again`] for one that starts again). One to start
/// again that moves to another peer after all goes on as if it had been moved there first.
pub(super) async fn unless_stopped(
    mut work: Work,
    stop: tokio::sync::oneshot::Receiver<Stop>,
    hand_over: Option<tokio::sync::mpsc::UnboundedSender<bool>>,
) -> Result<Delivered> {
    let Stop { why, pull, again } = tokio::select! {
        result = &mut work => return result,
        Ok(stop) = stop => stop,
    };
    let mut answer = None;
    if let Some(hand_over) = hand_over.filter(|_| pull || again.is_some())
        && hand_over.send(again.is_some()).is_ok()
    {
        if let Some(elsewhere) = again {
            tokio::select! {
                result = &mut work => answer = Some(result),
                Ok(()) = elsewhere => {
                    let _ = hand_over.send(false);
                }
            }
        }
        if answer.is_none() && pull {
            answer = Some(work.await);
        }
    }
    let round = match answer {
        Some(Ok(done)) if done.ok => return Ok(done),
        Some(Ok(stopped)) => stopped.round,
        _ => None,
    };
    Err(StepMoved { why, round }.into())
}

/// How the task of a step its owner started again on the same peer ended (#4360), for `why`:
/// moved, whatever its old attempt answered meanwhile, so a late result changes nothing. A
/// pull request step (`pull`) that finished is done, though: its pull request is merged. One
/// its timeout or a pause ended here just before wasn't stopped by its peer, and ends so.
pub(super) fn ended_to_start_again(
    result: Result<Delivered>,
    pull: bool,
    why: &str,
) -> Result<Delivered> {
    match result {
        Ok(done) if pull && done.ok => Ok(done),
        Err(error)
            if error.is::<StepMoved>() || error.is::<TimedOut>() || error.is::<StepStopped>() =>
        {
            Err(error)
        }
        _ => Err(StepMoved {
            why: why.to_owned(),
            round: None,
        }
        .into()),
    }
}

/// For step `step`, if it stops on its peer to move: the stop [`unless_stopped`] sends its
/// delegation when it waits for its peer's answer, and where its delegation hears it (see
/// [`crate::agent::Delegation::stopping`], #1600, #4360); none for another step.
pub(super) fn hand_over_channel(
    step: &Step,
) -> (
    Option<tokio::sync::mpsc::UnboundedSender<bool>>,
    Option<tokio::sync::mpsc::UnboundedReceiver<bool>>,
) {
    if !stops_to_move(step) {
        return (None, None);
    }
    let (stop, stopped) = tokio::sync::mpsc::unbounded_channel();
    (Some(stop), Some(stopped))
}

/// What moving running pull request step `step` from `from` hands on (#1309): the open pull
/// request it follows there (`pull`, as `from` last said, else the one its task takes over),
/// to take over where it goes as a resumed run's takeover does, with the signed work that
/// task carries (`asked`, #1519) and the repository `from` links the step's folder to.
/// `before` is a takeover of it known already, if any: the pull request it had taken over,
/// or this one as worked out while `from` was connected (see [`keep_handover`]), whose
/// repository holds when `from` no longer says. `why` says who moved it, from where and why.
/// Why it can't, if it can't (#1519): `from` hasn't said yet which pull request it follows,
/// the boss can't hand that on, or `to`, when given, can't take it over (see
/// [`move_refusal`]); then the step keeps running on `from`.
#[allow(clippy::too_many_arguments)]
pub(super) fn moved_takeover(
    agent: &Agent,
    plan: &Plan,
    step: &Step,
    states: &BTreeMap<String, StepState>,
    squads: &SquadStore,
    from: &str,
    to: Option<&Target>,
    pull: Option<&crate::pulls::retry::PullRef>,
    asked: Option<&crate::pulls::PullRequestAsk>,
    before: Option<&crate::resume::ContinuedPull>,
    why: &str,
) -> std::result::Result<crate::resume::ContinuedPull, String> {
    let Some(asked) = asked else {
        return Err("the boss doesn't know which work its pull request carries".to_owned());
    };
    let taken_over = asked.takeover.as_ref().map(|takeover| &takeover.pull);
    let Some(pull) = pull.or(taken_over) else {
        return Err(format!(
            "{from} hasn't said yet which pull request it follows"
        ));
    };
    let peers = agent.peers();
    let repo = peers
        .iter()
        .find(|peer| peer.name == from)
        .and_then(|peer| {
            peer.shares
                .iter()
                .find(|share| Some(&share.name) == step.share.as_ref())
        })
        .and_then(|share| {
            share
                .repo_parts()
                .map(|(host, slug)| (host.to_owned(), slug.to_owned()))
        });
    // "took over the pull request from w1: moved by you: …", naming w1 once.
    let why = why.replacen(&format!(" from {from}"), "", 1);
    let takeover = crate::resume::ContinuedPull::moved(
        plan,
        step,
        states,
        from,
        crate::runs::peer_ids(agent)
            .get(from)
            .and_then(|id| id.parse().ok()),
        pull.clone(),
        repo,
        asked,
        before,
        format!("moved {why}"),
    )?;
    to.and_then(|to| move_refusal(plan, step, to, &peers, squads, Some(pull)))
        .map_or(Ok(takeover), Err)
}

/// Keeps what moving running pull request step `id` hands on, as [`moved_takeover`] just
/// worked it out (#1519): the takeover in `handovers`, for a move once the step's peer has
/// dropped and no longer says which repository its folder is linked to, or why there is
/// none, which Move to… refuses with (see [`RunMoves::pull_refusal`]).
pub(super) fn keep_handover(
    moves: &RunMoves,
    handovers: &mut HashMap<String, crate::resume::ContinuedPull>,
    id: &str,
    handover: std::result::Result<crate::resume::ContinuedPull, String>,
) {
    let refused = match handover {
        Ok(takeover) => {
            handovers.insert(id.to_owned(), takeover);
            None
        }
        Err(why) => {
            handovers.remove(id);
            Some(why)
        }
    };
    moves.set_pull_refusal(id, refused);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::step_clock::StepClock;
    use crate::plan::testing::checked_peers;

    /// Issue #5226: what a plan's card offers in each state of its steps and waits.
    #[test]
    fn a_plan_offers_only_what_its_steps_and_waits_allow() {
        use PlanAction::*;
        let now = PlanNow::default();
        for (now, offered) in [
            (now, vec![Cancel]),
            (
                PlanNow {
                    unstarted: 1,
                    unfinished: 1,
                    ..now
                },
                vec![RunAfter, Pause, Priority, Cancel],
            ),
            (
                PlanNow {
                    unfinished: 2,
                    ..now
                },
                vec![Move, Cancel],
            ),
            (
                PlanNow {
                    unfinished: 1,
                    pull_step_runs: true,
                    ..now
                },
                vec![Pause, Cancel],
            ),
            (
                PlanNow {
                    queues_again: true,
                    ..now
                },
                vec![Priority, Cancel],
            ),
            (
                PlanNow { waits: true, ..now },
                vec![StartWithoutWaiting, NotOverlap, Cancel],
            ),
        ] {
            assert_eq!(plan_actions(&now), offered, "{now:?}");
        }
    }

    #[test]
    fn a_planned_merge_hold_holds_once_and_merge_holds_are_kept_apart_from_pauses() {
        let kept = Arc::new(Mutex::new(Vec::<Paused>::new()));
        let pauses = RunPauses::default();
        let keep = kept.clone();
        pauses.set_keep(move |paused| keep.lock().unwrap().push(paused.clone()));
        assert!(pauses.hold_planned("ship", "you (merge=hold)"));
        assert_eq!(pauses.merge_hold("ship").unwrap().by, "you (merge=hold)");
        assert!(!pauses.hold_merge("ship", "you"), "already held");
        assert!(!pauses.holds("ship"), "a merge hold doesn't pause the step");
        assert!(pauses.now().is_empty() && !pauses.now().is_unset());
        assert!(pauses.release_merge("ship"));
        assert!(!pauses.release_merge("ship"));
        assert!(
            !pauses.hold_planned("ship", "you (merge=hold)"),
            "merge=hold holds only once per run"
        );
        assert!(pauses.merge_hold("ship").is_none());
        assert!(pauses.hold_merge("ship", "you"));
        let last = kept.lock().unwrap().last().cloned().unwrap();
        let again: Paused = serde_json::from_value(serde_json::to_value(&last).unwrap()).unwrap();
        assert_eq!(again, last);
        let restarted = RunPauses::new(again);
        assert_eq!(restarted.merge_hold("ship").unwrap().by, "you");
        assert!(!restarted.hold_planned("ship", "you (merge=hold)"));
        assert!(last.pauses_only().is_unset());
    }

    /// Issue #3366: an approval of the same `.proofkin/` change at a later base replaces an
    /// earlier one that no longer confirms the card; the very same approval again doesn't.
    #[test]
    fn an_owner_approval_of_the_same_change_at_another_base_replaces_the_earlier_one() {
        let pauses = RunPauses::default();
        let approval = |base_commit: &str| OwnerMergeApproval {
            by: "you".into(),
            at: 1,
            head: "h".repeat(40),
            base: "main".into(),
            base_commit: base_commit.into(),
            files: vec![".proofkin/plan-conventions.md".into()],
            diff_hash: "same".into(),
        };
        assert!(pauses.approve_owner_merge("ship", approval("1")));
        assert!(!pauses.approve_owner_merge("ship", approval("1")));
        assert!(pauses.approve_owner_merge("ship", approval("2")));
        assert_eq!(pauses.owner_merge("ship").unwrap().base_commit, "2");
    }

    /// Issue #2454: a run whose record kept no holds has the merge holds its audit log says
    /// it had at its end: each hold of its steps that no release followed, with its who, from
    /// where and since when, and what `merge=hold` held, released or not. A hold or release of
    /// no run counts when it is of a step's pull request, as the run's receipts say it (the web
    /// UI and the lead tools audited them so before #2454). Another run's holds, those of no
    /// run of another pull request or of none, holds of every merge and the holds a resume
    /// carried over don't count; a run the log says nothing of has none.
    #[test]
    fn a_run_saved_without_its_holds_has_the_merge_holds_its_audit_log_says() {
        use crate::audit::{AuditLog, HoldCarried, MergeHoldEvent, MergeHoldFrom, MergeHoldRecord};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        let log = AuditLog::new(path.clone());
        let pr = |n: u64| format!("https://github.com/acme/app/pull/{n}");
        let record = |ts_ms, merge_hold, by: &str, from, run: Option<&str>, step: Option<&str>| {
            MergeHoldRecord {
                ts_ms,
                merge_hold,
                by: by.into(),
                from,
                run: run.map(Into::into),
                step: step.map(Into::into),
                pull: None,
                carried: None,
            }
        };
        // As the web UI and the lead tools audited them before #2454: no run, the pull request.
        let unrun =
            |ts_ms, merge_hold, by: &str, from, step: &str, pull: Option<String>| MergeHoldRecord {
                pull,
                ..record(ts_ms, merge_hold, by, from, None, Some(step))
            };
        let carried = |ts_ms, merge_hold, step: &str| MergeHoldRecord {
            carried: Some(HoldCarried {
                run: "run-0".into(),
                plan: Some(7),
            }),
            ..record(
                ts_ms,
                merge_hold,
                "you",
                Some(MergeHoldFrom::WebUi),
                Some("run-1"),
                Some(step),
            )
        };
        let (planned, web) = (
            super::super::merges::PLANNED_HOLD,
            Some(MergeHoldFrom::WebUi),
        );
        let lead = Some(MergeHoldFrom::Lead);
        let (hold, release) = (MergeHoldEvent::Hold, MergeHoldEvent::Release);
        for held in [
            record(1_000, hold, planned, None, Some("run-1"), Some("ship")),
            unrun(2_000, release, "you", web, "ship", Some(pr(7))),
            unrun(3_000, hold, "lead", lead, "docs", Some(pr(8))),
            unrun(
                4_000,
                hold,
                "you",
                web,
                "ship",
                Some("https://github.com/Acme/app/pull/7/".into()),
            ),
            record(4_500, hold, "you", web, Some("run-1"), Some("gone")),
            unrun(4_600, release, "you", web, "gone", Some(pr(9))),
            record(5_000, hold, "you", web, Some("run-10"), Some("fix")),
            unrun(5_100, hold, "you", web, "ship", Some(pr(70))),
            unrun(5_200, hold, "you", web, "fix", None),
            record(6_000, MergeHoldEvent::Freeze, "you", web, None, None),
            carried(7_000, MergeHoldEvent::StepHold, "ok"),
            carried(8_000, hold, "fix"),
        ] {
            log.record_merge_hold(&held);
        }
        let pulls = BTreeMap::from([
            ("ship".to_owned(), pr(7)),
            ("docs".to_owned(), pr(8)),
            ("gone".to_owned(), pr(9)),
        ]);
        let pause = |by: &str, at, from| Pause {
            by: by.into(),
            at,
            from,
            place: None,
        };
        assert_eq!(
            RunHolds::audited(&path, "run-1", &pulls),
            Some(RunHolds {
                merges: BTreeMap::from([
                    ("docs".into(), pause("lead", 3, lead)),
                    ("ship".into(), pause("you", 4, web)),
                ]),
                steps: BTreeMap::new(),
                planned: ["ship".to_owned()].into(),
                plan: None,
                owner_merges: BTreeMap::new(),
                marked_handled: Vec::new(),
                replied_reviews: Vec::new(),
            })
        );
        assert_eq!(RunHolds::audited(&path, "run-2", &BTreeMap::new()), None);
        assert_eq!(
            RunHolds::audited(&dir.path().join("none.jsonl"), "run-1", &pulls),
            None
        );
    }

    #[test]
    fn releasing_a_wait_again_after_restart_keeps_both_decisions() {
        use crate::audit::{PlanActionFrom, PlanWaitAction, PlanWaitRecord};

        let pauses = RunPauses::default();
        let issue = Wait::parse("#123").unwrap();
        let pull = Wait::parse("acme/app#456").unwrap();
        assert!(pauses.wait_for(WaitOn::new(issue.clone())));
        assert!(pauses.wait_for(WaitOn::new(pull.clone())));
        let mut record = PlanWaitRecord {
            ts_ms: 1234,
            plan_wait: PlanWaitAction::StartNow,
            plan: 7,
            run: "run-1".into(),
            by: "peer alice".into(),
            from: PlanActionFrom::WebUi,
            waits: Vec::new(),
        };
        assert!(pauses.release_waits(None, Some(&mut record)));
        let kept = pauses.now();
        assert!(!kept.is_unset(), "only the releases remain to checkpoint");
        let checkpoint = serde_json::to_vec(&kept).unwrap();
        let restarted = RunPauses::new(serde_json::from_slice(&checkpoint).unwrap());
        assert!(restarted.wait_for(WaitOn::new(pull.clone())));
        record.ts_ms = 5678;
        record.by = "you".into();
        record.from = PlanActionFrom::CommandLine;
        record.plan_wait = PlanWaitAction::StartWithoutWaiting;
        assert!(restarted.release_waits(None, Some(&mut record)));
        let releases = restarted.now().released_waits;
        assert_eq!(releases.len(), 3);
        assert_eq!(releases[0].wait, issue);
        assert_eq!(releases[1].wait, pull);
        assert_eq!(releases[1].by, "peer alice");
        assert_eq!(releases[1].ts_ms, 1234);
        assert_eq!(releases[2].wait, pull);
        assert_eq!(releases[2].by, "you");
        assert_eq!(releases[2].ts_ms, 5678);
    }

    /// Each wait added or released by hand is kept in one write with its audit entry, which
    /// stays until it is noted as audited: a restart in between can still record it.
    #[test]
    fn a_wait_change_is_kept_with_its_audit_entry_until_that_is_written() {
        use crate::audit::{PlanActionFrom, PlanWaitAction, PlanWaitRecord};

        let pauses = RunPauses::default();
        let writes = Arc::new(Mutex::new(Vec::new()));
        let kept = writes.clone();
        pauses.set_keep(move |paused| kept.lock().unwrap().push(paused.clone()));
        let wait = Wait::parse("plan 3").unwrap();
        let added = PlanWaitRecord {
            ts_ms: 1,
            plan_wait: PlanWaitAction::RunAfter,
            plan: 7,
            run: "run-1".into(),
            by: "you".into(),
            from: PlanActionFrom::WebUi,
            waits: vec![wait.clone()],
        };
        let mut released = PlanWaitRecord {
            ts_ms: 2,
            plan_wait: PlanWaitAction::StartNow,
            waits: Vec::new(),
            ..added.clone()
        };
        assert!(pauses.wait_for_audited(WaitOn::new(wait.clone()), Some(&added)));
        assert!(pauses.release_waits(None, Some(&mut released)));
        assert_eq!(released.waits, [wait]);
        pauses.wait_audited(&added);
        pauses.wait_audited(&released);

        let writes = writes.lock().unwrap();
        let left: Vec<_> = writes.iter().map(|p| p.unaudited_waits.clone()).collect();
        assert_eq!(
            left,
            [
                vec![],
                vec![added.clone()],
                vec![added, released.clone()],
                vec![released],
                vec![],
            ]
        );
        assert_eq!(writes[1].waits.len(), 1);
        assert!(writes[2].waits.is_empty());
    }

    /// Issue #2346: Not a real overlap on a plan's wait for plan 7, which named src/x.rs, keeps
    /// that wait holding the plan until the plan's watch drops it, alone: the waits for #12 and
    /// #15 still hold it. Clearing it again is refused, and so is clearing the plan's own wait
    /// for #15, which names no files: it isn't an overlap. Kept with the run, it is still
    /// cleared after a restart: the check at the plan's start doesn't make it wait for plan 7
    /// again for src/x.rs, but does once they share src/y.rs too. A wait for #12 again, for
    /// another file, before the watch drops the cleared one takes its place, and stays.
    #[test]
    fn a_wait_cleared_as_not_a_real_overlap_drops_alone_and_waits_again_only_for_another_file() {
        let on = |wait: &Wait, files: &[&str]| WaitOn {
            files: files.iter().map(|file| (*file).to_owned()).collect(),
            ..WaitOn::new(wait.clone())
        };
        let waits = |pauses: &RunPauses| -> Vec<(Wait, Vec<String>)> {
            pauses
                .waits()
                .into_iter()
                .map(|on| (on.wait, on.files))
                .collect()
        };
        let named = |files: &[&str]| -> Vec<String> {
            files.iter().map(|file| (*file).to_owned()).collect()
        };
        let seven = Wait::Plan(7);
        let twelve = Wait::Issue(crate::plan::NamedIssue::Local(12));
        let own = Wait::Issue(crate::plan::NamedIssue::Local(15));
        let pauses = RunPauses::default();
        assert!(pauses.wait_for(on(&seven, &["src/x.rs"])));
        assert!(pauses.wait_for(on(&twelve, &["docs/x.md"])));
        assert!(pauses.wait_for(WaitOn::new(own.clone())));
        assert!(!pauses.not_overlapping(&Wait::Plan(8)));
        assert!(
            !pauses.not_overlapping(&own),
            "a wait naming no files isn't an overlap"
        );
        assert!(pauses.not_overlapping(&seven));
        assert!(!pauses.not_overlapping(&seven), "it was cleared already");
        let (met, blocked) = pauses.saw(vec![(seven.clone(), waits::Status::Met)]);
        assert!(met.is_empty() && blocked.is_empty());
        assert!(pauses.now().met.is_empty(), "the manual release won");
        assert_eq!(pauses.waits().len(), 3, "it holds the plan until dropped");
        assert_eq!(pauses.drop_cleared(), std::slice::from_ref(&seven));
        assert_eq!(
            waits(&pauses),
            [
                (twelve.clone(), named(&["docs/x.md"])),
                (own.clone(), Vec::new())
            ]
        );
        assert!(pauses.holds("fix"));

        let kept = pauses.now();
        let cleared = Paused {
            not_overlaps: kept.not_overlaps.clone(),
            ..Paused::default()
        };
        assert!(!cleared.is_unset());
        let again: Paused = serde_json::from_value(serde_json::to_value(&kept).unwrap()).unwrap();
        assert_eq!(again, kept);
        let restarted = RunPauses::new(again);
        assert!(restarted.clears(&on(&seven, &["src/x.rs"])));
        assert!(!restarted.clears(&on(&seven, &["src/x.rs", "src/y.rs"])));
        assert!(!restarted.clears(&on(&Wait::Plan(8), &["src/x.rs"])));
        assert!(restarted.wait_for(on(&seven, &["src/x.rs", "src/y.rs"])));
        assert!(!restarted.now().cleared(&seven));

        assert!(restarted.not_overlapping(&twelve));
        assert!(restarted.wait_for(on(&twelve, &["docs/x.md", "docs/y.md"])));
        assert!(restarted.drop_cleared().is_empty());
        assert_eq!(
            waits(&restarted),
            [
                (twelve, named(&["docs/x.md", "docs/y.md"])),
                (own, Vec::new()),
                (seven, named(&["src/x.rs", "src/y.rs"])),
            ]
        );
    }

    /// Issue #4172: the owner clears a wait the plan conventions added and has the plan run
    /// after plan 7 by hand while the watch still looks: what it saw of the wait that was
    /// cleared doesn't end the one asked for, which holds the plan until plan 7 is done.
    #[test]
    fn a_wait_asked_for_again_by_hand_outlives_what_was_seen_of_the_overlap_it_replaces() {
        let seven = Wait::Plan(7);
        let overlap = WaitOn {
            files: vec!["src/x.rs".to_owned()],
            overlap: Some(true),
            ..WaitOn::new(seven.clone())
        };
        let stale = || {
            let why = "plan 7's pull request #5 merged".to_owned();
            vec![(seven.clone(), waits::Status::Settled(why))]
        };
        let pauses = RunPauses::default();
        assert!(pauses.wait_for(overlap.clone()));
        assert!(pauses.not_overlapping(&seven));
        assert!(pauses.wait_for(WaitOn::new(seven.clone())));
        assert_eq!(pauses.saw(stale()), (Vec::new(), Vec::new()));
        let now = pauses.now();
        assert_eq!(now.waits.len(), 1, "{now:?}");
        assert!(now.settled.is_empty() && now.met.is_empty(), "{now:?}");
        assert!(pauses.holds("fix"));
        let (met, _) = pauses.saw(vec![(seven.clone(), waits::Status::Met)]);
        assert_eq!(met, std::slice::from_ref(&seven));

        let pauses = RunPauses::default();
        assert!(pauses.wait_for(overlap));
        assert_eq!(pauses.saw(stale()).0, std::slice::from_ref(&seven));
    }

    /// Move to… takes `@peer` or `#squad` with no folder, and refuses a step that isn't a model
    /// step on a peer (a pull request step stays with its branch), a peer that isn't connected
    /// or can't run it, and a peer that can't take the pull request step that follows it.
    #[test]
    fn move_to_refuses_a_pull_request_step_and_a_peer_that_cant_run_the_step() {
        assert_eq!(parse_move_target("@w2").unwrap(), Target::Peer("w2".into()));
        assert_eq!(
            parse_move_target(" #any ").unwrap(),
            Target::Squad("any".into())
        );
        for bad in ["w2", "@w2:app", "#", ""] {
            assert!(parse_move_target(bad).is_err(), "{bad}");
        }
        let mut peers = checked_peers(&["w1", "w2", "w3"]);
        for share in peers.iter_mut().flat_map(|p| &mut p.shares) {
            share.pull_requests = true;
        }
        peers[2].shares.retain(|s| s.name != "app");
        let squads = SquadStore::default();
        let plan = Plan::parse(
            "build @w1:app verify=test Build it\nship after build pr @w1:app\n\
             ok after build approve @me Check it",
        )
        .unwrap();
        let refusal = |id: &str, to: &str| {
            let step = plan.steps.iter().find(|s| s.id == id).unwrap();
            move_refusal(
                &plan,
                step,
                &parse_move_target(to).unwrap(),
                &peers,
                &squads,
                None,
            )
        };
        assert_eq!(refusal("build", "@w2"), None);
        assert_eq!(refusal("build", "#any"), None);
        assert_eq!(
            refusal("ship", "@w2").as_deref(),
            Some(
                "step ship can't move: a pull request step moves once its pull request is open, \
                 to take it over; until then it stays with the peer that holds its branch"
            )
        );
        assert!(refusal("ok", "@w2").unwrap().contains("a sign-off"));
        assert_eq!(
            refusal("build", "@w9").as_deref(),
            Some("w9 is not connected")
        );
        assert!(refusal("build", "@w3").unwrap().contains("app"));
        assert!(refusal("build", "@me").is_some());
        // A pull request step that needs more than the step does: the peer must take it too.
        peers[1].shares[0].pull_requests = false;
        let build = &plan.steps[0];
        let follow = move_refusal(
            &plan,
            build,
            &Target::Peer("w2".into()),
            &peers,
            &squads,
            None,
        )
        .unwrap_or_default();
        assert!(follow.contains("for pull request step ship"), "{follow}");
    }

    /// Issue #1309: a pull request step moves once its pull request is open, to take it over:
    /// to a peer, or a squad with a member, whose folder of the step takes over pull requests
    /// (pull requests, worktrees and edit access) and is linked to the pull request's
    /// repository.
    #[test]
    fn a_pull_request_step_moves_once_open_to_a_folder_that_can_take_it_over() {
        let mut peers = checked_peers(&["w1", "w2", "w3"]);
        for share in peers.iter_mut().flat_map(|p| &mut p.shares) {
            share.pull_requests = true;
            share.worktrees = true;
            share.pull_request_takeover = true;
            share.repo = Some("acme/app".into());
        }
        peers[2].shares[0].repo = Some("acme/other".into());
        let mut squads = SquadStore::default();
        squads
            .set("devboxes", vec!["w2".into(), "w3".into()])
            .unwrap();
        squads.set("others", vec!["w3".into()]).unwrap();
        let plan = Plan::parse("build @w1:app Build it\nship after build pr @w1:app").unwrap();
        let ship = &plan.steps[1];
        let pull = crate::pulls::retry::PullRef {
            number: 7,
            url: "https://github.com/acme/app/pull/7".into(),
        };
        let refusal = |peers: &[PeerInfo], to: &str, pull| {
            move_refusal(
                &plan,
                ship,
                &parse_move_target(to).unwrap(),
                peers,
                &squads,
                pull,
            )
        };
        let unopened = refusal(&peers, "@w2", None).unwrap();
        assert!(
            unopened.contains("moves once its pull request is open"),
            "{unopened}"
        );
        assert_eq!(refusal(&peers, "@w2", Some(&pull)), None);
        assert_eq!(refusal(&peers, "#devboxes", Some(&pull)), None);
        assert_eq!(
            refusal(&peers, "@w3", Some(&pull)).as_deref(),
            Some("folder 'app' on w3 isn't linked to the repository of pull request #7")
        );
        let others = refusal(&peers, "#others", Some(&pull)).unwrap();
        assert!(
            others.starts_with("no online member of #others can run it"),
            "{others}"
        );
        peers[1].shares[0].pull_request_takeover = false;
        let refused = refusal(&peers, "@w2", Some(&pull)).unwrap();
        assert!(
            refused.contains("folder 'app' on w2 doesn't take over pull requests"),
            "{refused}"
        );
        peers[1].shares.retain(|s| s.name != "app");
        let refused = refusal(&peers, "@w2", Some(&pull)).unwrap();
        assert!(refused.contains("w2 shares no folder 'app'"), "{refused}");
    }

    /// Issue #1600: a running step moved once its attempt ends goes on where it runs while
    /// that attempt runs, its card saying where it goes then (once), and moves once a later
    /// attempt began; a pull request step once its round in progress ended and it waits
    /// again; and any step that no longer runs on that peer. One whose attempt finished it
    /// doesn't move, and a move now takes the place of one asked for once its attempt ends.
    #[test]
    fn a_move_once_its_attempt_ends_waits_for_that_attempt_or_round_and_skips_a_finished_step() {
        use crate::protocol::{Phase, Progress, Waiting};

        let plan = Plan::parse(
            "build @w1:app verify=test attempts=3 Build it\nship after build pr @w1:app\n\
             lint @w1:app verify=test Lint it\ndocs @w1:app Write docs",
        )
        .unwrap();
        let moves = RunMoves::default();
        let w2 = Target::Peer("w2".into());
        let ask = MoveAsk {
            by: "you".into(),
            why: Some("w1 is overloaded".into()),
        };
        let after = |what: &str, attempt| MoveAfter {
            to: w2.clone(),
            ask: ask.clone(),
            from: "w1".into(),
            attempt,
            what: what.into(),
        };
        let on = |peer: &str, progress: Progress| StepState::Running {
            peer: peer.into(),
            progress: Some(progress),
        };
        let attempt = |n| Progress {
            attempt: Some(n),
            attempts: Some(3),
            ..Progress::new(Phase::Running, "the model is working")
        };
        let round = Progress::new(Phase::Running, "review round 1 of 3: addressing 1 comment");
        let mut states = BTreeMap::from([
            ("build".to_owned(), on("w1", attempt(2))),
            ("ship".to_owned(), on("w1", round)),
            ("lint".to_owned(), on("w1", attempt(1))),
            ("docs".to_owned(), on("w1", attempt(1))),
        ]);
        assert!(moves.move_after("build", after("attempt 2 of 3", Some(2))));
        assert!(
            !moves.move_after("build", after("attempt 2 of 3", Some(2))),
            "already asked"
        );
        assert!(moves.move_after("ship", after("review round 1 of 3", None)));
        assert!(moves.move_after("lint", after("attempt 1 of 1", Some(1))));
        assert!(moves.move_after("docs", after("attempt 1 of 1", Some(1))));
        // The steps whose card it says where they go, as it looks at their states.
        let look = |states: &mut BTreeMap<String, StepState>| {
            let mut shown = Vec::new();
            move_after_attempts(&moves, &plan, states, |id, _| shown.push(id.to_owned()));
            shown.sort();
            shown
        };

        assert_eq!(look(&mut states), ["build", "docs", "lint", "ship"]);
        assert!(look(&mut states).is_empty(), "each card says it once");
        assert!(
            moves.now().is_empty(),
            "none moves while its attempt or round runs"
        );
        let Some(StepState::Running {
            progress: Some(build),
            ..
        }) = states.get("build")
        else {
            panic!("{states:?}");
        };
        assert_eq!(
            build.text,
            "the model is working; moves to @w2 once attempt 2 of 3 ends (moved by you)"
        );

        // build's next attempt began, ship waits for CI after its round, lint's only attempt
        // finished it, and docs was handed on to another peer.
        states.insert("build".into(), on("w1", attempt(3)));
        let waits = Progress {
            waiting: Some(Waiting::Github),
            ..Progress::new(Phase::PullRequest, "waiting for GitHub checks")
        };
        states.insert("ship".into(), on("w1", waits));
        let done = StepState::Done {
            peer: "w1".into(),
            output: "linted".into(),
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
        states.insert("lint".into(), done);
        states.insert("docs".into(), on("w3", attempt(1)));
        assert!(look(&mut states).is_empty());
        let moved = |id: &str| (id.to_owned(), w2.clone());
        assert_eq!(
            moves.now(),
            Moves::from([moved("build"), moved("docs"), moved("ship")])
        );
        assert_eq!(moves.take_ask("build"), Some(ask.clone()));
        assert!(
            ["build", "ship", "lint", "docs"]
                .iter()
                .all(|id| moves.after_of(id).is_none())
        );

        // A move now takes the place of one asked for once its attempt ends.
        assert!(moves.move_after("lint", after("attempt 1 of 1", Some(1))));
        assert!(moves.move_step_for("lint", Target::Peer("w3".into()), ask.clone()));
        assert_eq!(moves.after_of("lint"), None);
    }

    /// Issue #4360: a step to start again where it runs is asked for once: its run takes that
    /// with where it goes, and doesn't start it again on its next look. It takes the place of
    /// a move asked for once its attempt ends, and can be asked for again.
    #[test]
    fn a_step_to_start_again_where_it_runs_is_taken_once_in_place_of_a_later_move() {
        let moves = RunMoves::default();
        let w1 = Target::Peer("w1".into());
        let ask = MoveAsk {
            by: "you".into(),
            why: Some("it says nothing".into()),
        };
        moves.move_after(
            "build",
            MoveAfter {
                to: Target::Peer("w2".into()),
                ask: ask.clone(),
                from: "w1".into(),
                attempt: Some(1),
                what: "attempt 1 of 2".into(),
            },
        );
        let goes = Moves::from([("build".to_owned(), w1.clone())]);
        for _ in 0..2 {
            moves.start_again_for("build", w1.clone(), ask.clone());
            assert_eq!(moves.after_of("build"), None);
            let again = BTreeSet::from(["build".to_owned()]);
            assert_eq!(moves.take(), (goes.clone(), again));
            assert_eq!(moves.take(), (goes.clone(), BTreeSet::new()));
            assert_eq!(moves.take_ask("build"), Some(ask.clone()));
        }
    }

    /// Issue #4360: whatever the old attempt of a step started again answers, done or failed,
    /// the step is moved, and starts again. Only a pull request step that finished is done: its
    /// pull request is merged. One its timeout or a pause ended here first ends so: its peer
    /// didn't say that it stopped.
    #[test]
    fn a_restarted_steps_old_attempt_ends_it_only_once_its_pull_request_is_merged() {
        let why = "by you: it says nothing";
        let answered = |ok| Delivered {
            ok,
            output: "late".into(),
            ..Delivered::default()
        };
        let results = [
            (Ok(answered(true)), false),
            (Ok(answered(false)), false),
            (Err(anyhow!("timed out after 60 s")), false),
            (Ok(answered(false)), true),
        ];
        for (result, pull) in results {
            let said = format!("{result:?}, pull request step: {pull}");
            let error = ended_to_start_again(result, pull, why).expect_err(&said);
            let moved = error.downcast_ref::<StepMoved>().expect(&said);
            assert_eq!(moved.why, why, "{said}");
        }
        let merged = ended_to_start_again(Ok(answered(true)), true, why);
        assert_eq!(merged.unwrap(), answered(true));
        let timed_out = StepClock::running(Some(60)).timed_out(60);
        let error = ended_to_start_again(Err(timed_out.into()), false, why).unwrap_err();
        assert_eq!(error.downcast_ref(), Some(&timed_out));
        let error = ended_to_start_again(Err(StepStopped.into()), false, why).unwrap_err();
        assert!(error.is::<StepStopped>(), "{error:#}");
    }

    /// Issue #1600: moved while it runs, a pull request step's work is told to stop it handing
    /// on its round in progress, and its peer's answer is waited for: the review or CI-fix
    /// round that answer hands on goes with the move, for the peer it moves to. One that
    /// finished meanwhile is done. The same goes for one that starts again on its peer, which
    /// its work is told: it waits for that answer with no limit (#4360).
    #[tokio::test]
    async fn a_moved_pull_request_step_waits_for_its_peer_to_hand_on_its_round() {
        let round = crate::pulls::MovedRound {
            pending: None,
            unmatched: false,
            head: "abc1234".into(),
            check: Some("CI / build".into()),
            threads: Vec::new(),
            patch: "diff --git a/a.txt b/a.txt\n".into(),
            answer: None,
            model: None,
            provider: None,
            continued: 0,
        };
        let why = "by you: w1 is overloaded";
        // Its peer answers only once told to stop.
        let moved = |answer: Delivered, again: bool| async move {
            let (hand_over, mut told) = tokio::sync::mpsc::unbounded_channel();
            let work: Work = Box::pin(async move {
                let said = told.recv().await;
                let said = said.ok_or_else(|| anyhow!("never told to stop"))?;
                assert_eq!(said, again, "whether it starts again there");
                Ok(answer)
            });
            let (stop, stopped) = tokio::sync::oneshot::channel();
            let why = why.to_owned();
            let (_elsewhere, stays) = tokio::sync::oneshot::channel();
            let again = again.then_some(stays);
            let pull = true;
            stop.send(Stop { why, pull, again }).unwrap();
            unless_stopped(work, stopped, Some(hand_over)).await
        };

        let stopped = Delivered {
            round: Some(Box::new(round.clone())),
            ..Delivered::default()
        };
        let done = Delivered {
            ok: true,
            output: "Pull request #7 was merged".into(),
            ..Delivered::default()
        };
        for again in [false, true] {
            let error = moved(stopped.clone(), again).await.unwrap_err();
            let step_moved = error.downcast_ref::<StepMoved>().expect("moved");
            assert_eq!(step_moved.why, why);
            assert_eq!(step_moved.round.as_deref(), Some(&round));
            assert_eq!(moved(done.clone(), again).await.unwrap(), done);
        }
    }

    /// Issue #4360: a step waiting for its peer to stop it, to start again there, moves to
    /// another peer without that answer once its owner says so: its peer may be away. A pull
    /// request step's work is told so, and answers as for any move.
    #[tokio::test]
    async fn a_step_starting_again_that_moves_elsewhere_no_longer_waits_for_its_peer() {
        for pull in [false, true] {
            let (hand_over, mut told) = tokio::sync::mpsc::unbounded_channel();
            // Its peer never answers the stop to start it again.
            let work: Work = Box::pin(async move {
                while told.recv().await != Some(false) {}
                if !pull {
                    std::future::pending::<()>().await;
                }
                Ok(Delivered::default())
            });
            let (stop, stopped) = tokio::sync::oneshot::channel();
            let (elsewhere, moves) = tokio::sync::oneshot::channel();
            let why = "by you: it says nothing".to_owned();
            let again = Some(moves);
            stop.send(Stop { why, pull, again }).unwrap();
            let mut moved = Box::pin(unless_stopped(work, stopped, Some(hand_over)));
            assert!(futures_util::poll!(&mut moved).is_pending());
            elsewhere.send(()).unwrap();
            let error = tokio::time::timeout(std::time::Duration::from_secs(5), moved)
                .await
                .expect("it no longer waits")
                .unwrap_err();
            assert!(error.is::<StepMoved>(), "{error:#}");
        }
    }
}
