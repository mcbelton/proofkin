//! The state of a slow endpoint, kept (#3180): an endpoint whose answer needs slow work (a CLI,
//! a network check, a scan of files) answers at once from what that work last worked out, and
//! says how fresh it is. The work runs on a blocking thread, one run at a time per endpoint: when
//! the state has gone stale while pages ask for it, and on a change the server knows of.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

/// The field that says when the state was worked out, in ms since the Unix epoch: null while
/// there is no state yet.
pub(super) const STATE_AT_MS: &str = "state_at_ms";
/// The field that says whether a refresh of the state runs now.
pub(super) const STATE_REFRESHING: &str = "state_refreshing";

/// Overrides every kept state's age limit, in ms, so a test needn't wait for it.
const MAX_AGE_SETTING: &str = "TEST_STATE_MAX_AGE_MS";
/// Makes every refresh wait this many ms before its work, as slow work would, for tests.
const DELAY_SETTING: &str = "TEST_STATE_DELAY_MS";

/// The query of an endpoint that answers from a kept state: `?refresh=1` works it out again
/// now (see [`Cached::read`]).
#[derive(Debug, Default, Deserialize)]
pub(super) struct Refresh {
    refresh: Option<String>,
}

/// A slow endpoint's state: the last one worked out, and the work that refreshes it.
pub(super) struct Cached<T> {
    inner: Arc<Inner<T>>,
}

struct Inner<T> {
    max_age: Duration,
    delay: Option<Duration>,
    work: Box<dyn Fn() -> T + Send + Sync>,
    slot: Mutex<Slot<T>>,
    on_change: OnceLock<Box<dyn Fn() + Send + Sync>>,
    /// How many refreshes have ended, counted under the slot's lock, for
    /// [`Cached::refreshed`] to wait on.
    ended: tokio::sync::watch::Sender<u64>,
}

struct Slot<T> {
    value: Option<T>,
    at_ms: Option<u128>,
    at: Option<Instant>,
    refreshing: bool,
    /// A change came while a refresh ran: refresh again once it ends.
    again: bool,
}

/// What a request answers from: the last state, if there is one yet, and how fresh it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Snapshot<T> {
    pub value: Option<T>,
    /// When the state was worked out, in ms since the Unix epoch.
    pub at_ms: Option<u128>,
    /// Whether a refresh runs now.
    pub refreshing: bool,
}

impl<T> Snapshot<T> {
    /// Adds the freshness fields ([`STATE_AT_MS`], [`STATE_REFRESHING`]) to the JSON object
    /// `answer`.
    pub fn stamp(&self, answer: &mut Value) {
        answer[STATE_AT_MS] = json!(self.at_ms);
        answer[STATE_REFRESHING] = json!(self.refreshing);
    }
}

impl<T: Clone + PartialEq + Send + 'static> Cached<T> {
    /// A state that `work` works out, on a blocking thread, and that goes stale after `max_age`.
    /// It has no state until the first request asks for it.
    pub fn new(max_age: Duration, work: impl Fn() -> T + Send + Sync + 'static) -> Self {
        let max_age = crate::profile::env_setting(MAX_AGE_SETTING)
            .and_then(|ms| ms.parse().ok())
            .map_or(max_age, Duration::from_millis);
        let delay = crate::profile::env_setting(DELAY_SETTING)
            .and_then(|ms| ms.parse().ok())
            .map(Duration::from_millis);
        Self {
            inner: Arc::new(Inner {
                max_age,
                delay,
                work: Box::new(work),
                slot: Mutex::new(Slot {
                    value: None,
                    at_ms: None,
                    at: None,
                    refreshing: false,
                    again: false,
                }),
                on_change: OnceLock::new(),
                ended: tokio::sync::watch::Sender::new(0),
            }),
        }
    }

    /// Calls `notify` after each refresh or [`Cached::set`] that changed the state, such as to
    /// tell the open pages to ask again. The first call sets it; later ones are ignored.
    pub fn on_change(&self, notify: impl Fn() + Send + Sync + 'static) {
        let _ = self.inner.on_change.set(Box::new(notify));
    }

    /// The last state, at once: a refresh starts when there is none yet or it has gone stale,
    /// unless one runs already.
    pub fn get(&self) -> Snapshot<T> {
        let mut slot = self.inner.slot.lock().unwrap();
        let stale = slot.at.is_none_or(|at| at.elapsed() >= self.inner.max_age);
        if stale && !slot.refreshing {
            slot.refreshing = true;
            start(self.inner.clone());
        }
        snapshot(&slot)
    }

    /// Something the state depends on changed: refreshes it now, or once the refresh that runs
    /// ends, as that one may have missed the change. Answers at once, as [`Cached::get`] does.
    pub fn changed(&self) -> Snapshot<T> {
        let mut slot = self.inner.slot.lock().unwrap();
        if slot.refreshing {
            slot.again = true;
        } else {
            slot.refreshing = true;
            start(self.inner.clone());
        }
        snapshot(&slot)
    }

    /// Something the state depends on changed, as [`Cached::changed`] says, and an action
    /// waits for the state to show it: answers once a refresh that began after the change has
    /// ended. It runs no work of its own, so refreshes stay one at a time.
    pub async fn refreshed(&self) -> Snapshot<T> {
        let (target, mut ended) = {
            let mut slot = self.inner.slot.lock().unwrap();
            let ended = *self.inner.ended.borrow();
            // A refresh that runs may have begun before the change: the one after it counts.
            let target = if slot.refreshing {
                ended + 2
            } else {
                ended + 1
            };
            if slot.refreshing {
                slot.again = true;
            } else {
                slot.refreshing = true;
                start(self.inner.clone());
            }
            (target, self.inner.ended.subscribe())
        };
        let _ = ended.wait_for(|ended| *ended >= target).await;
        snapshot(&self.inner.slot.lock().unwrap())
    }

    /// The state as an endpoint's request asks for it: [`Cached::changed`] with `?refresh=1`,
    /// else [`Cached::get`].
    pub fn read(&self, query: &Refresh) -> Snapshot<T> {
        if query.refresh.is_some() {
            self.changed()
        } else {
            self.get()
        }
    }

    /// The state as it was worked out elsewhere just now, such as by an action that needed it:
    /// a refresh that runs keeps it, as that refresh began before.
    pub fn set(&self, value: T) {
        let mut slot = self.inner.slot.lock().unwrap();
        let changed = slot.value.as_ref() != Some(&value);
        slot.value = Some(value);
        slot.at = Some(Instant::now());
        slot.at_ms = Some(super::now_ms());
        drop(slot);
        if changed {
            self.inner.notify();
        }
    }
}

