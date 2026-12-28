//! Waits that count only the time the machine is awake (#243). On Windows, `Instant`, and
//! so tokio's timers, go on while the machine is in standby: a wait that should have ended
//! while it slept ends the moment it wakes, before its peers have reconnected or its model
//! has gone on. These waits go in short ticks, and a tick that ends much later than asked
//! for (the machine was suspended) doesn't count. A wait may also leave out the time a
//! condition holds (#385): a tick that ends while it holds doesn't count either.
//!
//! [`Clocks`] says how long the machine slept (#4360).

use std::future::Future;
use std::time::{Duration, SystemTime};

use tokio::time::Instant;

/// The longest tick: a suspension costs a wait at most this much of its awake time.
pub(crate) const TICK: Duration = Duration::from_secs(10);

/// How much later than asked for a tick may end and still count (a busy machine's timers
/// run a little late). A tick that ends later than that was suspended.
const LATE: Duration = Duration::from_secs(15);

/// The awake time a tick that was to last `asked`, and lasted `took`, counts. The runtime
/// watchdog ([`crate::watchdog`]) counts its checks so too.
pub(crate) fn counted(asked: Duration, took: Duration) -> Duration {
    if took > asked + LATE {
        Duration::ZERO
    } else {
        took
    }
}

/// The wall clock. A test moves it on with [`fake::sleep`].
fn wall() -> SystemTime {
    let now = SystemTime::now();
    #[cfg(test)]
    let now = now + fake::slept();
    now
}

/// Tells how long the machine slept, from looks at its clocks at least every [`TICK`].
/// `Instant` may go on through a sleep (standby on Windows) or stop (a suspended Linux), so
/// either may show it: the wall clock went on without the monotonic one, or both went on far
/// longer than a tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Clocks {
    wall: SystemTime,
    monotonic: Instant,
}

impl Default for Clocks {
    fn default() -> Self {
        Self::start()
    }
}

impl Clocks {
    pub(crate) fn start() -> Self {
        Self {
            wall: wall(),
            monotonic: Instant::now(),
        }
    }

    /// How long the machine slept since the last look; none if it was awake. A wall clock set
    /// back, or on by no more than [`LATE`], is no sleep.
    pub(crate) fn look(&mut self) -> Option<Duration> {
        let now = Self::start();
        let went = now.wall.duration_since(self.wall).unwrap_or_default();
        let ran = now.monotonic.saturating_duration_since(self.monotonic);
        *self = now;
        slept(went, ran)
    }
}

/// How long the machine slept while its wall clock went on by `wall` and its monotonic one by
/// `monotonic`, for looks a [`TICK`] apart; none if it was awake.
fn slept(wall: Duration, monotonic: Duration) -> Option<Duration> {
    let awake = if monotonic > TICK + LATE {
        TICK
    } else {
        monotonic
    };
    let asleep = wall.max(monotonic).saturating_sub(awake);
    (asleep > LATE).then_some(asleep)
}

/// The wall clock of a test's thread.
#[cfg(test)]
pub(crate) mod fake {
    use std::cell::Cell;
    use std::time::Duration;

    thread_local! {
        static SLEPT: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    }

    pub(super) fn slept() -> Duration {
        SLEPT.get()
    }

    /// Moves the wall clock on by `time` and leaves the monotonic one, as a sleep does where
    /// `Instant` stops with the machine.
    pub(crate) fn sleep(time: Duration) {
        SLEPT.set(SLEPT.get() + time);
    }
}

/// Waits until `wait` of awake time has passed.
pub async fn sleep(wait: Duration) {
    sleep_except(wait, || false).await;
}

/// Waits until `wait` of awake time has passed, not counting the time `paused()` holds: a
/// tick that ends while it holds counts nothing, as a suspended tick does.
pub async fn sleep_except(wait: Duration, paused: impl Fn() -> bool) {
    sleep_tallied(wait, paused, |_, _| {}).await;
}

/// [`sleep_except`], telling `tally` the awake time of each tick and whether it counted
/// (false: it ended while `paused()` held).
pub async fn sleep_tallied(
    wait: Duration,
    paused: impl Fn() -> bool,
    mut tally: impl FnMut(Duration, bool),
) {
    let mut left = wait;
    while !left.is_zero() {
        // A whole tick while paused (no longer than the wait), so a wait with little left
        // doesn't wake every moment.
        let asked = if paused() {
            TICK.min(wait)
        } else {
            left.min(TICK)
        };
        let start = Instant::now();
        tokio::time::sleep(asked).await;
        let awake = counted(asked, start.elapsed());
        let counts = !paused();
        if counts {
            left = left.saturating_sub(awake);
        }
        tally(awake, counts);
    }
}

/// What `work` gives, or None (and `work` is dropped) if `limit` of awake time passes first.
pub async fn timeout<T>(limit: Duration, work: impl Future<Output = T>) -> Option<T> {
    timeout_except(limit, || false, work).await
}

