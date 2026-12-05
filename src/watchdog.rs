//! The runtime-stall watchdog (#855). A task on the agent's tokio runtime beats every
//! second, and a thread of its own checks the beats: when they haven't moved for 30 s of
//! awake time, it says on stderr that the runtime stalled, once, and when they move again,
//! that it recovered. The thread needs neither the runtime nor a lock its tasks take: the
//! beats are an atomic counter, and it writes to stderr through a handle of its own. It
//! counts awake time as [`crate::awake`]'s waits do, so standby, or a clock that jumps by
//! hours, isn't a stall.
//!
//! The beats stop when the runtime runs none of its tasks: every worker thread blocked (a
//! blocking call, a deadlock or work that never yields) or its timer not driven. They go on
//! while one worker is stuck and the others run (unless the beat was queued on that one),
//! so that isn't seen, nor is a task that never wakes, a full blocking pool or work on the
//! main thread.

use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// How often the runtime beats and the watchdog checks.
const EVERY: Duration = Duration::from_secs(1);

/// How long the beats may stop, in awake time, before the watchdog reports a stall.
const STALL: Duration = Duration::from_secs(30);

/// Starts this process's watchdog, once: the beat on the current tokio runtime, and the
/// thread that checks it.
pub fn start() -> std::io::Result<()> {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::Relaxed) {
        return Ok(());
    }
    let heartbeat = Arc::new(AtomicU64::new(0));
    let watched = Arc::downgrade(&heartbeat);
    if let Err(error) = thread::Builder::new()
        .name("proofkin-watchdog".into())
        .spawn(move || run(&watched))
    {
        STARTED.store(false, Ordering::Relaxed);
        return Err(error);
    }
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(EVERY).await;
            heartbeat.fetch_add(1, Ordering::Relaxed);
        }
    });
    Ok(())
}

/// Checks the beats every second, until the runtime drops its heartbeat as it shuts down:
/// the process is ending, not stalled.
fn run(heartbeat: &Weak<AtomicU64>) {
    let beats = || Some(heartbeat.upgrade()?.load(Ordering::Relaxed));
    let Some(first) = beats() else { return };
    let mut watch = Watch::new(first, SystemTime::now());
    loop {
        let start = Instant::now();
        thread::sleep(EVERY);
        let took = start.elapsed();
        let Some(seen) = beats() else { return };
        if let Some(report) = watch.check(seen, EVERY, took, SystemTime::now()) {
            say(&report.to_string());
        }
    }
}

/// Writes `line` to stderr through a handle of its own: `eprintln!` would take stderr's
/// lock, which the runtime's tasks take too.
pub(crate) fn say(line: &str) {
    let stderr = std::io::stderr();
    #[cfg(unix)]
    let ours = std::os::fd::AsFd::as_fd(&stderr).try_clone_to_owned();
    #[cfg(windows)]
    let ours = std::os::windows::io::AsHandle::as_handle(&stderr).try_clone_to_owned();
    // The whole line in one write. If stderr is gone, there is nowhere to say so.
    if let Ok(mut ours) = ours.map(std::fs::File::from) {
        let _ = ours.write_all(format!("{line}\n").as_bytes());
    }
}

/// What the watchdog says.
#[derive(Debug, PartialEq, Eq)]
enum Report {
    /// The beats haven't moved for `still` of awake time, since `since`.
    Stalled { still: Duration, since: SystemTime },
    /// They moved again after `lasted` of awake time.
    Recovered { lasted: Duration },
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stalled { still, since } => write!(
                f,
                "the agent's runtime stalled: its heartbeat hasn't moved for {} of awake \
                 time, since {}",
                span(*still),
                chrono::DateTime::<chrono::Local>::from(*since).format("%Y-%m-%d %H:%M:%S")
            ),
            Self::Recovered { lasted } => write!(
                f,
                "the agent's runtime recovered: the stall lasted {} of awake time",
                span(*lasted)
            ),
        }
    }
}

/// `time` in whole seconds, minutes and hours: "45 s", "2 min 5 s", "3 h 20 min".
fn span(time: Duration) -> String {
    let seconds = time.as_secs();
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, s) => format!("{s} s"),
        (0, m, s) => format!("{m} min {s} s"),
        (h, m, _) => format!("{h} h {m} min"),
    }
}

/// The stall decision, fed with what the watchdog sees at each check.
struct Watch {
    /// The beats it saw last.
    beats: u64,
    /// When it saw them move last.
    moved: SystemTime,
    /// The awake time since then.
    still: Duration,
    /// Whether it reported this stall.
    stalled: bool,
}

impl Watch {
    fn new(beats: u64, now: SystemTime) -> Self {
        Self {
            beats,
            moved: now,
            still: Duration::ZERO,
            stalled: false,
        }
    }

