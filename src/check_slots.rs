//! The user's machine-wide queue for running a share's check commands.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::future::Future;
use std::io::ErrorKind;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use uuid::Uuid;

use crate::protocol::MachineInfo;

const POLL_INTERVAL: Duration = Duration::from_millis(100);
const HISTORY_LEN: usize = 5;
const DEFAULT_QUICK_SECS: u64 = 30;
const QUICK_OVERRUN: Duration = Duration::from_secs(60);
pub(crate) const SLOTS_ENV: &str = "PROOFKIN_CHECK_SLOTS";
pub(crate) const QUICK_SECS_ENV: &str = "PROOFKIN_CHECK_SLOTS_QUICK_SECS";

pub(crate) struct CheckSlots {
    pub home: PathBuf,
    pub limit: NonZeroUsize,
    pub quick_secs: u64,
}

pub(crate) struct Slot {
    pub waited: Option<Duration>,
    _lock: Lock,
}

/// Agents using the same Proofkin home share both the check queue and this load report.
pub(crate) struct Machine {
    dir: PathBuf,
    id: String,
}

pub(crate) struct RunningTask {
    _lock: Lock,
}

impl Machine {
    pub fn open(home: &Path) -> Result<Self> {
        let home = std::path::absolute(home).context("resolving Proofkin home for machine load")?;
        let dir = home.join("check-slots");
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let path = home.join("machine-id");
        let id = if let Some(id) = read_machine_id(&path)? {
            id
        } else {
            let _lock = crate::store::FileLock::acquire(&path)?;
            if let Some(id) = read_machine_id(&path)? {
                id
            } else {
                let id = Uuid::new_v4().to_string();
                crate::store::write_atomic(&path, id.as_bytes())?;
                id
            }
        };
        Ok(Self { dir, id })
    }

    /// Like the check slots, these files stay in place and only a held lock counts.
    /// A task finishing, being cancelled, or losing its process releases its lock.
    pub fn start_task(&self) -> Result<RunningTask> {
        for number in 1u64.. {
            if let Some(lock) = try_lock(&self.dir.join(format!("task-{number}.lock")))? {
                return Ok(RunningTask { _lock: lock });
            }
        }
        unreachable!("a machine cannot run u64::MAX tasks")
    }

    /// Holding the queue lock lets us inspect slot and ticket locks without racing admission.
    pub fn load(&self) -> Result<Option<MachineInfo>> {
        let Some(_queue) = try_lock_queue(&self.dir)? else {
            return Ok(None);
        };
        let mut load = MachineInfo {
            id: self.id.clone(),
            tasks_running: 0,
            checks_running: 0,
            checks_waiting: 0,
        };
        let entries =
            fs::read_dir(&self.dir).with_context(|| format!("listing {}", self.dir.display()))?;
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let count = if lock_number(name, "task-").is_some() {
                &mut load.tasks_running
            } else if lock_number(name, "slot-").is_some() {
                &mut load.checks_running
            } else if ticket_number(name).is_some() {
                &mut load.checks_waiting
            } else {
                continue;
            };
            let path = entry.path();
            let file = File::open(&path).with_context(|| format!("opening {}", path.display()))?;
            if try_lock_file(file, &path, File::try_lock_shared)?.is_none() {
                *count += 1;
            }
        }
        Ok(Some(load))
    }
}