/// What `work` gives, or None (and `work` is dropped) if `limit` of awake time passes first,
/// not counting the time `paused()` holds (see [`sleep_except`]). It is [`timeout_tallied`]'s
/// future itself, not an `async fn` that awaits it: a layer of its own would copy `work` into
/// one more frame when polled, and a debug build's frames for a large `work` (an owner's
/// sign-off of a Microsoft 365 change) overflow a 2 MiB runtime thread's stack.
pub fn timeout_except<T>(
    limit: Duration,
    paused: impl Fn() -> bool,
    work: impl Future<Output = T>,
) -> impl Future<Output = Option<T>> {
    timeout_tallied(limit, paused, |_, _| {}, work)
}

/// [`timeout_except`], telling `tally` each tick of its wait (see [`sleep_tallied`]).
pub async fn timeout_tallied<T>(
    limit: Duration,
    paused: impl Fn() -> bool,
    tally: impl FnMut(Duration, bool),
    work: impl Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        out = work => Some(out),
        () = sleep_tallied(limit, paused, tally) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOURS_7: Duration = Duration::from_secs(7 * 60 * 60);

    /// #4360: a sleep shows on the wall clock alone or on both clocks. A small correction of
    /// the wall clock, or a busy machine's late tick, isn't one.
    #[test]
    fn a_sleep_is_told_from_either_clock_and_a_small_correction_isnt_one() {
        let secs = Duration::from_secs;
        assert_eq!(slept(HOURS_7 + TICK, TICK), Some(HOURS_7));
        assert_eq!(slept(HOURS_7 + TICK, HOURS_7 + TICK), Some(HOURS_7));
        for (wall, monotonic) in [(10, 10), (20, 10), (25, 10), (0, 10), (24, 24)] {
            assert_eq!(
                slept(secs(wall), secs(monotonic)),
                None,
                "{wall} {monotonic}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn time_the_machine_was_suspended_doesnt_count() {
        let start = Instant::now();
        let wait = tokio::spawn(sleep(Duration::from_secs(60)));
        tokio::task::yield_now().await;
        // Seven hours in standby during its first tick: that tick counts nothing.
        tokio::time::advance(HOURS_7).await;
        assert!(!wait.is_finished());
        wait.await.unwrap();
        assert_eq!(start.elapsed(), HOURS_7 + Duration::from_secs(60));

        // A tick that runs a little late counts as it ran.
        assert_eq!(
            counted(TICK, TICK + Duration::from_secs(3)),
            TICK + Duration::from_secs(3)
        );
        assert_eq!(
            counted(TICK, TICK + LATE + Duration::from_secs(1)),
            Duration::ZERO
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_timeout_counts_only_awake_time_and_lets_work_that_ends_in_time_finish() {
        let start = Instant::now();
        let never = std::future::pending::<()>();
        let limit = tokio::spawn(timeout(Duration::from_secs(30), never));
        tokio::task::yield_now().await;
        tokio::time::advance(HOURS_7).await;
        assert!(!limit.is_finished());
        assert_eq!(limit.await.unwrap(), None);
        assert_eq!(start.elapsed(), HOURS_7 + Duration::from_secs(30));

        let quick = async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            7
        };
        assert_eq!(timeout(Duration::from_secs(30), quick).await, Some(7));
    }

    #[tokio::test(start_paused = true)]
    async fn a_timeout_leaves_out_the_time_its_condition_holds_and_work_that_ends_first_wins() {
        let minutes = |n: u64| Duration::from_secs(n * 60);
        let limit = minutes(30);
        let never = std::future::pending::<()>;
        // Holds for 20 minutes, from 5 to 25 minutes after `start` (5 s off the ticks' ends).
        let held_20_minutes = |start: Instant| {
            let off = Duration::from_secs(5);
            let during = minutes(5) + off..minutes(25) + off;
            move || during.contains(&start.elapsed())
        };

        let start = Instant::now();
        assert_eq!(timeout(limit, never()).await, None);
        let without = start.elapsed();
        assert_eq!(without, limit);
        // A condition that never holds changes nothing.
        let start = Instant::now();
        assert_eq!(timeout_except(limit, || false, never()).await, None);
        assert_eq!(start.elapsed(), without);

        let start = Instant::now();
        assert_eq!(
            timeout_except(limit, held_20_minutes(start), never()).await,
            None
        );
        assert_eq!(start.elapsed(), without + minutes(20));

        // Work that ends first wins: 45 minutes of it, before the held limit ends at 50.
        let start = Instant::now();
        let work = async {
            tokio::time::sleep(minutes(45)).await;
            7
        };
        assert_eq!(
            timeout_except(limit, held_20_minutes(start), work).await,
            Some(7)
        );
        assert_eq!(start.elapsed(), minutes(45));
    }
}
