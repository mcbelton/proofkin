//! A step's timeout clock (#1629): a step's `timeout=` counts only the time its task runs. The
//! time it waits at its member before its task starts doesn't count, as the time the plan or
//! the step is paused doesn't: queued there for a free slot, its machine or a free folder, or
//! waiting for its peer to come back. The clock starts when its member says it started the
//! task, and stops again while the member says the step waits once more. Each member a step
//! is sent to has a clock of its own: a step moved, or sent again after a refusal, counts only
//! the time it ran there. Work the boss does itself (a sign-off, an availability step, a pull
//! request it follows) counts from its start, as before. Nor does the time its member says
//! the step merges its base branch in or resolves the conflicts that brought (#1943), up to as
//! long as its timeout: past that, the time it merges counts, so a merge that doesn't end
//! can't hold its slot and a step runs at most twice its timeout in all, not counting its
//! checks. Nor does the time its member says it runs the step's checks after its model
//! (#2004): the checks it was given, after each attempt, with a failed one's run again on the
//! commit it started from and the waits for a check slot. Each check keeps its own limit on
//! the member, so that time has none here: a step whose model finishes in time isn't
//! cancelled while its checks run. A step its timeout cancels while it merges or runs its
//! checks, as its member says or its words show (a member that doesn't say it, only its words
//! do, has that time counted), runs again once with twice its timeout (see
//! [`TimeoutResumes`]). Nor does the time a pull request step's pull request is ready while its
//! merge is held (#2607), by its own hold or a hold of every merge: that time it waits for a
//! person, and counts as waited, so a hold longer than its timeout doesn't cancel it. Nor does
//! the time a round of it waits for its model provider's sign-in at its member (#4476).
//!
//! The clock outlives this agent (#4360): its run keeps it ([`KeptClock`]), and a task taken up
//! again at its peer after a restart goes on with it, the time this agent was gone counted as
//! what the step did when it was last kept. If its peer came back without the task, as when it
//! restarted too, the task starts from the beginning there, and so does its clock. Nor does the
//! time the peer's machine slept count, which its model's activity says
//! ([`crate::protocol::Activity::slept_secs`], the attempt's total so far, in the count it
//! names): each growth of that total is taken back once, from the time since the activity
//! before it, and what of that time already didn't count, as while this machine slept too, isn't
//! taken back again. A peer that was away may have slept: its step isn't cancelled until its
//! activity after it is back says how long, or [`HEARD_WITHIN`] passes without any.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::awake::{Clocks, TICK, counted};
use crate::protocol::{Activity, Phase, Progress, TimeoutUse, Waiting};
use crate::pulls::maintenance::{AT_LIMIT, NEAR_TIMEOUT};

use super::parsing::{MAX_TIMEOUT, parse_timeout, timeout_text};

/// How a step's cancellation by its timeout starts (see [`TimedOut`]), as every release has
/// said it.
const TIMED_OUT: &str = "cancelled: it took longer than its timeout=";

/// What members of releases that don't say when a step merges (see [`Progress::merging`]) say
/// while it does: its work's conflicts from the repository update, or a pull request round
/// merging its base branch in ("pull request #5: conflict update: merging main at ...").
const MERGING_WORDS: [&str; 4] = [
    "resolving conflicts from the repository update",
    "resolving pull request conflicts",
    "fixing what the merge broke",
    "update: merging ",
];

/// What members say while they run a step's checks after its model, in the phase that says so
/// ([`Phase::Checking`]): a check running ("attempt 1 of 2: running check clippy (2 of 3);
/// fmt passed"), a failed one run again on the commit the step started from ("checking whether
/// test fails without the change"), or a wait for a check slot. A member that doesn't say
/// that phase is known by these words alone.
const CHECKING_WORDS: [&str; 3] = [
    "running check ",
    " fails without the change",
    crate::check_slots::WAITING,
];

/// How long a step past its timeout runs on once its peer is back, for the activity that says
/// how long the peer slept: longer than a working model's activity takes to be reported (two
/// minutes, and the 15 seconds between reports). Peers that report none are cancelled then.
const HEARD_WITHIN: Duration = Duration::from_secs(150);

/// A step's timeout clock, which its work and its run share (see the module's doc).
#[derive(Debug, Clone)]
pub(super) struct StepClock {
    /// Its timeout, in seconds; none: the step has none.
    limit: Option<u64>,
    state: Arc<Mutex<Clock>>,
    /// Whether it waits for its peer to stop it, to start again there (#4360): no timeout or
    /// pause ends that wait, as its peer may still run it.
    starts_again: Arc<AtomicBool>,
    /// Whether its timeout is up, which its member is told as the step's task is dropped (#4837).
    ran_out: Arc<AtomicBool>,
    /// See [`StepClock::unstarted`].
    unstarted: Arc<watch::Sender<bool>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Clock {
    /// Whether the step's task runs now (its time counts), and whether it ran at all.
    runs: bool,
    started: bool,
    /// Whether its member says the step merges its base branch in now (its time doesn't
    /// count, up to as long as its timeout), and whether what its member said last shows it
    /// does, in words too.
    merging: bool,
    seems_merging: bool,
    /// Whether its member says it runs the step's checks after its model now (its time
    /// doesn't count, #2004), and whether what its member said last shows it does, in words
    /// too.
    checking: bool,
    seems_checking: bool,
    /// Whether what its member said last shows its pull request is ready to merge, and
    /// whether its merge is held now by its own hold, or by a hold of every merge (#2607).
    ready: bool,
    hold: bool,
    frozen: bool,
    /// The awake time that counted toward its timeout, the time it waited at its member, the
    /// time it merged that didn't count, and the time its checks ran, which counts apart.
    ran: Duration,
    waited: Duration,
    merged: Duration,
    checked: Duration,
    /// The part of the time it waited that its pull request was ready and its merge held.
    held: Duration,
    /// How long its peer said last that its machine slept, in seconds, and which count that is
    /// the total of ([`Activity::sleep_count`], #4360).
    slept: u64,
    sleep_count: Option<u32>,
    /// What its member said when a time limit stopped its pull request's last round (#4664):
    /// none once a round's model works again.
    round_stop: Option<String>,
    /// What the time since that activity was, in order: only that can have been the peer
    /// asleep. `gone`: the part until the peer was last back, whose end is when it woke.
    gone: Vec<(Time, Duration)>,
    since: Vec<(Time, Duration)>,
    /// That activity: its peer says it again when it is back, and with each line it logs.
    #[serde(skip)]
    activity: Option<Activity>,
    /// Whether its peer was away and hasn't said since how long it slept.
    #[serde(skip)]
    away: Option<Away>,
    /// When its time was last taken in.
    #[serde(skip)]
    as_of: Option<Instant>,
    /// Tells this machine's sleeps while its timeout runs.
    #[serde(skip)]
    clocks: Option<Clocks>,
}

/// What a stretch of a step's time was taken in as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Time {
    Ran,
    Merged,
    /// Any other, which its timeout doesn't count: waited, paused, held, its checks', or this
    /// machine asleep.
    Other,
}

/// A step's peer that was away, or that this agent waits for again after its own restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Away {
    /// It said nothing of the step yet: its grace says how long the step waits for it.
    Gone,
    /// It is back, for this much of the time that counts.
    Back(Duration),
}

impl Clock {
    /// Whether its pull request is ready and its merge held: its time doesn't count (#2607).
    fn held(&self) -> bool {
        self.ready && (self.hold || self.frozen)
    }

    /// Takes in `awake` time (see [`StepClock::tally`]).
    fn tally(&mut self, awake: Duration, counted: bool) {
        let mut time = Time::Other;
        if counted {
            time = Time::Ran;
            self.ran += awake;
            if let Some(Away::Back(back)) = &mut self.away {
                *back += awake;
            }
        } else if self.held() {
            self.held += awake;
            self.waited += awake;
        } else if self.merging {
            time = Time::Merged;
            self.merged += awake;
        } else if self.checking {
            self.checked += awake;
        } else if !self.runs {
            self.waited += awake;
        }
        self.lasted(time, awake);
    }

    /// Adds `took` of `time` to what the time since its peer's last activity was.
    fn lasted(&mut self, time: Time, took: Duration) {
        match self.since.last_mut() {
            Some((last, before)) if *last == time => *before += took,
            _ if took.is_zero() => {}
            _ => self.since.push((time, took)),
        }
    }

    /// Takes in a sleep of this machine since the last look. Its time counted nowhere, so a
    /// peer that slept through it too has none of that taken back.
    fn look(&mut self) {
        if let Some(slept) = self.clocks.as_mut().and_then(Clocks::look) {
            self.lasted(Time::Other, slept);
        }
    }

    /// Takes back `asleep` time its peer slept since its last activity: the latest first. If
    /// its peer was away, that is the time until it was back, from its end, then the tick that
    /// was going on then. What of it didn't count anyway isn't taken from what did.
    fn take_back(&mut self, asleep: Duration) {
        let mut left = asleep;
        let mut times = std::mem::take(&mut self.gone);
        times.reverse();
        let mut since = std::mem::take(&mut self.since);
        if self.away.is_none() {
            since.reverse();
        }
        times.extend(since);
        for (time, took) in times {
            let slept = took.min(left);
            left -= slept;
            match time {
                Time::Ran => self.ran = self.ran.saturating_sub(slept),
                Time::Merged => self.merged = self.merged.saturating_sub(slept),
                Time::Other => {}
            }
        }
    }

    /// Starts from nothing, for a step its peer came back without after this agent restarted
    /// too, and starts from the beginning (#4360). What this agent knows itself stays.
    fn start_anew(&mut self) {
        *self = Self {
            hold: self.hold,
            frozen: self.frozen,
            as_of: self.as_of,
            clocks: self.clocks.take(),
            ..Self::default()
        };
    }

    /// Takes in what its model's activity in `progress` says of its peer's sleep (#4360).
    /// `again`: it is the first its peer says since it was away, perhaps from before that.
    fn heard(&mut self, progress: &Progress, again: bool) {
        let Some(activity) = &progress.activity else {
            return;
        };
        // A count still at zero says neither.
        let total = activity.slept_secs.unwrap_or(0);
        if activity.sleep_count != self.sleep_count {
            self.sleep_count = activity.sleep_count;
            self.slept = 0;
        }
        let grew = total.saturating_sub(self.slept);
        let same = self.activity.as_ref() == Some(activity);
        self.activity = Some(activity.clone());
        // One from before the peer slept says nothing of it: the next one does.
        if grew == 0 && (again || same) {
            return;
        }
        self.slept += grew;
        self.take_back(Duration::from_secs(grew));
        self.away = None;
    }

