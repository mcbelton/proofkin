//! How many Inbox requests wait for the owner, as the page state counts them on each refresh
//! (`counts.needs_you`). The Inbox's files are large on a busy boss and seldom change, while a
//! refresh follows every live event and `GET /api/state` waits for it. So [`Waiting`] keeps
//! what the count needs of each file, and reads a file again only once it changed, by any
//! process.

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use crate::inbox::actions::Runs;
use crate::inbox::requests::Snooze;
use crate::inbox::{Requests, State};
use crate::profile::Profile;
use crate::runs::index::COARSE;

/// A request that isn't put away. Its snooze is kept, not whether it holds: that depends on
/// when it is counted.
struct Open {
    id: String,
    waiting: bool,
    snoozed: Option<Snooze>,
}

fn open(requests: &Requests) -> Vec<Open> {
    requests
        .requests
        .iter()
        .filter(|request| !request.put_away())
        .map(|request| Open {
            id: request.id.clone(),
            waiting: request.state == State::Waiting,
            snoozed: request.snoozed.clone(),
        })
        .collect()
}

/// The requests with a run whose proposals wait for the owner.
fn pending(runs: &Runs) -> HashSet<String> {
    runs.runs
        .iter()
        .filter(|run| super::inbox::waits_for_owner(run))
        .map(|run| run.request.clone())
        .collect()
}

fn waiting(open: &[Open], pending: &HashSet<String>, now: u64) -> usize {
    open.iter()
        .filter(|request| !request.snoozed.as_ref().is_some_and(|s| s.holds(now)))
        .filter(|request| request.waiting || pending.contains(&request.id))
        .count()
}

/// The count for `requests`, read already, with `profile`'s runs as they are now.
pub(super) fn count(profile: &Profile, requests: &Requests, now: u64) -> anyhow::Result<usize> {
    Ok(waiting(
        &open(requests),
        &pending(&Runs::load(profile)?),
        now,
    ))
}

/// What a file held when it was last read, with its modified time and length then.
struct Kept<T>(Mutex<Option<(SystemTime, u64, Arc<T>)>>);

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self(Mutex::new(None))
    }
}

impl<T> Kept<T> {
    /// What `read` finds in the file at `path`, or found there while it hasn't changed since. A
    /// file read within [`COARSE`] of its last change isn't kept, as another change may leave
    /// the same modified time; nor is a missing file or a failed read.
    fn now(&self, path: &Path, read: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<Arc<T>> {
        let mut kept = self.0.lock().unwrap();
        // Before the read, so a change during it is found by the next one.
        let at = SystemTime::now();
        let stamp = std::fs::metadata(path)
            .and_then(|meta| Ok((meta.modified()?, meta.len())))
            .ok();
        if let (Some((modified, len, value)), Some(now)) = (&*kept, stamp)
            && (*modified, *len) == now
        {
            return Ok(value.clone());
        }
        *kept = None;
        let value = Arc::new(read()?);
        if let Some((modified, len)) = stamp
            && at.duration_since(modified).is_ok_and(|age| age >= COARSE)
        {
            *kept = Some((modified, len, value.clone()));
        }
        Ok(value)
    }
}

/// The count, with what it needs of the Inbox's files as they were last read.
#[derive(Default)]
pub(super) struct Waiting {
    requests: Kept<Vec<Open>>,
    pending: Kept<HashSet<String>>,
    /// How many times it read the requests.
    pub reads: AtomicU64,
}

impl Waiting {
    /// One entry per visible request needing an answer, sign-off or practice grade,
    /// even when several proposals wait on the same request (ui/app/27-needs-you.js).
    pub fn count(&self, profile: &Profile, now: u64) -> anyhow::Result<usize> {
        if profile.config.owner.is_some() {
            return Ok(0);
        }
        let requests = self.requests.now(&Requests::path(profile), || {
            self.reads.fetch_add(1, Ordering::Relaxed);
            Ok(open(&Requests::load(profile)?))
        })?;
        let pending = self
            .pending
            .now(&Runs::path(profile), || Ok(pending(&Runs::load(profile)?)))?;
        Ok(waiting(&requests, &pending, now))
    }
}
