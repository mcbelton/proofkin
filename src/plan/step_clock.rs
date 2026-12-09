//! A step's timeout clock (#1629): a step's `timeout=` counts only the time its task runs. The
//! time it waits at its member before its task starts doesn't count, as the time the plan or
//! the step is paused doesn't: queued there for a free slot, its machine or a free folder, or
//! waiting for its peer to come back. The clock starts when its member says it started the
//! task, and stops again while the member says the step waits once more. Each member a step
//! is sent to has a clock of its own: a step moved, or sent again after a refusal, counts only
//! the time it ran there. Work the boss does itself (a sign-off, an availability step, a pull
//! request it follows) counts from its start, as before.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::protocol::{Phase, Progress, TimeoutUse};

use super::parsing::{parse_timeout, timeout_text};

/// How a step's cancellation by its timeout starts (see [`TimedOut`]), as every release has
/// said it.
const TIMED_OUT: &str = "cancelled: it took longer than its timeout=";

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
    /// The awake time that counted toward its timeout, and the time it waited at its member.
    ran: Duration,
    waited: Duration,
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

    /// Whether the step's time counts now: its task runs.
    pub(super) fn runs(&self) -> bool {
        self.state.lock().unwrap().runs
    }

    /// Whether what its card says of its timeout goes on changing: it has one, and it runs.
    pub(super) fn ticking(&self) -> bool {
        self.limit.is_some() && self.runs()
    }

    /// Takes in what its member says of the step: queued there (for a free slot, its machine
    /// or a free folder) or paused, it waits; reconnecting, it goes on as it did, as the
    /// member may well still run it; anything else, its task runs.
    pub(super) fn saw(&self, progress: &Progress) {
        let mut clock = self.state.lock().unwrap();
        match progress.phase {
            Phase::Queued | Phase::PeerPaused => clock.runs = false,
            Phase::Reconnecting => {}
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
    /// that the step waited at its member, if it did (time paused while it runs is neither).
    pub(super) fn tally(&self, awake: Duration, counted: bool) {
        let mut clock = self.state.lock().unwrap();
        if counted {
            clock.ran += awake;
        } else if !clock.runs {
            clock.waited += awake;
        }
    }

    /// What its card says of its timeout once its task ran: how much of it it used, "ran 16
    /// min of its 1 h". None for a step without a timeout.
    pub(super) fn used(&self) -> Option<Box<TimeoutUse>> {
        let limit = self.limit?;
        let clock = self.state.lock().unwrap();
        if !clock.started {
            return None;
        }
        let ran = clock.ran.as_secs();
        Some(Box::new(TimeoutUse {
            ran_secs: ran,
            timeout_secs: limit,
            text: format!("ran {} of its {}", span(ran), span(limit)),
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

impl TimedOut {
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
}