    /// What decides how the time from now on counts, and what its peer said of its sleep.
    fn doing(&self) -> ([bool; 6], u64, Option<u32>) {
        let doing = [
            self.runs,
            self.started,
            self.merging,
            self.checking,
            self.ready,
            self.held(),
        ];
        (doing, self.slept, self.sleep_count)
    }
}

/// A step's timeout clock as its run keeps it for a restart of this agent (#4360).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptClock {
    /// The task it times: a step sent anew has another, with a clock of its own.
    pub task_id: u64,
    /// Its timeout, in seconds: more than its plan's once it ran again with more.
    limit: u64,
    /// When its times were as they are here, by this machine's clock (Unix ms).
    as_of_ms: u64,
    /// Whether the plan or the step was paused then.
    #[serde(default)]
    paused: bool,
    clock: Clock,
}

impl KeptClock {
    /// Whether it is worth keeping after `before`: what the step does changed, or a while
    /// passed, so that a restart counts little time by what the step did before.
    pub(super) fn news_since(&self, before: &Self) -> bool {
        const KEPT_EVERY_MS: u64 = 60_000;
        (self.task_id, self.limit, self.paused) != (before.task_id, before.limit, before.paused)
            || self.clock.doing() != before.clock.doing()
            || self.as_of_ms.abs_diff(before.as_of_ms) >= KEPT_EVERY_MS
    }
}

impl StepClock {
    /// The clock of work the boss does itself, or waits for, with timeout `limit` (seconds):
    /// it runs from the start.
    pub(super) fn running(limit: Option<u64>) -> Self {
        Self::with(limit, true)
    }

    /// The clock of a task sent to a member, with timeout `limit` (seconds): it starts when
    /// the member says it started the task (see [`StepClock::saw`]).
    pub(super) fn at_member(limit: Option<u64>) -> Self {
        Self::with(limit, false)
    }

    fn with(limit: Option<u64>, runs: bool) -> Self {
        Self {
            limit,
            state: Arc::new(Mutex::new(Clock {
                runs,
                started: runs,
                ..Clock::default()
            })),
            starts_again: Arc::default(),
            ran_out: Arc::default(),
            unstarted: Arc::default(),
        }
    }

    /// Whether its member says that the step waits there and it never started: taken back then,
    /// it loses no work (#5226). Not while its member is away, as the step may start there.
    pub(super) fn unstarted(&self) -> watch::Receiver<bool> {
        self.unstarted.subscribe()
    }

    /// See [`crate::agent::Delegation::timing_out`].
    pub(super) fn ran_out(&self) -> Arc<AtomicBool> {
        self.ran_out.clone()
    }

    /// Takes in whether it waits for its peer to stop it, to start again there (#4360).
    pub(super) fn starts_again(&self, waits: bool) {
        self.starts_again.store(waits, Ordering::SeqCst);
    }

    /// Whether a timeout or a pause may end its work, and not only its peer's answer.
    pub(super) fn may_be_cut_short(&self) -> bool {
        !self.starts_again.load(Ordering::SeqCst)
    }

    pub(super) fn limit(&self) -> Option<u64> {
        self.limit
    }

    pub(super) fn counted_ms(&self) -> Option<u64> {
        self.limit?;
        Some(self.state.lock().unwrap().ran.as_millis() as u64)
    }

    /// This clock of task `task_id`, to keep for a restart, at `now_ms` by this machine's clock;
    /// `paused`: its plan or step is. None for a step without a timeout.
    pub(super) fn kept(&self, task_id: u64, paused: bool, now_ms: u64) -> Option<KeptClock> {
        let limit = self.limit?;
        let clock = self.state.lock().unwrap().clone();
        // The tick going on isn't in its times yet: a restart counts it with its own.
        let tick = clock
            .as_of
            .map_or(Duration::ZERO, |at| counted(TICK, at.elapsed()));
        Some(KeptClock {
            task_id,
            limit,
            as_of_ms: now_ms.saturating_sub(tick.as_millis() as u64),
            paused,
            clock,
        })
    }

    /// The clock a restart of this agent goes on with at `now_ms`, for the task taken up again
    /// at its peer: the time since `kept` counts as what the step did then, as its peer went on.
    /// It starts anew if its peer didn't (see [`Clock::start_anew`]).
    pub(super) fn again(kept: &KeptClock, now_ms: u64) -> Self {
        let mut clock = kept.clock.clone();
        let gone = Duration::from_millis(now_ms.saturating_sub(kept.as_of_ms));
        // The time it merges counts once it merged as long as its timeout.
        let merges = if clock.merging && !clock.held() && !kept.paused {
            gone.min(Duration::from_secs(kept.limit).saturating_sub(clock.merged))
        } else {
            Duration::ZERO
        };
        clock.tally(merges, false);
        let counts = !kept.paused && !clock.held() && (clock.runs || clock.merging);
        clock.tally(gone - merges, counts);
        clock.away = Some(Away::Gone);
        Self {
            limit: Some(kept.limit),
            state: Arc::new(Mutex::new(clock)),
            starts_again: Arc::default(),
            ran_out: Arc::default(),
            unstarted: Arc::default(),
        }
    }

    /// Waits until its timeout of `limit` seconds is up: until its task ran that long, not
    /// counting the time `paused()` holds. What its peer says meanwhile changes how long that
    /// is, and it isn't up while `paused()` holds, before a peer that was away could say how
    /// long it slept, or while the step waits for its peer to stop it to start again.
    pub(super) async fn run_out(&self, limit: u64, paused: impl Fn() -> bool) {
        let limit = Duration::from_secs(limit);
        self.state.lock().unwrap().clocks = Some(Clocks::start());
        loop {
            let stopped = paused();
            let start = Instant::now();
            let asked = {
                let mut clock = self.state.lock().unwrap();
                clock.as_of = Some(start);
                let left = limit.saturating_sub(clock.ran);
                let waits = match clock.away {
                    None => false,
                    Some(Away::Gone) => true,
                    Some(Away::Back(back)) => back < HEARD_WITHIN,
                };
                if left.is_zero() && !stopped && !waits && self.may_be_cut_short() {
                    // Before the caller's `select!` drops the step's task.
                    self.ran_out.store(true, Ordering::SeqCst);
                    return;
                }
                // A whole tick while it doesn't count, so one with little left doesn't wake
                // every moment.
                if stopped || left.is_zero() {
                    TICK.min(limit)
                } else {
                    left.min(TICK)
                }
            };
            tokio::time::sleep(asked).await;
            self.tally(counted(asked, start.elapsed()), !paused());
            self.state.lock().unwrap().look();
        }
    }

    /// Whether the step's time counts now: its task runs, or it merges its base branch in once
    /// the time it merged is as long as its timeout (#1943); but not while its pull request is
    /// ready and its merge held (#2607).
    pub(super) fn runs(&self) -> bool {
        let clock = self.state.lock().unwrap();
        !clock.held() && (clock.runs || clock.merging && self.merging_counts(&clock))
    }

    /// Takes in whether the step's own merge hold holds its merge now (#2607).
    pub(super) fn hold(&self, held: bool) {
        self.state.lock().unwrap().hold = held;
    }

    /// Whether what its member said last shows its pull request ready to merge (#2607).
    pub(super) fn ready(&self) -> bool {
        self.state.lock().unwrap().ready
    }

    /// Takes in whether a hold of every merge holds the step's merge now (#2607).
    pub(super) fn freeze(&self, frozen: bool) {
        self.state.lock().unwrap().frozen = frozen;
    }

    /// Whether the time the step merges its base branch in counts toward its timeout: it has
    /// merged as long as its timeout, the most its timeout leaves out (#1943).
    fn merging_counts(&self, clock: &Clock) -> bool {
        self.limit
            .is_some_and(|limit| clock.merged >= Duration::from_secs(limit))
    }

    /// Whether what its card says of its timeout goes on changing: it has one, and it runs,
    /// merges or runs its checks.
    pub(super) fn ticking(&self) -> bool {
        let clock = self.state.lock().unwrap();
        self.limit.is_some() && (clock.runs || clock.merging || clock.checking)
    }

    /// Whether what its member said last shows the step merges its base branch in or resolves
    /// the conflicts that brought: it says so, or, on an older release, its words do.
    pub(super) fn seems_merging(&self) -> bool {
        self.state.lock().unwrap().seems_merging
    }

    /// Whether what its member said last shows it runs the step's checks after its model: it
    /// says so, or its words do (see [`CHECKING_WORDS`]).
    pub(super) fn seems_checking(&self) -> bool {
        self.state.lock().unwrap().seems_checking
    }

    /// Takes in what its member says of the step: queued there (for a free slot, its machine
    /// or a free folder) or paused, it waits; reconnecting, it goes on as it did, as the
    /// member may well still run it; merging its base branch in, its time doesn't count
    /// (#1943); running its checks after its model, nor does it (#2004); its pull request ready
    /// to merge, nor does it while its merge is held (#2607); a round of it waiting for a
    /// sign-in there, it waits (#4476); anything else, its task runs. The time its activity
    /// says its machine slept is taken back (#4360).
    pub(super) fn saw(&self, progress: &Progress) {
        let mut clock = self.state.lock().unwrap();
        // This machine may have slept since its last tick: that comes before what is said now.
        clock.look();
        if progress.starts_anew {
            clock.start_anew();
        }
        if progress.phase == Phase::Reconnecting {
            clock.away = Some(Away::Gone);
            self.unstarted.send_replace(false);
            return;
        }
        let again = clock.away == Some(Away::Gone);
        if again {
            clock.away = Some(Away::Back(Duration::ZERO));
            let since = std::mem::take(&mut clock.since);
            clock.gone.extend(since);
        }
        clock.heard(progress, again);
        let stop = [AT_LIMIT, NEAR_TIMEOUT]
            .iter()
            .find_map(|words| progress.text.find(words));
        if let Some(at) = stop {
            let said = crate::runs::one_line(&progress.text[at..]);
            clock.round_stop = Some(super::cut_text(&said, 2000));
        } else if progress.attempt.is_some() {
            clock.round_stop = None;
        }
        clock.merging = false;
        clock.checking = false;
        clock.ready = progress.phase == Phase::PullRequest
            && (progress.ready_pull_request.is_some() || progress.waiting == Some(Waiting::Merge));
        clock.seems_merging =
            progress.merging || MERGING_WORDS.iter().any(|w| progress.text.contains(w));
        clock.seems_checking = progress.phase == Phase::Checking
            || CHECKING_WORDS.iter().any(|w| progress.text.contains(w));
        match progress.phase {
            Phase::Queued | Phase::PeerPaused => clock.runs = false,
            _ if progress.waits_for_sign_in().is_some() => clock.runs = false,
            _ if progress.merging => {
                clock.runs = false;
                clock.started = true;
                clock.merging = true;
            }
            Phase::Checking => {
                clock.runs = false;
                clock.started = true;
                clock.checking = true;
            }
            _ => {
                clock.runs = true;
                clock.started = true;
            }
        }
        let waits = matches!(progress.phase, Phase::Queued | Phase::PeerPaused);
        self.unstarted.send_replace(waits && !clock.started);
    }