impl<T> Inner<T> {
    fn notify(&self) {
        if let Some(notify) = self.on_change.get() {
            notify();
        }
    }
}

fn snapshot<T: Clone>(slot: &Slot<T>) -> Snapshot<T> {
    Snapshot {
        value: slot.value.clone(),
        at_ms: slot.at_ms,
        refreshing: slot.refreshing,
    }
}

/// Runs the refresh off the async workers: on the runtime's blocking threads, or on a thread of
/// its own outside a runtime.
fn start<T: Clone + PartialEq + Send + 'static>(inner: Arc<Inner<T>>) {
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => {
            runtime.spawn_blocking(move || refresh(&inner));
        }
        Err(_) => {
            std::thread::spawn(move || refresh(&inner));
        }
    }
}

/// Runs async slow work to its end on a refresh's blocking thread, such as calls to GitHub. Never
/// call it on the async workers: run it in `spawn_blocking`, as [`Cached`] does.
pub(super) fn block_on<F: std::future::Future>(work: F) -> F::Output {
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => runtime.block_on(work),
        Err(_) => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime for the refresh")
            .block_on(work),
    }
}

/// Works the state out, again while changes came during the work, and keeps each result unless
/// [`Cached::set`] kept a newer one meanwhile.
fn refresh<T: Clone + PartialEq>(inner: &Inner<T>) {
    loop {
        let began = Instant::now();
        if let Some(delay) = inner.delay {
            std::thread::sleep(delay);
        }
        let worked = catch_unwind(AssertUnwindSafe(|| (inner.work)()));
        let mut slot = inner.slot.lock().unwrap();
        let mut changed = false;
        if let Ok(value) = worked
            && slot.at.is_none_or(|at| at <= began)
        {
            changed = slot.value.as_ref() != Some(&value);
            slot.value = Some(value);
            slot.at = Some(Instant::now());
            slot.at_ms = Some(super::now_ms());
        }
        let again = std::mem::take(&mut slot.again);
        slot.refreshing = again;
        inner.ended.send_modify(|ended| *ended += 1);
        drop(slot);
        if changed {
            inner.notify();
        }
        if !again {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    /// Work that counts its runs and waits for the test to let each one end with a value.
    fn gated() -> (
        Arc<AtomicUsize>,
        mpsc::SyncSender<u32>,
        impl Fn() -> u32 + Send + Sync + 'static,
    ) {
        let runs = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::sync_channel::<u32>(8);
        let rx = Mutex::new(rx);
        let counted = runs.clone();
        let work = move || {
            counted.fetch_add(1, Ordering::SeqCst);
            rx.lock().unwrap().recv().unwrap_or(0)
        };
        (runs, tx, work)
    }

    fn until<T: Clone + PartialEq + Send + std::fmt::Debug + 'static>(
        cached: &Cached<T>,
        done: impl Fn(&Snapshot<T>) -> bool,
    ) -> Snapshot<T> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let now = snapshot(&cached.inner.slot.lock().unwrap());
            if done(&now) {
                return now;
            }
            assert!(Instant::now() < deadline, "waiting: {now:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_request_answers_at_once_while_one_refresh_at_a_time_works_the_state_out() {
        let (runs, tx, work) = gated();
        let cached = Cached::new(Duration::from_secs(3600), work);
        let first = cached.get();
        assert_eq!(
            first,
            Snapshot {
                value: None,
                at_ms: None,
                refreshing: true,
            },
            "no state yet: it says so instead of waiting"
        );
        let mut stamped = json!({ "kept": 1 });
        first.stamp(&mut stamped);
        assert_eq!(
            stamped,
            json!({ "kept": 1, "state_at_ms": null, "state_refreshing": true })
        );
        for _ in 0..20 {
            assert_eq!(cached.get().value, None);
        }
        until(&cached, |_| runs.load(Ordering::SeqCst) == 1);
        tx.send(7).unwrap();
        let done = until(&cached, |s| !s.refreshing);
        assert_eq!(done.value, Some(7));
        assert!(done.at_ms.is_some());
        assert_eq!(cached.get(), done, "fresh: no refresh starts");
        assert_eq!(runs.load(Ordering::SeqCst), 1, "one refresh at a time");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stale_state_answers_until_its_refresh_ends_and_a_change_refreshes_it_again() {
        let (runs, tx, work) = gated();
        let changes = Arc::new(AtomicUsize::new(0));
        let cached = Cached::new(Duration::from_millis(50), work);
        let seen = changes.clone();
        cached.on_change(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        });
        cached.get();
        tx.send(1).unwrap();
        let first = until(&cached, |s| !s.refreshing);
        assert_eq!(changes.load(Ordering::SeqCst), 1);
        std::thread::sleep(Duration::from_millis(60));
        let stale = cached.get();
        assert_eq!(
            (stale.value, stale.at_ms, stale.refreshing),
            (Some(1), first.at_ms, true),
            "the last state, while its refresh runs"
        );
        until(&cached, |_| runs.load(Ordering::SeqCst) == 2);
        // A change while that refresh runs: another one follows it.
        assert!(cached.changed().refreshing);
        tx.send(2).unwrap();
        until(&cached, |_| runs.load(Ordering::SeqCst) == 3);
        assert_eq!(cached.get().value, Some(2));
        tx.send(3).unwrap();
        let last = until(&cached, |s| !s.refreshing);
        assert_eq!(last.value, Some(3));
        assert_eq!(runs.load(Ordering::SeqCst), 3);
        assert_eq!(changes.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_state_set_during_a_refresh_outlives_that_refresh_and_a_failed_one_ends() {
        let (runs, tx, work) = gated();
        let cached = Cached::new(Duration::from_secs(3600), work);
        cached.get();
        until(&cached, |_| runs.load(Ordering::SeqCst) == 1);
        cached.set(9);
        tx.send(1).unwrap();
        let after = until(&cached, |s| !s.refreshing);
        assert_eq!(after.value, Some(9), "set is newer than the refresh");

        let panics = Cached::new(Duration::from_secs(3600), || -> u32 { panic!("no CLI") });
        assert!(panics.get().refreshing);
        let failed = until(&panics, |s| !s.refreshing);
        assert_eq!(failed.value, None);
    }

    /// An action that changed the state waits for a refresh that began after its change, and
    /// runs no work beside the refresh that runs already: one at a time.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_action_waits_for_a_refresh_after_its_change_without_running_one_beside_it() {
        let (runs, tx, work) = gated();
        let cached = Arc::new(Cached::new(Duration::from_secs(3600), work));
        cached.get();
        until(&*cached, |_| runs.load(Ordering::SeqCst) == 1);
        let waiting = cached.clone();
        let action = tokio::spawn(async move { waiting.refreshed().await });
        until(&*cached, |_| cached.inner.slot.lock().unwrap().again);
        tx.send(1).unwrap();
        until(&*cached, |_| runs.load(Ordering::SeqCst) == 2);
        assert!(
            !action.is_finished(),
            "the refresh that ran began before the change"
        );
        tx.send(2).unwrap();
        let done = action.await.unwrap();
        assert_eq!((done.value, done.refreshing), (Some(2), false));
        assert_eq!(runs.load(Ordering::SeqCst), 2, "one refresh at a time");

        // With none running, it starts one and waits for it.
        let waiting = cached.clone();
        let action = tokio::spawn(async move { waiting.refreshed().await });
        until(&*cached, |_| runs.load(Ordering::SeqCst) == 3);
        tx.send(3).unwrap();
        assert_eq!(action.await.unwrap().value, Some(3));
    }
}