fn read_machine_id(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => machine_id(text.trim())
            .map(Some)
            .with_context(|| format!("invalid machine id in {}", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

pub(crate) fn machine_id(text: &str) -> Option<String> {
    let id = Uuid::parse_str(text).ok()?;
    (id.get_version_num() == 4).then(|| id.to_string())
}

pub(crate) struct CheckHistory {
    dir: PathBuf,
    check_id: String,
    quick_limit: Duration,
}

#[derive(Deserialize, Serialize)]
struct RunDuration {
    millis: u64,
    finished: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    overrun: Option<String>,
}

type Durations = BTreeMap<String, Vec<RunDuration>>;

struct Ticket {
    number: u64,
    lock: Lock,
}

enum Admission {
    Granted(Lock),
    Waiting(usize),
    Retry,
}

/// A locked queue, slot or ticket file. Dropping it unlocks the file before closing it: a
/// child process that another thread is starting has a copy of every open file until it runs
/// its program, and on Unix that copy would keep the lock held after ours is closed.
struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl CheckSlots {
    pub fn for_user() -> Result<Self> {
        let home = std::path::absolute(crate::profile::data_root()?)
            .context("resolving Proofkin home for check slots")?;
        let limit = match std::env::var(SLOTS_ENV) {
            Ok(value) => value
                .parse()
                .with_context(|| format!("{SLOTS_ENV} must be a positive whole number"))?,
            Err(std::env::VarError::NotPresent) => {
                let cores = std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN);
                NonZeroUsize::new(cores.get() / 4).unwrap_or(NonZeroUsize::MIN)
            }
            Err(e) => return Err(e).with_context(|| format!("reading {SLOTS_ENV}")),
        };
        let quick_secs = match std::env::var(QUICK_SECS_ENV) {
            Ok(value) => value
                .parse()
                .with_context(|| format!("{QUICK_SECS_ENV} must be a non-negative whole number"))?,
            Err(std::env::VarError::NotPresent) => DEFAULT_QUICK_SECS,
            Err(e) => return Err(e).with_context(|| format!("reading {QUICK_SECS_ENV}")),
        };
        Ok(Self {
            home,
            limit,
            quick_secs,
        })
    }

    pub fn history(&self, name: &str, command: &str) -> CheckHistory {
        CheckHistory {
            dir: self.home.join("check-slots"),
            check_id: format!("{name}:{}", crate::evidence::sha256_hex(command.as_bytes())),
            quick_limit: Duration::from_secs(self.quick_secs),
        }
    }

    /// Dropping this future leaves at most an unlocked ticket for the next waiter to reap.
    pub async fn acquire(&self, on_wait: impl FnOnce(usize)) -> Result<Slot> {
        let dir = self.home.join("check-slots");
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let requested = Instant::now();
        let mut ticket = None;
        let mut on_wait = Some(on_wait);
        loop {
            match self.admit(&dir, &mut ticket, on_wait.is_some())? {
                Admission::Granted(lock) => {
                    return Ok(Slot {
                        waited: on_wait.is_none().then(|| requested.elapsed()),
                        _lock: lock,
                    });
                }
                Admission::Waiting(running) => {
                    if let Some(report) = on_wait.take() {
                        report(running);
                    }
                }
                Admission::Retry => {}
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    fn admit(
        &self,
        dir: &Path,
        ticket: &mut Option<Ticket>,
        should_report: bool,
    ) -> Result<Admission> {
        // The queue and slot files stay in place: deleting a locked file could let two
        // processes lock different files by the same name. The queue lock is never held
        // across an await and orders new tickets with respect to admissions.
        let Some(_queue) = try_lock_queue(dir)? else {
            return Ok(Admission::Retry);
        };
        let mut tickets = Vec::new();
        for entry in fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
            let entry = entry?;
            if let Some(number) = entry.file_name().to_str().and_then(ticket_number) {
                tickets.push(number);
            }
        }
        tickets.sort_unstable();
        let mut first = true;
        for &number in &tickets {
            if ticket.as_ref().is_some_and(|own| number == own.number) {
                break;
            }
            let path = ticket_path(dir, number);
            let Some(stale) = try_lock(&path)? else {
                first = false;
                break;
            };
            remove_ticket(&path, stale)?;
        }
        let limit = self.limit.get();
        if first {
            for number in 1..=limit {
                if let Some(lock) = try_lock(&slot_path(dir, number))? {
                    if let Some(own) = ticket.take() {
                        remove_ticket(&ticket_path(dir, own.number), own.lock)?;
                    }
                    return Ok(Admission::Granted(lock));
                }
            }
        }
        if ticket.is_none() {
            let number = tickets
                .last()
                .copied()
                .unwrap_or(0)
                .checked_add(1)
                .context("no check slot ticket numbers left")?;
            let path = ticket_path(dir, number);
            let lock = try_lock(&path)?.context("a new check slot ticket is already locked")?;
            *ticket = Some(Ticket { number, lock });
        }
        if !should_report {
            return Ok(Admission::Retry);
        }
        let running = if first {
            limit
        } else {
            let mut running = 0;
            for number in 1..=limit {
                if try_lock(&slot_path(dir, number))?.is_none() {
                    running += 1;
                }
            }
            running
        };
        Ok(Admission::Waiting(running))
    }
}

impl CheckHistory {
    pub fn is_quick(&self) -> bool {
        if self.quick_limit.is_zero() {
            return false;
        }
        // Writers replace the file atomically, so a quick check need not take the queue lock.
        match read_durations(&self.dir.join("durations.json")) {
            Ok(durations) => durations.get(&self.check_id).is_some_and(|runs| {
                runs.len() == HISTORY_LEN
                    && runs.iter().all(|run| {
                        run.finished
                            && run.overrun.is_none()
                            && Duration::from_millis(run.millis) < self.quick_limit
                    })
            }),
            Err(error) => {
                eprintln!("could not read check durations: {error:#}");
                false
            }
        }
    }

    pub async fn watch_quick<T>(&self, work: impl Future<Output = T>) -> (T, Option<String>) {
        let deadline = Instant::now() + QUICK_OVERRUN;
        tokio::pin!(work);
        let overrun_id = || Uuid::new_v4().to_string();
        tokio::select! {
            biased;
            result = &mut work => (result, (Instant::now() >= deadline).then(overrun_id)),
            () = tokio::time::sleep_until(deadline) => {
                // Publish a lower bound while the command is still running, even if it is
                // later cancelled. Its final timing replaces this sample, not another run's.
                let overrun = Some(overrun_id());
                let (result, ()) = tokio::join!(
                    work,
                    self.record(QUICK_OVERRUN.as_millis() as u64, false, overrun.clone()),
                );
                (result, overrun)
            }
        }
    }

    pub async fn record(&self, millis: u64, finished: bool, overrun: Option<String>) {
        let sample = RunDuration {
            millis,
            finished,
            overrun,
        };
        if let Err(error) = self.save(sample).await {
            eprintln!("could not record check duration: {error:#}");
        }
    }

    async fn save(&self, sample: RunDuration) -> Result<()> {
        let _queue = loop {
            if let Some(lock) = try_lock_queue(&self.dir)? {
                break lock;
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        };
        let path = self.dir.join("durations.json");
        let mut durations = read_durations(&path)?;
        let runs = durations.entry(self.check_id.clone()).or_default();
        if sample.overrun.is_some() {
            runs.retain(|run| run.overrun != sample.overrun);
        }
        runs.push(sample);
        drop(runs.drain(..runs.len().saturating_sub(HISTORY_LEN)));
        crate::store::write_atomic(&path, &serde_json::to_vec(&durations)?)
    }
}

fn read_durations(path: &Path) -> Result<Durations> {
    match fs::read(path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(durations) => Ok(durations),
            Err(e) => {
                eprintln!(
                    "ignoring invalid check durations at {}: {e}",
                    path.display()
                );
                Ok(Durations::new())
            }
        },
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Durations::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// How a check's progress starts saying it waits for a check slot (see [`waiting_text`]).
pub(crate) const WAITING: &str = "waiting for a check slot";

pub(crate) fn waiting_text(running: usize) -> String {
    let checks = if running == 1 { "check" } else { "checks" };
    format!("{WAITING} on this machine ({running} {checks} running)")
}

fn slot_path(dir: &Path, number: usize) -> PathBuf {
    dir.join(format!("slot-{number}.lock"))
}

fn ticket_path(dir: &Path, number: u64) -> PathBuf {
    dir.join(format!("ticket-{number}.lock"))
}

fn ticket_number(name: &str) -> Option<u64> {
    lock_number(name, "ticket-")
}

fn lock_number(name: &str, prefix: &str) -> Option<u64> {
    let number = name.strip_prefix(prefix)?.strip_suffix(".lock")?;
    if number.starts_with('0') || !number.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    number.parse().ok()
}

fn try_lock_queue(dir: &Path) -> Result<Option<Lock>> {
    try_lock(&dir.join("queue.lock"))
}

fn try_lock(path: &Path) -> Result<Option<Lock>> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    try_lock_file(file, path, File::try_lock)
}

fn try_lock_file(
    file: File,
    path: &Path,
    lock: impl FnOnce(&File) -> std::result::Result<(), TryLockError>,
) -> Result<Option<Lock>> {
    match lock(&file) {
        Ok(()) => Ok(Some(Lock(file))),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => {
            Err(e).with_context(|| format!("locking {}", path.display()))
        }
    }
}

fn remove_ticket(path: &Path, lock: Lock) -> Result<()> {
    // The queue lock still excludes other pollers, so it is safe to close and unlink.
    drop(lock);
    fs::remove_file(path).with_context(|| format!("removing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::{CheckProgress, run_check_in};

    fn one_slot(home: &Path) -> CheckSlots {
        CheckSlots {
            home: home.to_path_buf(),
            limit: NonZeroUsize::MIN,
            quick_secs: DEFAULT_QUICK_SECS,
        }
    }

    #[test]
    fn machine_ids_are_random_and_scoped_to_the_proofkin_home() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("example-host.local");
        let first = Machine::open(&home).unwrap();
        let same_home = Machine::open(&home).unwrap();
        let other_home = Machine::open(&root.path().join("elsewhere")).unwrap();
        assert_eq!(first.id, same_home.id);
        assert_ne!(first.id, other_home.id);
        assert_eq!(Uuid::parse_str(&first.id).unwrap().get_version_num(), 4);
        assert!(!first.id.contains("example-host"));
        assert!(machine_id("example-host.local").is_none());
        assert!(machine_id("127.0.0.1").is_none());
        assert_eq!(
            fs::read_to_string(home.join("machine-id")).unwrap(),
            first.id
        );
    }

    #[tokio::test(start_paused = true)]
    async fn machine_load_counts_only_live_tasks_check_slots_and_waiters() {
        let home = tempfile::tempdir().unwrap();
        let a = Machine::open(home.path()).unwrap();
        let b = Machine::open(home.path()).unwrap();
        let (one, two) = (a.start_task().unwrap(), b.start_task().unwrap());
        let slots = one_slot(home.path());
        let check = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let mut waiting = Box::pin(slots.acquire(|count| assert_eq!(count, 1)));
        let mut cancelled = Box::pin(slots.acquire(|count| assert_eq!(count, 1)));
        assert!(futures_util::poll!(&mut waiting).is_pending());
        assert!(futures_util::poll!(&mut cancelled).is_pending());

        let counts = || {
            let load = a.load().unwrap().unwrap();
            assert_eq!(load.id, b.id);
            (load.tasks_running, load.checks_running, load.checks_waiting)
        };
        assert_eq!(counts(), (2, 1, 2));
        drop(cancelled);
        drop(one);
        assert_eq!(counts(), (1, 1, 1), "an unlocked ticket no longer counts");
        drop(waiting);
        drop(two);
        drop(check);
        assert_eq!(counts(), (0, 0, 0));
    }

    #[tokio::test]
    async fn one_slot_admits_waiting_checks_in_ticket_order() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("check-slots");
        let slots = one_slot(home.path());
        let first = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let (mut second, mut third) = (None, None);
        assert!(matches!(
            slots.admit(&dir, &mut second, true).unwrap(),
            Admission::Waiting(1)
        ));
        assert!(matches!(
            slots.admit(&dir, &mut third, true).unwrap(),
            Admission::Waiting(1)
        ));
        drop(first);

        // Even when the newest waiter polls first, it can't overtake the older one.
        assert!(matches!(
            slots.admit(&dir, &mut third, true).unwrap(),
            Admission::Waiting(0)
        ));
        let Admission::Granted(second) = slots.admit(&dir, &mut second, true).unwrap() else {
            panic!("the oldest waiter should take the free slot");
        };
        assert!(matches!(
            slots.admit(&dir, &mut third, true).unwrap(),
            Admission::Waiting(1)
        ));
        drop(second);
        assert!(matches!(
            slots.admit(&dir, &mut third, true).unwrap(),
            Admission::Granted(_)
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancelled_waiter_cannot_hold_up_the_queue() {
        let home = tempfile::tempdir().unwrap();
        let slots = one_slot(home.path());
        let holder = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let mut cancelled = Box::pin(slots.acquire(|count| assert_eq!(count, 1)));
        let mut next = Box::pin(slots.acquire(|count| assert_eq!(count, 1)));
        assert!(futures_util::poll!(&mut cancelled).is_pending());
        assert!(futures_util::poll!(&mut next).is_pending());
        drop(cancelled);
        drop(holder);
        let slot = tokio::time::timeout(Duration::from_secs(2), next)
            .await
            .unwrap()
            .unwrap();
        assert!(slot.waited.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn waiting_longer_than_a_checks_timeout_leaves_its_full_run_time() {
        let home = tempfile::tempdir().unwrap();
        let slots = one_slot(home.path());
        let holder = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let timeout = Duration::from_secs(5);
        let mut check = Box::pin(run_check_in(
            Ok(&slots),
            "test",
            "echo ready",
            home.path(),
            timeout,
            |state| {
                if let CheckProgress::Waiting(n) = state {
                    assert_eq!(n, 1);
                }
            },
        ));
        assert!(futures_util::poll!(&mut check).is_pending());
        tokio::time::advance(timeout * 2).await;
        assert!(futures_util::poll!(&mut check).is_pending());
        drop(holder);

        // The real shell, unlike the slot wait above, needs real time to start.
        tokio::time::resume();
        let (result, waited) = tokio::time::timeout(timeout * 2, check).await.unwrap();
        assert!(waited.unwrap() >= timeout * 2);
        assert!(
            result.passed && result.output.trim() == "ready",
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn a_check_releases_its_slot_on_timeout_and_cancellation() {
        let home = tempfile::tempdir().unwrap();
        let slots = one_slot(home.path());
        let path = slot_path(&home.path().join("check-slots"), 1);
        let command = if cfg!(windows) {
            "ping -n 60 127.0.0.1 >nul"
        } else {
            "sleep 60"
        };
        let check =
            |timeout| run_check_in(Ok(&slots), "slow", command, home.path(), timeout, |_| {});
        let (timed_out, _) =
            tokio::time::timeout(Duration::from_secs(15), check(Duration::from_millis(100)))
                .await
                .unwrap();
        assert_eq!(timed_out.exit_code, None);
        assert!(timed_out.output.contains("timed out"), "{timed_out:?}");
        assert!(try_lock(&path).unwrap().is_some(), "released on timeout");

        let mut cancelled = Box::pin(check(Duration::from_secs(30)));
        assert!(futures_util::poll!(&mut cancelled).is_pending());
        assert!(
            try_lock(&path).unwrap().is_none(),
            "the running check holds its slot"
        );
        drop(cancelled);
        assert!(
            try_lock(&path).unwrap().is_some(),
            "released on cancellation"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_released_lock_is_free_while_a_starting_child_has_a_copy_of_it() {
        use std::os::unix::process::CommandExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("slot-1.lock");
        let lock = try_lock(&path).unwrap().unwrap();
        let starting = std::thread::spawn(|| {
            let mut child = std::process::Command::new("true");
            // SAFETY: before running its program, the forked child only sleeps, which is
            // async-signal-safe and doesn't allocate.
            unsafe {
                child.pre_exec(|| {
                    std::thread::sleep(Duration::from_millis(500));
                    Ok(())
                });
            }
            child.status()
        });
        // The child has forked by now, with a copy of the locked file, and is still sleeping.
        std::thread::sleep(Duration::from_millis(200));
        drop(lock);
        assert!(try_lock(&path).unwrap().is_some());
        assert!(starting.join().unwrap().unwrap().success());
    }

    async fn record_runs(history: &CheckHistory, millis: [u64; HISTORY_LEN]) {
        for millis in millis {
            history.record(millis, true, None).await;
        }
    }

    async fn assert_waits(queue: &CheckSlots, name: &str, command: &str) {
        let (report, waiting) = tokio::sync::oneshot::channel();
        let mut report = Some(report);
        let check = run_check_in(
            Ok(queue),
            name,
            command,
            &queue.home,
            Duration::from_secs(5),
            |state| {
                assert!(matches!(state, CheckProgress::Waiting(1)));
                report.take().unwrap().send(()).unwrap();
            },
        );
        tokio::select! {
            _ = check => panic!("the check should wait for the occupied slot"),
            reported = tokio::time::timeout(Duration::from_secs(5), waiting) => {
                reported.expect("the check reports its wait").unwrap();
            }
        }
    }

    #[tokio::test]
    async fn a_check_with_a_slow_run_in_its_last_five_waits() {
        let home = tempfile::tempdir().unwrap();
        let slots = one_slot(home.path());
        let _holder = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let history = slots.history("test", "echo ready");
        record_runs(&history, [30_000, 1_000, 1_000, 1_000, 1_000]).await;
        assert_waits(&slots, "test", "echo ready").await;

        history.record(29_999, true, None).await;
        assert!(history.is_quick(), "the slow run has aged out");
    }

    #[tokio::test]
    async fn a_check_without_five_runs_of_history_waits() {
        let home = tempfile::tempdir().unwrap();
        let slots = one_slot(home.path());
        let _holder = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        assert_waits(&slots, "test", "echo ready").await;

        let history = slots.history("test", "echo ready");
        for _ in 0..4 {
            history.record(1_000, true, None).await;
        }
        assert_waits(&slots, "test", "echo ready").await;
    }

    #[tokio::test]
    async fn changing_a_checks_command_starts_a_new_history() {
        let home = tempfile::tempdir().unwrap();
        let slots = one_slot(home.path());
        let _holder = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let history = slots.history("test", "echo ready");
        record_runs(&history, [1_000; 5]).await;
        assert!(history.is_quick());

        assert_waits(&slots, "test", "echo changed").await;
        assert_waits(&slots, "different name", "echo ready").await;
    }

    #[tokio::test]
    async fn a_zero_quick_cutoff_makes_a_quick_check_wait() {
        let home = tempfile::tempdir().unwrap();
        let mut slots = one_slot(home.path());
        let _holder = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let history = slots.history("test", "echo ready");
        record_runs(&history, [1_000; 5]).await;
        assert!(history.is_quick());

        slots.quick_secs = 0;
        assert_waits(&slots, "test", "echo ready").await;
    }

    #[tokio::test(start_paused = true)]
    async fn an_overrunning_quick_check_makes_the_next_run_wait() {
        let home = tempfile::tempdir().unwrap();
        let slots = CheckSlots {
            quick_secs: 120,
            ..one_slot(home.path())
        };
        let _holder = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let history = slots.history("test", "simulated check");
        record_runs(&history, [90_000; 5]).await;
        assert!(history.is_quick());

        let first = history.watch_quick(tokio::time::sleep(Duration::from_secs(70)));
        tokio::pin!(first);
        tokio::select! {
            _ = &mut first => panic!("the check is still running"),
            () = tokio::time::sleep(Duration::from_secs(59)) => {}
        }
        assert!(history.is_quick());
        tokio::select! {
            _ = &mut first => panic!("the check is still running after the overrun"),
            () = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
        assert_waits(&slots, "test", "simulated check").await;

        let ((), overrun) = first.await;
        assert!(overrun.is_some());
        history.record(70_000, true, overrun).await;
        let durations = read_durations(&history.dir.join("durations.json")).unwrap();
        let runs = &durations[&history.check_id];
        assert_eq!(
            runs.iter().map(|run| run.millis).collect::<Vec<_>>(),
            [90_000, 90_000, 90_000, 90_000, 70_000],
        );
        assert!(
            !history.is_quick(),
            "the overrun stays slow even after it finishes"
        );
    }
}