    /// `report`, with this clock taking in first what the member says (see
    /// [`StepClock::saw`]).
    pub(super) fn reporting(self, mut report: impl FnMut(Progress)) -> impl FnMut(Progress) {
        move |progress| {
            self.saw(&progress);
            report(progress);
        }
    }

    /// Takes in a tick of its timeout's wait: `awake` time that `counted` toward it, or else
    /// that the step waited with its pull request ready and its merge held, merged, ran its
    /// checks, or waited at its member, if it did (time paused while it runs is none of these).
    pub(super) fn tally(&self, awake: Duration, counted: bool) {
        self.state.lock().unwrap().tally(awake, counted);
    }

    /// What its card says of its timeout once its task ran: how much of it it used, "ran 16
    /// min of its 1 h", the time it merged, which doesn't count, the time it waited with its
    /// pull request ready and its merge held, which doesn't either, the time its checks ran,
    /// which counts apart ("ran 52 min of its 1 h; checks 14 min, counted apart"), and whether
    /// the time it merges counts now, as it merged as long as its timeout. None for a step
    /// without a timeout.
    pub(super) fn used(&self) -> Option<Box<TimeoutUse>> {
        let limit = self.limit?;
        let clock = self.state.lock().unwrap();
        if !clock.started {
            return None;
        }
        let ran = clock.ran.as_secs();
        let mut text = format!("ran {} of its {}", span(ran), span(limit));
        let merged = clock.merged.as_secs();
        if merged > 0 {
            text += &format!(", not counting {} merging its base branch", span(merged));
        }
        let held = clock.held.as_secs();
        if held > 0 {
            text += &format!(", not counting {} with its merge held", span(held));
        }
        let checked = clock.checked.as_secs();
        if checked > 0 {
            text += &format!("; checks {}, counted apart", span(checked));
        }
        Some(Box::new(TimeoutUse {
            ran_secs: ran,
            timeout_secs: limit,
            text,
            merging_counts: self.merging_counts(&clock),
        }))
    }

    /// What is left of its timeout now, and of the time it may merge its base branch in without
    /// that counting (#4664): none without a timeout.
    pub(super) fn time_left(&self) -> Option<(Duration, Duration)> {
        let limit = Duration::from_secs(self.limit?);
        let clock = self.state.lock().unwrap();
        // The tick going on isn't in its times yet.
        let tick = clock
            .as_of
            .filter(|_| !clock.held())
            .map_or(Duration::ZERO, |at| counted(TICK, at.elapsed()));
        let (mut ran, mut merged) = (clock.ran, clock.merged);
        if clock.merging && !self.merging_counts(&clock) {
            merged += tick;
        } else if clock.runs || clock.merging {
            ran += tick;
        }
        Some((limit.saturating_sub(ran), limit.saturating_sub(merged)))
    }

    /// What its member said when a time limit stopped its pull request's last round (#4664), to
    /// go with why its timeout cancelled it.
    pub(super) fn round_stop(&self) -> Option<String> {
        let said = self.state.lock().unwrap().round_stop.clone()?;
        let said = said.strip_prefix("the round ").unwrap_or(&said);
        Some(format!("Its last round {said}"))
    }

    /// Why its timeout of `limit` seconds cancelled it: how long it ran and had waited.
    pub(super) fn timed_out(&self, limit: u64) -> TimedOut {
        let clock = self.state.lock().unwrap();
        TimedOut {
            timeout: limit,
            ran: Some(clock.ran.as_secs()),
            waited: Some(clock.waited.as_secs()),
        }
    }
}

/// A step its timeout cancelled: its timeout, and how long it ran and had waited at its
/// member, in seconds (none where its run didn't say, as an older release's didn't).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimedOut {
    pub timeout: u64,
    pub ran: Option<u64>,
    pub waited: Option<u64>,
}

impl std::fmt::Display for TimedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{TIMED_OUT}{}", timeout_text(self.timeout))?;
        if let (Some(ran), Some(waited)) = (self.ran, self.waited) {
            write!(f, ": it ran {} and had waited {}", span(ran), span(waited))?;
        }
        Ok(())
    }
}

impl std::error::Error for TimedOut {}

/// What a step did when its timeout cancelled it, for which it runs again once (see
/// [`TimeoutResumes`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CutShort {
    /// It merged its base branch in or resolved the conflicts that brought (#1943).
    Merging,
    /// It ran its checks after its model (#2004).
    Checking,
}

/// The steps a timeout cancelled while they merged their base branch in or resolved the
/// conflicts that brought (#1943), or ran their checks after their model (#2004), which run
/// again once, by themselves, with twice the timeout they ran with (at most 7 days, the longest
/// a `timeout=` may be). That happens where the boss couldn't leave that time out, as a member
/// that doesn't say it merges (an older release) or runs its checks (only its words show it),
/// or where the step merged longer than its timeout, the most its timeout leaves out. A step
/// runs again so once, whichever it did.
#[derive(Debug, Default)]
pub(super) struct TimeoutResumes {
    /// Each step resumed so: the timeout that cancelled it, the one it runs with now, and what
    /// it did when it was cancelled.
    resumed: HashMap<String, (u64, u64, CutShort)>,
}

impl TimeoutResumes {
    /// The timeout step `id` runs with again, if it does: its work, timed on `clock`, ended
    /// with `error`, its timeout cancelling it while it merged or ran its checks, and it hasn't
    /// run again so before.
    pub(super) fn resume(
        &mut self,
        id: &str,
        clock: Option<&StepClock>,
        error: Option<&anyhow::Error>,
    ) -> Option<u64> {
        let cancelled = error?.downcast_ref::<TimedOut>()?;
        let clock = clock?;
        let cut = if clock.seems_merging() {
            CutShort::Merging
        } else if clock.seems_checking() {
            CutShort::Checking
        } else {
            return None;
        };
        if self.resumed.contains_key(id) {
            return None;
        }
        let more = cancelled.doubled();
        self.resumed
            .insert(id.to_owned(), (cancelled.timeout, more, cut));
        Some(more)
    }

    /// The timeout step `id` runs with, once it ran again so.
    pub(super) fn timeout(&self, id: &str) -> Option<u64> {
        self.resumed.get(id).map(|(_, more, _)| *more)
    }

    /// What step `id`'s card and result say of it, once it ran again so.
    pub(super) fn note(&self, id: &str) -> Option<String> {
        let (cancelled, more, cut) = self.resumed.get(id)?;
        let doing = match cut {
            CutShort::Merging => "merged its base branch",
            CutShort::Checking => "ran its checks",
        };
        Some(format!(
            "run again with timeout={}: its timeout={} cancelled it while it {doing}",
            timeout_text(*more),
            timeout_text(*cancelled)
        ))
    }
}

impl TimedOut {
    /// Twice the timeout that cancelled it, at most the 7 days a `timeout=` may be: the timeout
    /// it runs again with, by itself.
    pub fn doubled(&self) -> u64 {
        self.timeout.saturating_mul(2).min(MAX_TIMEOUT)
    }

    /// What a failed step's `error` says of its timeout, if its timeout cancelled it.
    pub fn of_error(error: &str) -> Option<Self> {
        let said = error.lines().next()?.strip_prefix(TIMED_OUT)?;
        let (timeout, times) = match said.split_once(": it ran ") {
            Some((timeout, times)) => (timeout, Some(times)),
            None => (said, None),
        };
        let times = times.and_then(|times| {
            let (ran, waited) = times.split_once(" and had waited ")?;
            Some((span_secs(ran)?, span_secs(waited)?))
        });
        Some(Self {
            timeout: parse_timeout(timeout).ok()?,
            ran: times.map(|(ran, _)| ran),
            waited: times.map(|(_, waited)| waited),
        })
    }
}

/// `secs` in words, as [`crate::check_history::span`] says a time, in whole seconds under a
/// minute: `45 s`, `4 min 5 s`, `16 min`, `1 h`, `1 h 5 min`.
fn span(secs: u64) -> String {
    if secs < 60 {
        return format!("{secs} s");
    }
    crate::check_history::span(secs.saturating_mul(1000))
}

/// The seconds a time in words says (see [`span`]).
fn span_secs(text: &str) -> Option<u64> {
    let words: Vec<&str> = text.split(' ').collect();
    let mut secs: u64 = 0;
    for pair in words.chunks(2) {
        let [n, unit] = pair else {
            return None;
        };
        let unit = match *unit {
            "h" => 3600,
            "min" => 60,
            "s" => 1,
            _ => return None,
        };
        secs = secs.checked_add(n.parse::<u64>().ok()?.checked_mul(unit)?)?;
    }
    Some(secs)
}

#[cfg(test)]
mod tests {
    use super::super::controls::{RunPauses, StepMoved, Stop, unless_stopped};
    use super::super::routing::{Work, within_pauses};
    use super::*;
    use crate::agent::Delivered;
    use crate::llm::Provider;
    use crate::protocol::{RoundSignIn, Waiting};
    use anyhow::Result;

    fn minutes(n: u64) -> Duration {
        Duration::from_secs(n * 60)
    }

    /// 5 s off the ends of the clock's ticks: a member never starts as one ends.
    const OFF: Duration = Duration::from_secs(5);

    /// A member running a step's task: it queues the task for `queued`, saying it waits for a
    /// free slot, then runs it for `runs`, saying its model works, and delivers it. `report`
    /// is how the boss hears it, as a run's work does (see [`StepClock::reporting`]).
    async fn member(
        mut report: impl FnMut(Progress),
        queued: Duration,
        runs: Duration,
    ) -> Result<Delivered> {
        let slot = "waiting for a free slot on w1 (3 tasks ahead)";
        report(Progress::new(Phase::Queued, slot));
        tokio::time::sleep(queued).await;
        report(Progress {
            attempt: Some(1),
            attempts: Some(2),
            ..Progress::new(Phase::Running, "attempt 1 of 2: the model is working")
        });
        tokio::time::sleep(runs).await;
        Ok(Delivered {
            ok: true,
            output: "done".into(),
            ..Delivered::default()
        })
    }

