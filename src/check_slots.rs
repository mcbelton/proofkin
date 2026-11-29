//! The user's machine-wide queue for running a share's check commands.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::time::Instant;

const POLL_INTERVAL: Duration = Duration::from_millis(100);
pub(crate) const SLOTS_ENV: &str = "PROOFKIN_CHECK_SLOTS";

pub(crate) struct CheckSlots {
    pub home: PathBuf,
    pub limit: NonZeroUsize,
}

pub(crate) struct Slot {
    pub waited: Option<Duration>,
    _lock: File,
}

struct Ticket {
    number: u64,
    lock: File,
}

enum Admission {
    Granted(File),
    Waiting(usize),
    Retry,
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
        Ok(Self { home, limit })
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
        let Some(_queue) = try_lock(&dir.join("queue.lock"))? else {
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

pub(crate) fn waiting_text(running: usize) -> String {
    let checks = if running == 1 { "check" } else { "checks" };
    format!("waiting for a check slot on this machine ({running} {checks} running)")
}

fn slot_path(dir: &Path, number: usize) -> PathBuf {
    dir.join(format!("slot-{number}.lock"))
}

fn ticket_path(dir: &Path, number: u64) -> PathBuf {
    dir.join(format!("ticket-{number}.lock"))
}

fn ticket_number(name: &str) -> Option<u64> {
    let number = name.strip_prefix("ticket-")?.strip_suffix(".lock")?;
    if number.starts_with('0') || !number.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    number.parse().ok()
}

fn try_lock(path: &Path) -> Result<Option<File>> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => {
            Err(e).with_context(|| format!("locking {}", path.display()))
        }
    }
}

fn remove_ticket(path: &Path, lock: File) -> Result<()> {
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
        }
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
        assert!(becomes_free(&path).await);

        let mut cancelled = Box::pin(check(Duration::from_secs(30)));
        assert!(futures_util::poll!(&mut cancelled).is_pending());
        assert!(try_lock(&path).unwrap().is_none());
        drop(cancelled);
        assert!(becomes_free(&path).await);
    }

    /// Whether `path` can be locked within 2 s: a child process another test's thread is
    /// starting holds a copy of every open file, this lock too, until it runs its program.
    async fn becomes_free(path: &Path) -> bool {
        for _ in 0..200 {
            if try_lock(path).unwrap().is_some() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }
}
