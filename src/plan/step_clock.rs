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
//! person, and counts as waited, so a hold longer than its timeout doesn't cancel it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::protocol::{Phase, Progress, TimeoutUse, Waiting};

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

/// A step's timeout clock, which its work and its run share (see the module's doc).
#[derive(Debug, Clone)]
pub(super) struct StepClock {
    /// Its timeout, in seconds; none: the step has none.
    limit: Option<u64>,
    state: Arc<Mutex<Clock>>,
}

#[derive(Debug, Default)]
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
}

impl Clock {
    /// Whether its pull request is ready and its merge held: its time doesn't count (#2607).
    fn held(&self) -> bool {
        self.ready && (self.hold || self.frozen)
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
        }
    }

    pub(super) fn limit(&self) -> Option<u64> {
        self.limit
    }

    pub(super) fn counted_ms(&self) -> Option<u64> {
        self.limit?;
        Some(self.state.lock().unwrap().ran.as_millis() as u64)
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
    /// to merge, nor does it while its merge is held (#2607); anything else, its task runs.
    pub(super) fn saw(&self, progress: &Progress) {
        let mut clock = self.state.lock().unwrap();
        if progress.phase == Phase::Reconnecting {
            return;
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
        let mut clock = self.state.lock().unwrap();
        if counted {
            clock.ran += awake;
        } else if clock.held() {
            clock.held += awake;
            clock.waited += awake;
        } else if clock.merging {
            clock.merged += awake;
        } else if clock.checking {
            clock.checked += awake;
        } else if !clock.runs {
            clock.waited += awake;
        }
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
    use super::super::controls::{RunPauses, StepMoved, unless_stopped};
    use super::super::routing::{Work, within_pauses};
    use super::*;
    use crate::agent::Delivered;
    use anyhow::Result;
    use tokio::time::Instant;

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
        stop.send("by you from w1: w1 is busy".into()).unwrap();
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
}