    /// Step `id`'s task on a member that queues it for `queued` then runs it for `runs`, with
    /// `clock` as its timeout's clock.
    fn on_member(
        clock: &StepClock,
        id: &str,
        queued: Duration,
        runs: Duration,
    ) -> impl Future<Output = Result<Delivered>> + Send + 'static {
        let work = member(clock.clone().reporting(|_| {}), queued, runs);
        within_pauses(clock.clone(), RunPauses::default(), id.into(), true, work)
    }

    /// Issue #1629: a step with `timeout=1h` that waits 50 minutes in its member's queue for a
    /// free slot, then runs 20 minutes, isn't cancelled: its card says what it used once it
    /// runs. One that runs more than an hour after it starts is cancelled then, as before,
    /// saying how long it ran and had waited.
    #[tokio::test(start_paused = true)]
    async fn a_1h_timeout_counts_only_the_time_its_step_runs_not_its_50_minutes_in_a_queue() {
        let start = Instant::now();
        let clock = StepClock::at_member(Some(3600));
        let done = tokio::spawn(on_member(&clock, "docs", minutes(50) + OFF, minutes(20)));
        tokio::time::sleep(minutes(50)).await;
        assert_eq!(
            clock.used(),
            None,
            "its card says nothing of it before it runs"
        );
        tokio::time::sleep(OFF + minutes(16) + Duration::from_secs(1)).await;
        let used = clock.used().expect("it runs");
        assert_eq!(used.text, "ran 16 min of its 1 h");
        assert_eq!((used.ran_secs, used.timeout_secs), (960, 3600));
        assert!(done.await.unwrap().unwrap().ok, "it isn't cancelled");
        assert_eq!(start.elapsed(), minutes(70) + OFF);

        let start = Instant::now();
        let clock = StepClock::at_member(Some(3600));
        let error = on_member(&clock, "docs", minutes(50) + OFF, minutes(120))
            .await
            .unwrap_err();
        assert_eq!(start.elapsed(), minutes(110), "an hour after it started");
        assert_eq!(
            format!("{error:#}"),
            "cancelled: it took longer than its timeout=1h: it ran 1 h and had waited 50 min"
        );
        assert_eq!(
            error.downcast_ref::<TimedOut>(),
            Some(&TimedOut {
                timeout: 3600,
                ran: Some(3600),
                waited: Some(3000),
            })
        );
    }

    /// Issue #4476: a pull request step with `timeout=1h` whose round waits 5 hours for its
    /// model provider's sign-in at its member isn't cancelled: only the 40 minutes it ran
    /// before and after count.
    #[tokio::test(start_paused = true)]
    async fn a_round_that_waits_for_a_sign_in_longer_than_its_timeout_isnt_cancelled() {
        let clock = StepClock::at_member(Some(3600));
        let mut report = clock.clone().reporting(|_| {});
        let work = async move {
            let runs = Progress {
                attempt: Some(1),
                attempts: Some(2),
                ..Progress::new(Phase::Running, "review round 1 of 3 · attempt 1 of 2")
            };
            report(runs.clone());
            tokio::time::sleep(minutes(20)).await;
            report(Progress {
                waiting: Some(Waiting::Retry),
                sign_in: Some(Box::new(RoundSignIn {
                    provider: Provider::Copilot,
                    failed: true,
                    at: 1,
                    files: None,
                    too_large: false,
                    unread: false,
                })),
                ..Progress::new(Phase::PullRequest, "waiting for a sign-in")
            });
            tokio::time::sleep(minutes(300)).await;
            report(runs);
            tokio::time::sleep(minutes(20)).await;
            Ok(Delivered {
                ok: true,
                ..Delivered::default()
            })
        };
        let done = within_pauses(
            clock.clone(),
            RunPauses::default(),
            "ship".into(),
            true,
            work,
        );
        assert!(done.await.unwrap().ok, "it isn't cancelled");
    }

    /// Issue #1629: a step moved while it runs (#1309) starts its clock again on the member it
    /// moves to, which counts only the time it runs there: 40 minutes on w1, then 50 on w2
    /// after 30 in its queue, aren't cancelled by its 1 h timeout, though it ran 90 in all.
    #[tokio::test(start_paused = true)]
    async fn a_step_moved_while_running_starts_its_clock_again_on_the_new_member() {
        let first = StepClock::at_member(Some(3600));
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let work: Work = Box::pin(member(
            first.clone().reporting(|_| {}),
            minutes(10) + OFF,
            minutes(120),
        ));
        // Not a pull request step: no round in progress to hand on (#1600).
        let work = unless_stopped(work, stopped, None);
        let pauses = RunPauses::default();
        let on_w1 = tokio::spawn(within_pauses(
            first.clone(),
            pauses,
            "build".into(),
            true,
            work,
        ));
        tokio::time::sleep(minutes(50) + OFF).await;
        let why = "by you from w1: w1 is busy".into();
        stop.send(Stop {
            why,
            pull: false,
            again: None,
        })
        .unwrap();
        let moved = on_w1.await.unwrap().unwrap_err();
        assert!(moved.is::<StepMoved>(), "{moved:#}");
        assert_eq!(first.used().unwrap().text, "ran 40 min of its 1 h");

        // The run sends it to w2 with a clock of its own.
        let second = StepClock::at_member(Some(3600));
        assert_eq!(second.used(), None);
        let done = on_member(&second, "build", minutes(30) + OFF, minutes(50)).await;
        assert!(done.unwrap().ok, "it isn't cancelled");
        assert_eq!(second.used().unwrap().text, "ran 50 min of its 1 h");
    }

    /// Issue #1629: pausing the plan still stops a step's clock once its task runs. A step
    /// with `timeout=1h` queued 10 minutes, that runs 40 minutes, goes on through a 30-minute
    /// pause (its work goes on, as a pull request step's does) and runs 15 more, isn't
    /// cancelled: it ran 55 minutes, and the pause counts as neither running nor waiting.
    #[tokio::test(start_paused = true)]
    async fn a_pause_still_stops_the_clock_of_a_step_whose_task_runs() {
        let clock = StepClock::at_member(Some(3600));
        let pauses = RunPauses::default();
        let work = member(
            clock.clone().reporting(|_| {}),
            minutes(10) + OFF,
            minutes(85),
        );
        let done = tokio::spawn(within_pauses(
            clock.clone(),
            pauses.clone(),
            "ship".into(),
            false,
            work,
        ));
        tokio::time::sleep(minutes(50) + OFF).await;
        assert_eq!(clock.used().unwrap().text, "ran 40 min of its 1 h");
        assert!(pauses.pause_plan("you"));
        tokio::time::sleep(minutes(30)).await;
        assert_eq!(
            clock.used().unwrap().text,
            "ran 40 min of its 1 h",
            "paused"
        );
        assert!(pauses.resume_plan());
        assert!(done.await.unwrap().unwrap().ok, "it isn't cancelled");
        assert_eq!(
            clock.timed_out(3600).to_string(),
            "cancelled: it took longer than its timeout=1h: it ran 55 min and had waited 10 min"
        );
    }

    /// Issue #5226: a plan that is paused, or waits, takes a step back that its member says is
    /// queued and that never started, whether it says so before or after. One that started goes
    /// on, also once it queues again, and so does one whose member is away, until that says it
    /// is still queued.
    #[tokio::test(start_paused = true)]
    async fn a_held_plan_takes_back_a_queued_step_but_not_one_that_started() {
        use super::super::controls::StepStopped;
        use super::super::{Wait, WaitOn};

        let queued = || Progress::new(Phase::Queued, "waiting for a free slot on w1");
        let works = || Progress::new(Phase::Running, "the model is working");
        let holds: [fn(&RunPauses) -> bool; 2] = [
            |pauses| pauses.pause_plan("you"),
            |pauses| pauses.wait_for(WaitOn::new(Wait::Plan(6))),
        ];
        for hold in holds {
            for (before, after, taken_back) in [
                (vec![queued()], vec![], true),
                (vec![], vec![queued()], true),
                (vec![queued(), works()], vec![], false),
                (vec![works(), queued()], vec![queued()], false),
                (vec![queued(), gone()], vec![], false),
                (vec![queued(), gone()], vec![works()], false),
                (vec![queued(), gone()], vec![queued()], true),
            ] {
                let case = format!("{before:?} {after:?}");
                let (clock, pauses) = (StepClock::at_member(None), RunPauses::default());
                let run = on_peer(&clock, &pauses, Vec::new());
                before.iter().for_each(|progress| clock.saw(progress));
                tokio::time::sleep(OFF).await;
                assert!(!run.is_finished(), "{case}");
                assert!(hold(&pauses));
                after.iter().for_each(|progress| clock.saw(progress));
                tokio::time::sleep(OFF).await;
                assert_eq!(run.is_finished(), taken_back, "{case}");
                if taken_back {
                    assert!(run.await.unwrap().unwrap_err().is::<StepStopped>());
                } else {
                    run.abort();
                }
            }
        }
    }

    /// Issue #1629: a step's card says how much of its timeout it used once its task runs,
    /// and still does while it waits again (queued once more; reconnecting changes nothing).
    /// Work the boss does itself counts from its start. A step its timeout cancelled says how
    /// long it ran and had waited, which the resume dialog reads back; a run of an older
    /// release said neither.
    #[test]
    fn a_steps_card_says_what_it_used_of_its_timeout_and_its_cancellation_how_long_it_ran() {
        let clock = StepClock::at_member(Some(3600));
        let queued = Progress::new(
            Phase::Queued,
            "waiting for a free slot on w1 (next in line)",
        );
        clock.saw(&queued);
        clock.tally(minutes(44), false);
        assert_eq!((clock.runs(), clock.used()), (false, None));
        clock.saw(&Progress::new(Phase::Running, "the model is working"));
        clock.tally(minutes(16), true);
        assert_eq!(clock.used().unwrap().text, "ran 16 min of its 1 h");
        let gone = "lost the connection to w1; waiting up to 900 s for it to come back";
        clock.saw(&Progress::new(Phase::Reconnecting, gone));
        assert!(clock.runs() && clock.ticking());
        clock.saw(&queued);
        clock.tally(minutes(5), false);
        assert!(!clock.runs());
        assert_eq!(clock.used().unwrap().text, "ran 16 min of its 1 h");
        assert_eq!(
            clock.timed_out(3600).to_string(),
            "cancelled: it took longer than its timeout=1h: it ran 16 min and had waited 49 min"
        );
        assert_eq!(
            StepClock::running(Some(1800)).used().unwrap().text,
            "ran 0 s of its 30 min"
        );
        assert_eq!(StepClock::running(None).used(), None);

        let cancelled = TimedOut {
            timeout: 5400,
            ran: Some(5410),
            waited: Some(245),
        };
        let said = cancelled.to_string();
        assert_eq!(
            said,
            "cancelled: it took longer than its timeout=90m: it ran 1 h 30 min and had waited \
             4 min 5 s"
        );
        let read = TimedOut {
            ran: Some(5400),
            ..cancelled
        };
        assert_eq!(TimedOut::of_error(&format!("{said}\n")), Some(read));
        let older = "cancelled: it took longer than its timeout=1h";
        assert_eq!(
            TimedOut::of_error(older),
            Some(TimedOut {
                timeout: 3600,
                ran: None,
                waited: None,
            })
        );
        for other in [
            "check test failed",
            "stopped by its owner until it is resumed",
        ] {
            assert_eq!(TimedOut::of_error(other), None, "{other}");
        }
    }

    /// Issue #4664: a step's clock says what is left of its timeout, for its member to end a
    /// round before it. Once a limit stopped the round, what the member said goes with the
    /// cancellation, also while the round waits for its next try, until a round's model works
    /// again.
    #[test]
    fn a_steps_clock_says_what_is_left_and_what_the_limit_that_stopped_its_round_said() {
        assert_eq!(StepClock::at_member(None).time_left(), None);
        let clock = StepClock::at_member(Some(3600));
        let works = Progress {
            attempt: Some(1),
            attempts: Some(2),
            ..Progress::new(Phase::Running, "review round · attempt 1 of 2")
        };
        clock.saw(&works);
        clock.tally(minutes(16), true);
        assert_eq!(clock.time_left(), Some((minutes(44), minutes(60))));
        assert_eq!(clock.round_stop(), None);

        let said = "the round neared the end of its step's time limit after 40 minutes, having \
                    changed `src/a.rs`; the next try goes on from its 1 changed file";
        let expected = format!("Its last {}", said.strip_prefix("the ").unwrap());
        let stopped = Progress::new(Phase::Running, format!("review round · {said}"));
        clock.saw(&stopped);
        assert_eq!(clock.round_stop(), Some(expected.clone()));
        clock.saw(&Progress {
            waiting: Some(Waiting::Retry),
            ..Progress::new(
                Phase::PullRequest,
                format!("trying again at 14:05 UTC: {said}"),
            )
        });
        assert_eq!(clock.round_stop(), Some(expected));
        clock.saw(&works);
        assert_eq!(clock.round_stop(), None);
    }

    /// A member running a step's task whose model works for `before`, then resolves the
    /// conflicts the repository's newer commits brought for `merging`, saying so (in words
    /// only when `older`, as a release before #1943 did), then works `after` more, as its next
    /// attempt's model does once the checks between (which count apart, see
    /// [`checking_member`]) failed.
    async fn merging_member(
        mut report: impl FnMut(Progress),
        [before, merging, after]: [Duration; 3],
        older: bool,
    ) -> Result<Delivered> {
        report(Progress::new(Phase::Running, "the model is working"));
        tokio::time::sleep(before).await;
        let resolving = "the model is resolving conflicts from the repository update";
        report(Progress {
            merging: !older,
            ..Progress::new(Phase::Running, resolving)
        });
        tokio::time::sleep(merging).await;
        report(Progress::new(Phase::Running, "the model is working"));
        tokio::time::sleep(after).await;
        Ok(Delivered {
            ok: true,
            output: "done".into(),
            ..Delivered::default()
        })
    }

    /// Step `id`'s task on a [`merging_member`], with `clock` as its timeout's clock.
    fn on_merging_member(
        clock: &StepClock,
        id: &str,
        times: [Duration; 3],
        older: bool,
    ) -> impl Future<Output = Result<Delivered>> + Send + 'static {
        let work = merging_member(clock.clone().reporting(|_| {}), times, older);
        within_pauses(clock.clone(), RunPauses::default(), id.into(), true, work)
    }

    /// Issue #1943: the time a step resolves conflicts with main doesn't use up its timeout,
    /// as its time in a queue doesn't. A step with `timeout=1h` whose model works 40 minutes,
    /// then resolves the conflicts the repository update brought for 50, then works 15 more,
    /// isn't cancelled: it ran 55 minutes, and its card says the 50 merging didn't count. Its
    /// clock stops while it merges, and starts again once its model works again.
    #[tokio::test(start_paused = true)]
    async fn the_time_a_step_resolves_conflicts_with_main_doesnt_use_up_its_timeout() {
        let clock = StepClock::at_member(Some(3600));
        let times = [minutes(40) + OFF, minutes(50), minutes(15)];
        let done = tokio::spawn(on_merging_member(&clock, "review", times, false));
        tokio::time::sleep(minutes(41) + OFF).await;
        assert!(clock.seems_merging() && !clock.runs() && clock.ticking());
        assert_eq!(
            clock.used().unwrap().text,
            "ran 40 min of its 1 h, not counting 1 min merging its base branch"
        );
        tokio::time::sleep(minutes(50)).await;
        assert!(!clock.seems_merging() && clock.runs());
        assert!(done.await.unwrap().unwrap().ok, "it isn't cancelled");
        assert_eq!(
            clock.used().unwrap().text,
            "ran 55 min of its 1 h, not counting 50 min merging its base branch"
        );
        assert_eq!(
            clock.timed_out(3600).to_string(),
            "cancelled: it took longer than its timeout=1h: it ran 55 min and had waited 0 s",
            "the time it merged isn't time it waited either"
        );
    }

    /// Issue #1943: a step its timeout cancels while it resolves conflicts runs again once,
    /// by itself, with twice its timeout. Its member, on an older release, says only in words
    /// that it resolves them, so its clock counts that time: a step with `timeout=1h` that works
    /// 40 minutes, then resolves conflicts for 30, is cancelled at the hour while it merges.
    /// It runs again with `timeout=2h`, in which the same work ends. Cancelled so a second
    /// time, it doesn't run again; nor does a step cancelled while its model worked, or one
    /// that failed otherwise. Twice a timeout of 5 days is the longest a timeout may be, 7.
    #[tokio::test(start_paused = true)]
    async fn a_timeout_while_resolving_conflicts_resumes_the_step_once_with_twice_its_timeout() {
        let times = [minutes(40) + OFF, minutes(30), minutes(5)];
        let clock = StepClock::at_member(Some(3600));
        let start = Instant::now();
        let error = on_merging_member(&clock, "review", times, true)
            .await
            .unwrap_err();
        assert_eq!(start.elapsed(), minutes(60), "an hour after it started");
        assert!(clock.seems_merging(), "its words show it merges");
        let mut resumes = TimeoutResumes::default();
        assert_eq!(resumes.timeout("review"), None);
        assert_eq!(
            resumes.resume("review", Some(&clock), Some(&error)),
            Some(7200)
        );
        assert_eq!(resumes.timeout("review"), Some(7200));
        assert_eq!(
            resumes.note("review").unwrap(),
            "run again with timeout=2h: its timeout=1h cancelled it while it merged its base \
             branch"
        );

        // It runs again with its new timeout, and its work ends in it.
        let again = StepClock::at_member(resumes.timeout("review"));
        let done = on_merging_member(&again, "review", times, true).await;
        assert!(done.unwrap().ok, "it isn't cancelled");
        assert_eq!(again.used().unwrap().text, "ran 1 h 15 min of its 2 h");

        // Once only.
        assert_eq!(resumes.resume("review", Some(&clock), Some(&error)), None);
        assert_eq!(resumes.timeout("review"), Some(7200));

        // Not when its model worked, nor for another failure.
        let working = StepClock::at_member(Some(3600));
        let cancelled = on_member(&working, "docs", OFF, minutes(120))
            .await
            .unwrap_err();
        assert!(cancelled.is::<TimedOut>() && !working.seems_merging());
        assert_eq!(
            resumes.resume("docs", Some(&working), Some(&cancelled)),
            None
        );
        let failed = anyhow::anyhow!("check test failed");
        assert_eq!(resumes.resume("review2", Some(&clock), Some(&failed)), None);
        assert_eq!(resumes.resume("review2", Some(&clock), None), None);

        let days = |n: u64| n * 86_400;
        let long = TimedOut {
            timeout: days(5),
            ran: Some(days(5)),
            waited: Some(0),
        };
        assert_eq!(
            resumes.resume("week", Some(&clock), Some(&long.into())),
            Some(days(7))
        );
    }

    /// Issue #1943: the time a step merges is left out of its timeout only up to as long as its
    /// timeout, so a merge that doesn't end (resolving conflicts, then bringing main in and
    /// resolving again for as long as main moves) can't hold its slot with nothing to stop it.
    /// A step with `timeout=1h` whose model works 40 minutes, then whose member stays merging,
    /// isn't cancelled in its first hour merging, which doesn't count; the time it merges past
    /// that does, and its card says so. It is cancelled two hours after it started, twice its
    /// timeout, and runs again once with twice its timeout.
    #[tokio::test(start_paused = true)]
    async fn a_step_whose_member_stays_merging_past_its_timeout_is_cancelled() {
        let clock = StepClock::at_member(Some(3600));
        let start = Instant::now();
        let times = [minutes(40) + OFF, minutes(600), minutes(5)];
        let work = tokio::spawn(on_merging_member(&clock, "review", times, false));
        tokio::time::sleep(minutes(90) + OFF).await;
        let used = clock.used().unwrap();
        assert_eq!(
            used.text,
            "ran 40 min of its 1 h, not counting 50 min merging its base branch"
        );
        assert!(
            !used.merging_counts && !clock.runs(),
            "within its first hour"
        );
        tokio::time::sleep(minutes(20)).await;
        let used = clock.used().unwrap();
        assert_eq!(
            used.text,
            "ran 50 min of its 1 h, not counting 1 h merging its base branch"
        );
        assert!(
            used.merging_counts && clock.runs(),
            "past it, its merging counts"
        );
        let error = work.await.unwrap().unwrap_err();
        assert_eq!(start.elapsed(), minutes(120), "twice its timeout");
        assert_eq!(
            format!("{error:#}"),
            "cancelled: it took longer than its timeout=1h: it ran 1 h and had waited 0 s"
        );
        assert_eq!(
            TimeoutResumes::default().resume("review", Some(&clock), Some(&error)),
            Some(7200)
        );
    }

    /// A member running a step's task: each attempt's model works for its time in `models`,
    /// then its runtime runs the step's checks for `checks`, saying so, or, when `unsaid`, only
    /// in its words, in a phase this release doesn't know. Each attempt's checks but the last
    /// fail.
    async fn checking_member(
        mut report: impl FnMut(Progress),
        models: Vec<Duration>,
        checks: Duration,
        unsaid: bool,
    ) -> Result<Delivered> {
        let phase = if unsaid {
            Phase::Other
        } else {
            Phase::Checking
        };
        for (n, model) in (1u32..).zip(models) {
            let working = match n {
                1 => "the model is working",
                _ => "the model is working, told what failed (changed)",
            };
            let attempt = format!("attempt {n} of 2: ");
            report(Progress::new(Phase::Running, format!("{attempt}{working}")));
            tokio::time::sleep(model).await;
            let checking = "running check changed (3 of 3); fmt passed, clippy passed";
            report(Progress::new(phase, format!("{attempt}{checking}")));
            tokio::time::sleep(checks).await;
        }
        Ok(Delivered {
            ok: true,
            output: "done".into(),
            ..Delivered::default()
        })
    }

    /// Step `id`'s task on a [`checking_member`], with `clock` as its timeout's clock.
    fn on_checking_member(
        clock: &StepClock,
        id: &str,
        models: Vec<Duration>,
        checks: Duration,
        unsaid: bool,
    ) -> impl Future<Output = Result<Delivered>> + Send + 'static {
        let work = checking_member(clock.clone().reporting(|_| {}), models, checks, unsaid);
        within_pauses(clock.clone(), RunPauses::default(), id.into(), true, work)
    }

    /// Issue #2004: the time the runtime runs a step's checks after its model doesn't use up
    /// its timeout, as its time in a queue doesn't. A step with `timeout=1h` whose model
    /// finishes its first attempt in 45 minutes, then whose checks run 20, past the hour, isn't
    /// cancelled: it ran 45 minutes, and its card says the 20 checking apart. Its clock stops
    /// while its member says it runs its checks; that time is neither time it ran nor time it
    /// waited.
    #[tokio::test(start_paused = true)]
    async fn a_step_whose_model_finishes_in_time_passes_though_its_checks_run_past_its_timeout() {
        let clock = StepClock::at_member(Some(3600));
        let start = Instant::now();
        let model = vec![minutes(45) + OFF];
        let done = tokio::spawn(on_checking_member(
            &clock,
            "review",
            model,
            minutes(20),
            false,
        ));
        tokio::time::sleep(minutes(55) + OFF).await;
        assert!(clock.seems_checking() && !clock.runs() && clock.ticking());
        assert_eq!(
            clock.used().unwrap().text,
            "ran 45 min of its 1 h; checks 10 min, counted apart"
        );
        assert!(done.await.unwrap().unwrap().ok, "it isn't cancelled");
        assert_eq!(start.elapsed(), minutes(65) + OFF, "past its hour");
        assert_eq!(
            clock.used().unwrap().text,
            "ran 45 min of its 1 h; checks 20 min, counted apart"
        );
        assert_eq!(
            clock.timed_out(3600).to_string(),
            "cancelled: it took longer than its timeout=1h: it ran 45 min and had waited 0 s",
            "the time its checks ran isn't time it waited either"
        );
    }

    /// Issue #2004: a model that itself runs past its step's timeout is still cancelled, as
    /// before. A step with `timeout=1h` whose model works 30 minutes, whose checks then run 20
    /// and fail, and whose next attempt's model works 40 more, is cancelled once its models
    /// have worked an hour, 80 minutes after it started, its checks' 20 counted apart. Its
    /// timeout cancelled it while its model worked, so it doesn't run again.
    #[tokio::test(start_paused = true)]
    async fn a_model_that_itself_runs_past_its_steps_timeout_is_still_cancelled() {
        let clock = StepClock::at_member(Some(3600));
        let start = Instant::now();
        let models = vec![minutes(30) + OFF, minutes(40)];
        let error = on_checking_member(&clock, "build", models, minutes(20), false)
            .await
            .unwrap_err();
        assert_eq!(start.elapsed(), minutes(80), "an hour of its models' work");
        assert_eq!(
            format!("{error:#}"),
            "cancelled: it took longer than its timeout=1h: it ran 1 h and had waited 0 s"
        );
        assert_eq!(
            clock.used().unwrap().text,
            "ran 1 h of its 1 h; checks 20 min, counted apart"
        );
        assert!(!clock.seems_checking(), "its model worked");
        assert_eq!(
            TimeoutResumes::default().resume("build", Some(&clock), Some(&error)),
            None
        );
    }

    /// Issue #2004: a step its timeout still cancels while it runs its checks runs again once,
    /// by itself, with twice its timeout, as one cancelled while it merges does. Its member
    /// says only in words that it runs them, in a phase this release doesn't know, so its clock
    /// counts that time: a step with `timeout=1h` whose model works 45 minutes, then whose
    /// checks run 20, is cancelled at the hour while they run. It runs again with
    /// `timeout=2h`, in which the same work ends. Cancelled so a second time, it doesn't run
    /// again, nor does a step that ran again once after its timeout cancelled it merging.
    #[tokio::test(start_paused = true)]
    async fn a_timeout_while_a_step_runs_its_checks_resumes_it_once_with_twice_its_timeout() {
        let model = || vec![minutes(45) + OFF];
        let clock = StepClock::at_member(Some(3600));
        let start = Instant::now();
        let error = on_checking_member(&clock, "review", model(), minutes(20), true)
            .await
            .unwrap_err();
        assert_eq!(start.elapsed(), minutes(60), "an hour after it started");
        assert!(
            clock.seems_checking() && !clock.seems_merging(),
            "its words show it runs its checks"
        );
        assert_eq!(clock.used().unwrap().text, "ran 1 h of its 1 h");
        let mut resumes = TimeoutResumes::default();
        assert_eq!(
            resumes.resume("review", Some(&clock), Some(&error)),
            Some(7200)
        );
        assert_eq!(resumes.timeout("review"), Some(7200));
        assert_eq!(
            resumes.note("review").unwrap(),
            "run again with timeout=2h: its timeout=1h cancelled it while it ran its checks"
        );

        // It runs again with its new timeout, and its work ends in it.
        let again = StepClock::at_member(resumes.timeout("review"));
        let done = on_checking_member(&again, "review", model(), minutes(20), true).await;
        assert!(done.unwrap().ok, "it isn't cancelled");
        assert_eq!(again.used().unwrap().text, "ran 1 h 5 min of its 2 h");

        // Once only, whatever it did when its timeout cancelled it.
        assert_eq!(resumes.resume("review", Some(&clock), Some(&error)), None);
        let merging = StepClock::at_member(Some(3600));
        let resolving = "the model is resolving conflicts from the repository update";
        merging.saw(&Progress {
            merging: true,
            ..Progress::new(Phase::Running, resolving)
        });
        assert_eq!(
            resumes.resume("docs", Some(&merging), Some(&error)),
            Some(7200)
        );
        assert_eq!(resumes.resume("docs", Some(&clock), Some(&error)), None);
        assert_eq!(
            resumes.note("docs").unwrap(),
            "run again with timeout=2h: its timeout=1h cancelled it while it merged its base \
             branch"
        );
    }

    /// Issue #2004: a step's card says the time its checks ran apart from what it used of its
    /// timeout: "ran 52 min of its 1 h; checks 14 min, counted apart". Its member's checks stop
    /// its clock, a wait for a check slot among them (a dropped connection changes nothing),
    /// and its clock runs again once its next attempt's model works. A pull request round
    /// merging its base branch in counts its checks as merging, said apart as before.
    #[test]
    fn a_steps_card_says_the_time_its_checks_ran_apart_from_its_timeout() {
        let clock = StepClock::at_member(Some(3600));
        let working = "attempt 1 of 2: the model is working";
        clock.saw(&Progress::new(Phase::Running, working));
        clock.tally(minutes(30), true);
        let fmt = "attempt 1 of 2: running check fmt (1 of 3)";
        clock.saw(&Progress::new(Phase::Checking, fmt));
        assert!(!clock.runs() && clock.ticking() && clock.seems_checking());
        clock.tally(minutes(4), false);
        assert_eq!(
            clock.used().unwrap().text,
            "ran 30 min of its 1 h; checks 4 min, counted apart"
        );
        let slot = "waiting for a check slot on this machine (3 checks running)";
        clock.saw(&Progress::new(Phase::Checking, slot));
        clock.tally(minutes(6), false);
        let gone = "lost the connection to w1; waiting up to 900 s for it to come back";
        clock.saw(&Progress::new(Phase::Reconnecting, gone));
        assert!(!clock.runs() && clock.seems_checking());
        clock.tally(minutes(4), false);
        let again = "attempt 2 of 2: the model is working, told what failed (changed)";
        clock.saw(&Progress::new(Phase::Running, again));
        assert!(clock.runs() && !clock.seems_checking());
        clock.tally(minutes(22), true);
        assert_eq!(
            clock.used().unwrap().text,
            "ran 52 min of its 1 h; checks 14 min, counted apart"
        );

        let round = "pull request #5: conflict update: running check test (1 of 1)";
        clock.saw(&Progress {
            merging: true,
            ..Progress::new(Phase::Checking, round)
        });
        assert!(!clock.runs() && clock.seems_merging());
        clock.tally(minutes(25), false);
        assert_eq!(
            clock.used().unwrap().text,
            "ran 52 min of its 1 h, not counting 25 min merging its base branch; checks 14 min, \
             counted apart"
        );
    }

    /// A member following pull request step `ship`'s pull request: its rounds run for `runs`,
    /// then it says the pull request is ready, and once `pauses` no longer hold its merge, the
    /// boss merges it, which takes a minute, and it delivers.
    async fn pull_member(
        mut report: impl FnMut(Progress),
        pauses: RunPauses,
        runs: Duration,
    ) -> Result<Delivered> {
        report(Progress::new(Phase::Running, "the model is working"));
        tokio::time::sleep(runs).await;
        let url = "https://github.com/o/r/pull/5";
        report(Progress {
            ready_pull_request: Some(crate::protocol::ReadyPullRequest {
                url: url.into(),
                number: 5,
                head: "abc123".into(),
                base: "main".into(),
                base_commit: "b".repeat(40),
                without_ci: None,
            }),
            waiting: Some(Waiting::Merge),
            ..Progress::new(
                Phase::PullRequest,
                format!("pull request #5: ready ({url})"),
            )
        });
        let mut changes = pauses.subscribe();
        changes
            .wait_for(|p| !p.merge_holds.contains_key("ship"))
            .await?;
        tokio::time::sleep(minutes(1)).await;
        Ok(Delivered {
            ok: true,
            output: "merged pull request #5".into(),
            ..Delivered::default()
        })
    }

    /// Issue #2607: a pull request step with `timeout=1h` whose rounds run 20 minutes, then
    /// whose ready pull request's merge is held for 5 hours, isn't cancelled: the time it is
    /// ready and held counts as waited, not run, and its card says so. Released, the boss
    /// merges it, and the minute that takes counts again.
    #[tokio::test(start_paused = true)]
    async fn a_ready_pull_request_held_past_its_timeout_isnt_cancelled_and_merges_once_released() {
        let clock = StepClock::at_member(Some(3600));
        let pauses = RunPauses::default();
        assert!(pauses.hold_merge("ship", "you"));
        let work = pull_member(
            clock.clone().reporting(|_| {}),
            pauses.clone(),
            minutes(20) + OFF,
        );
        let done = tokio::spawn(within_pauses(
            clock.clone(),
            pauses.clone(),
            "ship".into(),
            false,
            work,
        ));
        tokio::time::sleep(minutes(5 * 60) + OFF).await;
        assert!(!done.is_finished(), "held 4 h 40 min, it isn't cancelled");
        assert!(!clock.runs() && clock.ticking());
        assert_eq!(
            clock.used().unwrap().text,
            "ran 20 min of its 1 h, not counting 4 h 40 min with its merge held"
        );
        assert_eq!(
            clock.timed_out(3600).to_string(),
            "cancelled: it took longer than its timeout=1h: it ran 20 min and had waited 4 h \
             40 min",
            "the held time counts as waited"
        );

        assert!(pauses.release_merge("ship"));
        let merged = done.await.unwrap().unwrap();
        assert!(merged.ok && merged.output == "merged pull request #5");
        assert!(clock.runs());
        assert_eq!(clock.counted_ms().unwrap() / 60_000, 21);
        assert_eq!(
            clock.used().unwrap().text,
            "ran 21 min of its 1 h, not counting 4 h 40 min with its merge held"
        );
    }

    /// Issue #2607: only the time its pull request is ready leaves a held merge out of the
    /// step's timeout. A held step whose rounds run 2 hours before its pull request is ready is
    /// cancelled at its 1 h timeout, as before. A hold of every merge leaves the ready time out
    /// too, and its time counts again once that hold ends.
    #[tokio::test(start_paused = true)]
    async fn a_held_pull_request_steps_other_work_still_counts_against_its_timeout() {
        let clock = StepClock::at_member(Some(3600));
        let pauses = RunPauses::default();
        assert!(pauses.hold_merge("ship", "you"));
        let work = pull_member(
            clock.clone().reporting(|_| {}),
            pauses.clone(),
            minutes(120),
        );
        let start = Instant::now();
        let error = within_pauses(clock.clone(), pauses, "ship".into(), false, work)
            .await
            .unwrap_err();
        assert_eq!(start.elapsed(), minutes(60));
        assert_eq!(
            format!("{error:#}"),
            "cancelled: it took longer than its timeout=1h: it ran 1 h and had waited 0 s"
        );

        let clock = StepClock::at_member(Some(3600));
        clock.saw(&Progress::new(Phase::Running, "the model is working"));
        clock.freeze(true);
        assert!(clock.runs(), "not ready yet");
        clock.tally(minutes(10), true);
        clock.saw(&Progress {
            waiting: Some(Waiting::Merge),
            ..Progress::new(
                Phase::PullRequest,
                "pull request #5: ready for you to merge",
            )
        });
        assert!(!clock.runs(), "ready, and every merge is held");
        clock.tally(minutes(90), false);
        clock.freeze(false);
        assert!(clock.runs(), "the hold of every merge ended");
        clock.tally(minutes(2), true);
        assert_eq!(
            clock.used().unwrap().text,
            "ran 12 min of its 1 h, not counting 1 h 30 min with its merge held"
        );
    }

    /// What a peer says while attempt `attempt`'s model works: its activity, with `note` as
    /// what it does, and `slept` as how long the peer's machine slept in the attempt so far, in
    /// a count of its own.
    fn working(attempt: u32, note: &str, slept: Option<u64>) -> Progress {
        Progress {
            attempt: Some(attempt),
            attempts: Some(2),
            activity: Some(Activity {
                note: Some(note.into()),
                slept_secs: slept,
                sleep_count: slept.map(|_| attempt),
                ..Activity::default()
            }),
            ..Progress::new(Phase::Running, "the model is working")
        }
    }

    fn gone() -> Progress {
        let gone = "lost the connection to w1; waiting up to 900 s for it to come back";
        Progress::new(Phase::Reconnecting, gone)
    }

    /// A step's task with `timeout=1h` on a fake peer that says each of `says` after the time
    /// before it, then works on without end, with `clock` as its timeout's clock.
    fn on_peer(
        clock: &StepClock,
        pauses: &RunPauses,
        says: Vec<(Duration, Progress)>,
    ) -> tokio::task::JoinHandle<Result<Delivered>> {
        let mut report = clock.clone().reporting(|_| {});
        let work = async move {
            for (after, progress) in says {
                tokio::time::sleep(after).await;
                report(progress);
            }
            std::future::pending().await
        };
        let (clock, pauses) = (clock.clone(), pauses.clone());
        tokio::spawn(within_pauses(clock, pauses, "build".into(), true, work))
    }

    /// This agent restarts: the run of `clock`'s step ends with it, and `down` later the step
    /// goes on with the clock its run kept in its file, by a machine's clock that goes on as
    /// the test's paused time does from `epoch`.
    async fn restarted(
        clock: &StepClock,
        run: tokio::task::JoinHandle<Result<Delivered>>,
        epoch: Instant,
        down: Duration,
    ) -> StepClock {
        let now_ms = || 1_790_000_000_000 + epoch.elapsed().as_millis() as u64;
        let kept = serde_json::to_string(&clock.kept(7, false, now_ms()).unwrap()).unwrap();
        run.abort();
        assert!(run.await.unwrap_err().is_cancelled());
        tokio::time::sleep(down).await;
        StepClock::again(&serde_json::from_str(&kept).unwrap(), now_ms())
    }

    fn ran(clock: &StepClock) -> String {
        clock.used().unwrap().text
    }

    /// Issue #4360: a boss that restarts while a step runs goes on with the step's clock when
    /// it sends the step again to its peer. A step with `timeout=1h` queued 10 minutes there
    /// ends an hour after it started, however often the boss restarted: its card counts from
    /// its first start too, with the 5 minutes the boss was gone, as its peer ran on.
    #[tokio::test(start_paused = true)]
    async fn a_step_keeps_its_clock_and_its_limit_across_one_boss_restart_and_two_in_a_row() {
        for restarts in [1, 2] {
            let epoch = Instant::now();
            let pauses = RunPauses::default();
            let mut clock = StepClock::at_member(Some(3600));
            let queued = Progress::new(Phase::Queued, "waiting for a free slot on w1");
            let first = vec![
                (Duration::ZERO, queued),
                (minutes(10) + OFF, working(1, "reads the code", None)),
            ];
            let mut run = on_peer(&clock, &pauses, first);
            tokio::time::sleep(minutes(30) + OFF).await;
            assert_eq!(ran(&clock), "ran 20 min of its 1 h");
            for n in 1..=restarts {
                clock = restarted(&clock, run, epoch, minutes(5)).await;
                assert_eq!(ran(&clock), format!("ran {} min of its 1 h", 10 + 15 * n));
                // Its peer says again what it said last, then what it does now.
                let says = vec![
                    (OFF, working(1, "reads the code", None)),
                    (minutes(1), working(1, "edits the code", None)),
                ];
                run = on_peer(&clock, &pauses, says);
                tokio::time::sleep(minutes(10)).await;
            }
            let error = run.await.unwrap().unwrap_err();
            assert_eq!(epoch.elapsed(), minutes(70), "{restarts}: its first limit");
            assert_eq!(
                format!("{error:#}"),
                "cancelled: it took longer than its timeout=1h: it ran 1 h and had waited 10 min"
            );
        }
    }

    /// Issue #4360: the boss and a step's peer were both off for 12 hours, as when they share a
    /// machine. A peer that came back without the step starts it from the beginning, so its
    /// `timeout=1h` counts from there too: neither those hours nor its 40 minutes before them.
    #[tokio::test(start_paused = true)]
    async fn a_step_its_peer_came_back_without_after_both_restarted_has_its_whole_timeout() {
        let epoch = Instant::now();
        let pauses = RunPauses::default();
        let clock = StepClock::at_member(Some(3600));
        let says = vec![(Duration::ZERO, working(1, "reads the code", None))];
        let run = on_peer(&clock, &pauses, says);
        tokio::time::sleep(minutes(40)).await;
        let clock = restarted(&clock, run, epoch, minutes(12 * 60)).await;
        let anew = Progress {
            starts_anew: true,
            ..Progress::new(
                Phase::Queued,
                "sent again to w1, which came back without it",
            )
        };
        let says = vec![
            (OFF, anew),
            (minutes(2), working(1, "reads the code", None)),
            (minutes(1), working(1, "edits the code", None)),
        ];
        let back = Instant::now();
        let run = on_peer(&clock, &pauses, says);
        tokio::time::sleep(minutes(12) + OFF * 2).await;
        assert_eq!(ran(&clock), "ran 10 min of its 1 h");
        let error = run.await.unwrap().unwrap_err();
        assert!(format!("{error:#}").starts_with(TIMED_OUT), "{error:#}");
        let took = back.elapsed();
        assert!(took.abs_diff(minutes(62)) <= TICK, "{took:?}");
    }

    /// Issue #4360: what doesn't count toward a step's timeout doesn't while the boss is gone
    /// either: its wait in its peer's queue, its pause and its checks. The time it merges
    /// counts once it merged as long as its timeout, as it does with the boss there.
    #[test]
    fn a_restart_counts_the_time_the_boss_was_gone_as_what_the_step_did() {
        let after = |says: Progress, paused: bool, gone: Duration| {
            let clock = StepClock::at_member(Some(3600));
            clock.saw(&working(1, "reads the code", None));
            clock.tally(minutes(20), true);
            clock.saw(&says);
            let kept = clock.kept(7, paused, 1_000).unwrap();
            ran(&StepClock::again(&kept, 1_000 + gone.as_millis() as u64))
        };
        let queued = Progress::new(Phase::Queued, "waiting for a free slot on w1");
        assert_eq!(after(queued, false, minutes(30)), "ran 20 min of its 1 h");
        let works = working(1, "edits the code", None);
        assert_eq!(after(works, true, minutes(30)), "ran 20 min of its 1 h");
        let checks = Progress::new(Phase::Checking, "running check fmt (1 of 3)");
        assert_eq!(
            after(checks, false, minutes(30)),
            "ran 20 min of its 1 h; checks 30 min, counted apart"
        );
        let merges = Progress {
            merging: true,
            ..Progress::new(Phase::Running, "resolving pull request conflicts")
        };
        let merged = after(merges, false, minutes(75));
        assert!(merged.starts_with("ran 35 min of its 1 h"), "{merged}");
    }

    /// Issue #4360: the time a peer says its machine slept in an attempt is left out of the
    /// step's timeout and of its card's time once, however often the peer says its total, and
    /// also after the boss restarted. A step with `timeout=1h` whose peer slept 15 minutes, and
    /// 10 more after the boss restarted, ends 85 minutes after it started.
    #[tokio::test(start_paused = true)]
    async fn the_time_a_peer_slept_is_left_out_once_also_after_a_boss_restart() {
        let epoch = Instant::now();
        let pauses = RunPauses::default();
        let clock = StepClock::at_member(Some(3600));
        let says = vec![
            (OFF, working(1, "reads the code", None)),
            (minutes(20), gone()),
            // Back 15 minutes later, it says first what it said last before it slept.
            (minutes(15), working(1, "reads the code", None)),
            (minutes(1), working(1, "edits the code", Some(900))),
            (minutes(1), working(1, "edits the code", Some(900))),
            (minutes(1), working(1, "runs a test", Some(900))),
        ];
        let run = on_peer(&clock, &pauses, says);
        tokio::time::sleep(minutes(40) + OFF * 2).await;
        assert_eq!(ran(&clock), "ran 25 min of its 1 h");

        let clock = restarted(&clock, run, epoch, minutes(5)).await;
        assert_eq!(ran(&clock), "ran 30 min of its 1 h");
        let says = vec![
            (OFF, working(1, "runs a test", Some(900))),
            (minutes(1), working(1, "reads its output", Some(900))),
            (minutes(1), gone()),
            (minutes(10), working(1, "reads its output", Some(900))),
            (minutes(1), working(1, "edits the code", Some(1500))),
        ];
        let run = on_peer(&clock, &pauses, says);
        tokio::time::sleep(minutes(15)).await;
        assert_eq!(ran(&clock), "ran 35 min of its 1 h");
        run.await.unwrap().unwrap_err();
        assert_eq!(epoch.elapsed(), minutes(85));
        assert_eq!(ran(&clock), "ran 1 h of its 1 h");
    }

    /// Issue #4360: time a peer slept that didn't count anyway, as the step was paused, isn't
    /// taken from the time it ran, whether the pause came before the peer was back or after:
    /// only the time until it was back can have been its sleep. Nor does a peer whose attempt
    /// slept longer than its step's clock ran take the clock below zero.
    #[test]
    fn a_peers_sleep_while_its_step_was_paused_isnt_left_out_twice() {
        let slept = |away: [(u64, bool); 2], back: [(u64, bool); 2], secs: u64| {
            let clock = StepClock::at_member(Some(3600));
            clock.saw(&working(1, "reads the code", None));
            clock.tally(minutes(20), true);
            clock.saw(&working(1, "edits the code", None));
            clock.saw(&gone());
            for (time, counted) in away {
                clock.tally(minutes(time), counted);
            }
            clock.saw(&working(1, "edits the code", None));
            for (time, counted) in back {
                clock.tally(minutes(time), counted);
            }
            clock.saw(&working(1, "runs a test", Some(secs)));
            ran(&clock)
        };
        let asleep_paused = slept([(1, true), (10, false)], [(1, true), (0, true)], 600);
        assert_eq!(asleep_paused, "ran 22 min of its 1 h");
        let paused_after = slept([(1, true), (10, true)], [(10, false), (1, true)], 600);
        assert_eq!(paused_after, "ran 22 min of its 1 h");
        let too_long = slept([(1, true), (1, true)], [(1, true), (1, true)], 90_000);
        assert_eq!(too_long, "ran 20 min of its 1 h");
    }

    /// Issue #4360: a step paused while its peer slept has none of the time it ran before that
    /// taken for the sleep, also when its peer never lost the connection: the latest time since
    /// its last activity is what the peer slept.
    #[test]
    fn a_peers_sleep_without_a_lost_connection_is_taken_from_the_latest_time() {
        let clock = StepClock::at_member(Some(3600));
        clock.saw(&working(1, "reads the code", None));
        clock.tally(minutes(20), true);
        clock.saw(&working(1, "edits the code", None));
        clock.tally(minutes(5), true);
        clock.tally(minutes(10), false);
        clock.saw(&working(1, "runs a test", Some(600)));
        assert_eq!(ran(&clock), "ran 25 min of its 1 h");
    }

    /// Issue #4360: a sleep of this machine and the peer's at once is left out of a step's
    /// timeout once, whichever of this machine's clocks went on meanwhile, and whether the
    /// connection was lost or not: the time the step ran before it still counts.
    #[tokio::test(start_paused = true)]
    async fn a_sleep_of_the_boss_and_the_peer_together_is_left_out_once() {
        let asleep = minutes(120);
        for (goes_on, reconnects) in [(false, false), (false, true), (true, false), (true, true)] {
            let clock = StepClock::at_member(Some(3600));
            let says = vec![(Duration::ZERO, working(1, "reads the code", None))];
            let run = on_peer(&clock, &RunPauses::default(), says);
            tokio::time::sleep(minutes(20) + OFF).await;
            if goes_on {
                tokio::time::advance(asleep).await;
            } else {
                crate::awake::fake::sleep(asleep);
            }
            if reconnects {
                clock.saw(&gone());
                tokio::time::sleep(OFF).await;
                clock.saw(&working(1, "reads the code", None));
            }
            tokio::time::sleep(OFF).await;
            clock.saw(&working(1, "edits the code", Some(asleep.as_secs())));
            tokio::time::sleep(minutes(5)).await;
            let ran = Duration::from_millis(clock.counted_ms().unwrap());
            assert!(
                ran.abs_diff(minutes(25)) <= 3 * TICK,
                "{goes_on} {reconnects}: {ran:?}"
            );
            run.abort();
        }
    }

    /// Issue #4360: a step waiting for its peer to stop it, to start again there, goes on
    /// waiting past its timeout and through a pause: only its peer's answer ends that wait.
    #[tokio::test(start_paused = true)]
    async fn neither_a_timeout_nor_a_pause_ends_the_wait_to_start_again_on_the_same_peer() {
        let clock = StepClock::running(Some(60));
        let pauses = RunPauses::default();
        let (answer, answered) = tokio::sync::oneshot::channel::<()>();
        let work = async move {
            answered.await?;
            Ok("stopped")
        };
        clock.starts_again(true);
        let run = within_pauses(clock.clone(), pauses.clone(), "build".into(), true, work);
        let run = tokio::spawn(run);
        tokio::time::sleep(minutes(5)).await;
        assert!(!run.is_finished(), "its timeout ended the wait");
        assert!(pauses.pause_step("build", "you"));
        tokio::time::sleep(minutes(5)).await;
        assert!(!run.is_finished(), "the pause ended the wait");
        answer.send(()).unwrap();
        assert_eq!(run.await.unwrap().unwrap(), "stopped");
    }

    /// Issue #4360: an attempt its peer starts over after a failed probe keeps its number and
    /// its clock, with the total it slept: its timeout goes on, and nothing is left out again.
    /// The next attempt counts its own sleep from zero, on the same clock.
    #[test]
    fn an_attempt_started_over_after_a_failed_probe_keeps_its_clock() {
        let clock = StepClock::at_member(Some(3600));
        clock.saw(&working(1, "reads the code", None));
        clock.tally(minutes(30), true);
        clock.saw(&working(1, "edits the code", Some(600)));
        assert_eq!(ran(&clock), "ran 20 min of its 1 h");
        let probe = "attempt 1 of 2: starting over, as its model didn't answer";
        clock.saw(&Progress {
            attempt: Some(1),
            ..Progress::new(Phase::Running, probe)
        });
        clock.tally(minutes(5), true);
        clock.saw(&working(1, "reads the code", Some(600)));
        assert_eq!(ran(&clock), "ran 25 min of its 1 h");
        clock.tally(minutes(15), true);
        clock.saw(&working(2, "reads what failed", Some(300)));
        assert_eq!(ran(&clock), "ran 35 min of its 1 h");
    }

    /// Issue #4360: a pull request round tried again under the same name and attempt number says
    /// a total that starts anew: a sleep shorter than the first try's is left out too.
    #[test]
    fn a_sleep_is_left_out_also_when_its_peers_total_starts_anew() {
        let clock = StepClock::at_member(Some(3600));
        clock.saw(&working(1, "reads the code", None));
        clock.tally(minutes(20), true);
        clock.saw(&working(1, "edits the code", Some(600)));
        assert_eq!(ran(&clock), "ran 10 min of its 1 h");
        clock.saw(&working(1, "reads the code", None));
        clock.tally(minutes(15), true);
        clock.saw(&working(1, "edits the code", Some(300)));
        assert_eq!(ran(&clock), "ran 20 min of its 1 h");
    }

    /// Issue #4360: a step that commits after its model says no attempt but goes on with the
    /// same count, so only what its peer slept since is left out. A round tried again under the
    /// same name and attempt number counts anew: its first sleep is left out whole, also when
    /// it is longer than all the first try's.
    #[test]
    fn a_sleep_is_left_out_by_its_count_not_by_its_attempts_number() {
        let clock = StepClock::at_member(Some(3600));
        clock.saw(&working(1, "reads the code", None));
        clock.tally(minutes(40), true);
        clock.saw(&working(1, "edits the code", Some(600)));
        assert_eq!(ran(&clock), "ran 30 min of its 1 h");
        clock.tally(minutes(10), true);
        clock.saw(&Progress {
            attempt: None,
            ..working(1, "edits the code", Some(900))
        });
        assert_eq!(ran(&clock), "ran 35 min of its 1 h");

        clock.tally(minutes(20), true);
        let mut again = working(1, "reads the code", Some(1200));
        again.activity.as_mut().unwrap().sleep_count = Some(2);
        clock.saw(&again);
        assert_eq!(ran(&clock), "ran 35 min of its 1 h");
    }

    /// Issue #4360: a peer back from a sleep longer than its step had left doesn't have the
    /// step ended for it: the step goes on until its activity says how long the peer slept,
    /// then ends once it ran its hour. A peer that doesn't say it slept has its step ended at
    /// its first new activity, and one that says no activity at all soon after it is back.
    #[tokio::test(start_paused = true)]
    async fn a_step_isnt_ended_for_a_sleep_longer_than_the_time_it_had_left() {
        let before = || {
            vec![
                (OFF, working(1, "reads the code", None)),
                (minutes(50), gone()),
                (minutes(14), working(1, "reads the code", None)),
            ]
        };
        let ends = async |then: Vec<(Duration, Progress)>| {
            let start = Instant::now();
            let clock = StepClock::at_member(Some(3600));
            let says = before().into_iter().chain(then).collect();
            let run = on_peer(&clock, &RunPauses::default(), says);
            run.await.unwrap().unwrap_err();
            start.elapsed()
        };
        let told = working(1, "edits the code", Some(14 * 60));
        assert_eq!(ends(vec![(minutes(1), told)]).await, minutes(74));

        let untold = working(1, "edits the code", None);
        let ended = ends(vec![(minutes(1), untold)]).await;
        assert!(
            ended > minutes(65) && ended <= minutes(65) + TICK,
            "{ended:?}"
        );
        let ended = ends(Vec::new()).await;
        let back = minutes(64) + OFF;
        assert!(
            ended > back && ended <= back + HEARD_WITHIN + TICK,
            "{ended:?}"
        );
    }
}