    /// What to report after a check that saw `beats` at `now`, its wait for `asked` having
    /// taken `took`. That counts as [`crate::awake`] counts a tick: a check that ends long
    /// after it was due (the machine was in standby, or its clock jumped) counts nothing.
    fn check(
        &mut self,
        beats: u64,
        asked: Duration,
        took: Duration,
        now: SystemTime,
    ) -> Option<Report> {
        let awake = crate::awake::counted(asked, took);
        if beats != self.beats {
            let ended = std::mem::replace(self, Self::new(beats, now));
            let lasted = ended.still + awake;
            return ended.stalled.then_some(Report::Recovered { lasted });
        }
        self.still += awake;
        if self.stalled || self.still < STALL {
            return None;
        }
        self.stalled = true;
        Some(Report::Stalled {
            still: self.still,
            since: self.moved,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOURS_7: Duration = Duration::from_secs(7 * 60 * 60);

    /// Checks fed to a [`Watch`], on a wall clock that goes on with them.
    struct Checks {
        watch: Watch,
        now: SystemTime,
    }

    impl Checks {
        fn new() -> Self {
            let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_796_400_000);
            Self {
                watch: Watch::new(0, now),
                now,
            }
        }

        /// A check of a second that saw `beats` and took `took`.
        fn check(&mut self, beats: u64, took: Duration) -> Option<Report> {
            self.now += took;
            self.watch.check(beats, EVERY, took, self.now)
        }

        /// `n` checks of a second that saw `beats`, until one reports.
        fn seconds(&mut self, beats: u64, n: u32) -> Option<Report> {
            (0..n).find_map(|_| self.check(beats, EVERY))
        }
    }

    /// The stall reported 30 s of awake time after the beats last moved, at `since`.
    fn stall(since: SystemTime) -> Report {
        Report::Stalled {
            still: STALL,
            since,
        }
    }

    #[test]
    fn a_stall_is_reported_after_30_s_of_awake_time_and_not_before() {
        let mut checks = Checks::new();
        assert_eq!(checks.check(1, EVERY), None);
        let since = checks.now;
        assert_eq!(checks.seconds(1, 29), None);
        let stalled = checks.check(1, EVERY).expect("a stall after 30 s");
        assert_eq!(stalled, stall(since));
        let local = chrono::DateTime::<chrono::Local>::from(since);
        assert_eq!(
            stalled.to_string(),
            format!(
                "the agent's runtime stalled: its heartbeat hasn't moved for 30 s of awake \
                 time, since {}",
                local.format("%Y-%m-%d %H:%M:%S")
            )
        );
        // Said once, not on every check.
        assert_eq!(checks.seconds(1, 3600), None);
    }

    #[test]
    fn time_in_standby_doesnt_count_toward_a_stall() {
        let mut checks = Checks::new();
        let since = checks.now;
        assert_eq!(checks.seconds(0, 20), None);
        // Seven hours in standby during one check, or a clock that jumps by as much: it
        // counts nothing, though the beats didn't move during it.
        assert_eq!(checks.check(0, HOURS_7), None);
        // A check that ends a little late (a busy machine) counts as it ran.
        assert_eq!(checks.check(0, Duration::from_secs(5)), None);
        assert_eq!(checks.seconds(0, 4), None);
        assert_eq!(checks.check(0, EVERY), Some(stall(since)));
    }

    #[test]
    fn the_recovery_is_reported_once_with_how_long_the_stall_lasted() {
        let mut checks = Checks::new();
        // Beats that stop for less than a stall go on without a word.
        assert_eq!(checks.seconds(0, 29), None);
        assert_eq!(checks.check(1, EVERY), None);

        let since = checks.now;
        assert_eq!(checks.seconds(1, 29), None);
        assert_eq!(checks.check(1, EVERY), Some(stall(since)));
        assert_eq!(checks.seconds(1, 65), None);
        let recovered = checks.check(2, EVERY).expect("the recovery");
        // 30 s to the report, 65 after it and the second of the check that saw the beat.
        let lasted = Duration::from_secs(96);
        assert_eq!(recovered, Report::Recovered { lasted });
        assert_eq!(
            recovered.to_string(),
            "the agent's runtime recovered: the stall lasted 1 min 36 s of awake time"
        );
        // Once: the beats go on without another word.
        for beats in 3..600 {
            assert_eq!(checks.check(beats, EVERY), None);
        }
        // The next stall is its own: reported again, since its own last beat.
        let since = checks.now;
        assert_eq!(checks.seconds(599, 29), None);
        assert_eq!(checks.check(599, EVERY), Some(stall(since)));
    }

    #[test]
    fn nothing_is_reported_while_the_heartbeat_moves() {
        let mut checks = Checks::new();
        // An hour of beats: most checks see them move, some don't (the beat and the checks
        // drift apart), and some checks end late or span standby.
        let mut beats = 0;
        for check in 1..=3600_u32 {
            if check % 4 != 0 {
                beats += 1;
            }
            let took = match check % 600 {
                0 => HOURS_7,
                300 => Duration::from_secs(10),
                _ => EVERY,
            };
            assert_eq!(checks.check(beats, took), None, "check {check}");
        }
        // Beats a busy runtime runs late, under 30 s apart, aren't a stall either.
        for _ in 0..100 {
            beats += 1;
            assert_eq!(checks.seconds(beats, 29), None);
        }
    }
}
