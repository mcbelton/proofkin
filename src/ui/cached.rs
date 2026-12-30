//! The state of a slow endpoint, kept (#3180): an endpoint whose answer needs slow work (a CLI,
//! a network check, a scan of files) answers at once from what that work last worked out, and
//! says how fresh it is. The work runs on a blocking thread, one run at a time per endpoint: when
//! the state has gone stale while pages ask for it, and on a change the server knows of.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, TryLockError};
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
/// How long an action that changed the state waits for it to show the change (see
/// [`Cached::refreshed`]): a refresh that hangs, such as on a CLI, doesn't hold the action.
const REFRESHED_WAIT: Duration = Duration::from_secs(20);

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
    /// What the state is of, for the log.
    name: &'static str,
    max_age: Duration,
    delay: Option<Duration>,
    work: Box<dyn Fn() -> T + Send + Sync>,
    /// Runs before the work of a refresh for a change (see [`Cached::before_catching_up`]).
    before_catching_up: Option<Box<dyn Fn() + Send + Sync>>,
    /// What went wrong, when a state is a failure: it doesn't replace a state that isn't.
    failure: fn(&T) -> Option<String>,
    slot: Mutex<Slot<T>>,
    published: Option<Published<T>>,
    on_change: OnceLock<Box<dyn Fn() + Send + Sync>>,
    /// How many refreshes have ended, counted under the slot's lock, for
    /// [`Cached::refreshed`] to wait on.
    ended: tokio::sync::watch::Sender<u64>,
}

struct Published<T> {
    copies: [RwLock<Snapshot<T>>; 2],
    queued: AtomicU8,
}

/// Which refresh to wait for (see [`Cached::wait_for_refresh`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Join {
    /// One that begins after now.
    New,
    /// Any that runs or is due.
    Any,
    /// Only one that a change known now needs, not one for the state's age alone.
    Changes,
}

const CHECK_AGE: u8 = 1;
const FORCE_REFRESH: u8 = 2;

/// How old a state with this limit may get, unless a test says otherwise.
pub(super) fn age_limit(max_age: Duration) -> Duration {
    crate::profile::env_setting(MAX_AGE_SETTING)
        .and_then(|ms| ms.parse().ok())
        .map_or(max_age, Duration::from_millis)
}

impl<T: Clone> Published<T> {
    fn last(&self) -> Snapshot<T> {
        // The writer replaces one copy at a time. Retry only if publication
        // advanced between probes, never wait for a writer to release a lock.
        loop {
            for copy in &self.copies {
                match copy.try_read() {
                    Ok(last) => return last.clone(),
                    Err(TryLockError::WouldBlock) => continue,
                    Err(TryLockError::Poisoned(e)) => panic!("{e}"),
                }
            }
        }
    }
}

struct Slot<T> {
    clock: super::clock::Clock,
    value: Option<T>,
    error: Option<String>,
    at_ms: Option<u128>,
    at: Option<Instant>,
    refreshing: bool,
    /// The refresh that runs began for a change the state doesn't show yet, not for its age.
    catching_up: bool,
    /// A change came while a refresh ran: refresh again once it ends.
    again: bool,
    /// A change no refresh has begun after yet (see [`Cached::changed_often`]).
    dirty: bool,
    /// A timer waits to refresh for `dirty`.
    due: bool,
    /// When the last refresh ended, whether or not it worked the state out.
    ended_at: Option<Instant>,
}

/// What a request answers from: the last state, if there is one yet, and how fresh it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Snapshot<T> {
    pub value: Option<T>,
    /// The last refresh's error, even when the value is still the last good one.
    pub error: Option<String>,
    /// When the state was worked out, in ms since the Unix epoch.
    pub at_ms: Option<u128>,
    /// Whether a refresh runs now, or is due for a change the state doesn't show yet.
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

/// Activity seen by this request, not part of the shared snapshot. A refresh can finish
/// during the wait, or an age-only refresh can run without holding up the read.
pub(super) struct Current<T> {
    pub snapshot: Snapshot<T>,
    in_flight: bool,
    wait: Duration,
}

impl<T> Current<T> {
    pub fn stamp(&self, answer: &mut Value) {
        self.snapshot.stamp(answer);
        answer["state_refresh_in_flight"] = json!(self.in_flight);
        answer["state_refresh_wait_ms"] = json!(self.wait.as_secs_f64() * 1000.0);
    }
}

impl<T: Clone + PartialEq + Send + Sync + 'static> Cached<T> {
    /// A state that `work` works out, on a blocking thread, and that goes stale after `max_age`.
    /// It has no state until the first request asks for it.
    pub fn new(max_age: Duration, work: impl Fn() -> T + Send + Sync + 'static) -> Self {
        Self::with_failure("state", max_age, |_| None, work)
    }

    fn with_failure(
        name: &'static str,
        max_age: Duration,
        failure: fn(&T) -> Option<String>,
        work: impl Fn() -> T + Send + Sync + 'static,
    ) -> Self {
        let max_age = age_limit(max_age);
        let delay = crate::profile::env_setting(DELAY_SETTING)
            .and_then(|ms| ms.parse().ok())
            .map(Duration::from_millis);
        Self {
            inner: Arc::new(Inner {
                name,
                max_age,
                delay,
                work: Box::new(work),
                before_catching_up: None,
                failure,
                published: None,
                slot: Mutex::new(Slot {
                    clock: Default::default(),
                    value: None,
                    error: None,
                    at_ms: None,
                    at: None,
                    refreshing: false,
                    catching_up: false,
                    again: false,
                    dirty: false,
                    due: false,
                    ended_at: None,
                }),
                on_change: OnceLock::new(),
                ended: tokio::sync::watch::Sender::new(0),
            }),
        }
    }

    /// Stamp answers with the UI's clock. Cache expiry still uses `Instant`.
    pub fn with_clock(self, clock: super::clock::Clock) -> Self {
        self.inner.slot.lock().unwrap().clock = clock;
        self
    }

    /// Runs `forget` before the work of each refresh for a change or `?refresh=1`, not of one for
    /// the state's age: it drops what the work would use again from before the change.
    pub fn before_catching_up(mut self, forget: impl Fn() + Send + Sync + 'static) -> Self {
        let inner = Arc::get_mut(&mut self.inner).unwrap();
        inner.before_catching_up = Some(Box::new(forget));
        self
    }

    /// For the first view, even contention on the refresh bookkeeping mustn't hold up
    /// a read. Only use this with cheap, shared snapshots.
    pub fn with_publication(mut self) -> Self {
        let inner = Arc::get_mut(&mut self.inner).unwrap();
        let first = snapshot(inner.slot.get_mut().unwrap());
        inner.published = Some(Published {
            copies: [RwLock::new(first.clone()), RwLock::new(first)],
            queued: AtomicU8::new(0),
        });
        self
    }

    /// Calls `notify` after each refresh or [`Cached::set`] that changed the state, such as to
    /// tell the open pages to ask again. The first call sets it; later ones are ignored.
    pub fn on_change(&self, notify: impl Fn() + Send + Sync + 'static) {
        let _ = self.inner.on_change.set(Box::new(notify));
    }

    /// The last state, at once: a refresh starts when there is none yet or it has gone stale,
    /// unless one runs already.
    pub fn get(&self) -> Snapshot<T> {
        self.fetch().0
    }

    /// For a change notification: take the result without starting another refresh.
    pub fn peek(&self) -> Snapshot<T> {
        snapshot(&self.inner.slot.lock().unwrap())
    }

    #[cfg(test)]
    pub fn refresh_count(&self) -> u64 {
        *self.inner.ended.borrow()
    }

    #[cfg(test)]
    pub fn age_by(&self, age: Duration) {
        let mut slot = self.inner.slot.lock().unwrap();
        *slot.at.as_mut().expect("a warm snapshot") -= age;
    }

    /// After checking a snapshot off-thread, start work only if it is still current
    /// and no other reader or background refresh has already started it.
    pub fn refresh_if(&self, stale: impl FnOnce(&T) -> bool) -> bool {
        let mut slot = self.inner.slot.lock().unwrap();
        if slot.refreshing || !slot.value.as_ref().is_some_and(stale) {
            return false;
        }
        begin(&self.inner, &mut slot);
        true
    }

    /// [`Cached::get`], and whether this call started the refresh that runs: that one began
    /// after anything the caller saw before it.
    pub fn fetch(&self) -> (Snapshot<T>, bool) {
        self.fetch_if(false)
    }

    /// An explicit request for fresh state. Unlike a change, it joins a refresh in
    /// progress without scheduling a second one.
    pub fn refresh_now(&self) -> Snapshot<T> {
        self.fetch_if(true).0
    }

    fn fetch_if(&self, force: bool) -> (Snapshot<T>, bool) {
        let mut slot = self.inner.slot.lock().unwrap();
        self.fetch_locked(&mut slot, force)
    }

    fn fetch_locked(&self, slot: &mut Slot<T>, force: bool) -> (Snapshot<T>, bool) {
        let stale = slot.dirty || slot.at.is_none_or(|at| at.elapsed() >= self.inner.max_age);
        let started = (force || stale) && !slot.refreshing;
        if started {
            begin(&self.inner, slot);
        }
        (snapshot(slot), started)
    }

    /// Something the state depends on changed: refreshes it now, or once the refresh that runs
    /// ends, as that one may have missed the change. Answers at once, as [`Cached::get`] does.
    pub fn changed(&self) -> Snapshot<T> {
        let mut slot = self.inner.slot.lock().unwrap();
        self.schedule_change(&mut slot);
        snapshot(&slot)
    }

    fn schedule_change(&self, slot: &mut Slot<T>) {
        if slot.refreshing {
            slot.again = true;
        } else {
            slot.dirty = true;
            begin(&self.inner, slot);
        }
    }

    /// [`Cached::changed`] for changes that come in a steady flow. The state is stale from now
    /// on: the next read refreshes it, and so does an action that waits for it. While `watched`,
    /// it is also refreshed on its own, but only once `gap` has passed since the last refresh
    /// ended, however many changes come.
    pub fn changed_often(&self, gap: Duration, watched: bool) {
        let mut slot = self.inner.slot.lock().unwrap();
        slot.dirty = true;
        if watched
            && !slot.due
            && let Some(wait) = refresh_if_due(&self.inner, &mut slot, gap)
        {
            slot.due = true;
            refresh_later(self.inner.clone(), wait, gap);
        }
    }

    /// Something the state depends on changed, as [`Cached::changed`] says, and an action
    /// waits for the state to show it: answers once a refresh that began after the change has
    /// ended, or with the state as it is after [`REFRESHED_WAIT`] (the refresh goes on, and
    /// its change is told as any is). It runs no work of its own, so refreshes stay one at a
    /// time.
    pub async fn refreshed(&self) -> Snapshot<T> {
        self.refreshed_within(REFRESHED_WAIT).await
    }

    pub async fn refreshed_within(&self, wait: Duration) -> Snapshot<T> {
        self.wait_for_refresh(wait, Join::New).await.0
    }

    /// Join work already scheduled (including a change during the current refresh).
    /// Later events don't extend the wait. For writers and stream setup: a GET that must show
    /// the changes made before it uses [`Cached::read_current`].
    pub async fn settled_within(&self, wait: Duration) -> Snapshot<T> {
        self.wait_for_refresh(wait, Join::Any).await.0
    }

    /// [`Cached::read`] that shows every change known before it: with one the state doesn't
    /// show yet, it waits for the refresh that does, or answers with the state as it is after
    /// `wait`. A state that is only old answers at once, while its refresh runs.
    pub async fn read_current(&self, query: &Refresh, wait: Duration) -> Current<T> {
        let last = self.read(query);
        let in_flight = last.refreshing;
        let (snapshot, wait) = if in_flight {
            self.wait_for_refresh(wait, Join::Changes).await
        } else {
            (last, Duration::ZERO)
        };
        Current {
            snapshot,
            in_flight,
            wait,
        }
    }

    /// The same read found another change on disk. Count both waits, not the file check.
    pub async fn refresh_current(&self, read: &mut Current<T>, wait: Duration) {
        let (snapshot, elapsed) = self.wait_for_refresh(wait, Join::New).await;
        read.snapshot = snapshot;
        read.wait += elapsed;
    }

    async fn wait_for_refresh(&self, wait: Duration, join: Join) -> (Snapshot<T>, Duration) {
        let (target, mut ended) = {
            let mut slot = self.inner.slot.lock().unwrap();
            let joins = match join {
                Join::Changes => slot.catching_up || slot.again,
                Join::New | Join::Any => slot.refreshing,
            };
            if join == Join::New || slot.dirty {
                self.schedule_change(&mut slot);
            } else if !joins {
                return (snapshot(&slot), Duration::ZERO);
            }
            let ended = *self.inner.ended.borrow();
            let target = ended + 1 + u64::from(slot.again);
            (target, self.inner.ended.subscribe())
        };
        let done = ended.wait_for(|ended| *ended >= target);
        let began = Instant::now();
        if join == Join::Changes {
            within(wait, done).await;
        } else {
            let _ = tokio::time::timeout(wait, done).await;
        }
        let elapsed = began.elapsed();
        (self.peek(), elapsed)
    }

    /// The state as an endpoint's request asks for it: [`Cached::changed`] with `?refresh=1`,
    /// else [`Cached::get`].
    pub fn read(&self, query: &Refresh) -> Snapshot<T> {
        let mut slot = match &self.inner.published {
            None => self.inner.slot.lock().unwrap(),
            Some(published) => match self.inner.slot.try_lock() {
                Ok(slot) => slot,
                Err(TryLockError::Poisoned(e)) => panic!("{e}"),
                Err(TryLockError::WouldBlock) => {
                    // Coalesce contending requests, including explicit refreshes.
                    let ask = if query.refresh.is_some() {
                        FORCE_REFRESH
                    } else {
                        CHECK_AGE
                    };
                    if published.queued.fetch_max(ask, Ordering::AcqRel) == 0 {
                        let cache = Self {
                            inner: self.inner.clone(),
                        };
                        tokio::task::spawn_blocking(move || {
                            let mut slot = cache.inner.slot.lock().unwrap();
                            let published = cache.inner.published.as_ref().unwrap();
                            if published.queued.swap(0, Ordering::AcqRel) == FORCE_REFRESH {
                                cache.schedule_change(&mut slot);
                            } else {
                                cache.fetch_locked(&mut slot, false);
                            }
                        });
                    }
                    let mut last = published.last();
                    last.refreshing = true;
                    return last;
                }
            },
        };
        if query.refresh.is_some() {
            self.schedule_change(&mut slot);
            snapshot(&slot)
        } else {
            let mut last = self.fetch_locked(&mut slot, false).0;
            if let Some(published) = &self.inner.published {
                last.refreshing |= published.queued.load(Ordering::Acquire) != 0;
            }
            last
        }
    }

    /// The state as it was worked out elsewhere just now, such as by an action that needed it:
    /// a refresh that runs keeps it, as that refresh began before.
    pub fn set(&self, value: T) {
        let mut slot = self.inner.slot.lock().unwrap();
        let changed = slot.value.as_ref() != Some(&value);
        slot.error = (self.inner.failure)(&value);
        slot.value = Some(value);
        slot.at = Some(Instant::now());
        slot.at_ms = Some(slot.clock.ms());
        self.inner.publish(&slot);
        drop(slot);
        if changed {
            self.inner.notify();
        }
    }
}

impl<V, E> Cached<Result<V, E>>
where
    Result<V, E>: Clone + PartialEq + Send + Sync + 'static,
    E: std::fmt::Display,
{
    /// [`Cached::new`] for work that may fail (`name`: what the state is of, for the log). A
    /// failed refresh doesn't replace the last state that didn't fail: the failure is logged,
    /// and the state, kept as it was, is stale so the next request tries again. Before any
    /// state, the failure is the state.
    pub fn fallible(
        name: &'static str,
        max_age: Duration,
        work: impl Fn() -> Result<V, E> + Send + Sync + 'static,
    ) -> Self {
        Self::with_failure(
            name,
            max_age,
            |state| state.as_ref().err().map(ToString::to_string),
            work,
        )
    }
}

impl<T> Inner<T> {
    fn publish(&self, slot: &Slot<T>)
    where
        T: Clone,
    {
        if let Some(published) = &self.published {
            for copy in &published.copies {
                *copy.write().unwrap() = snapshot(slot);
            }
        }
    }

    fn notify(&self) {
        if let Some(notify) = self.on_change.get() {
            notify();
        }
    }
}

fn snapshot<T: Clone>(slot: &Slot<T>) -> Snapshot<T> {
    Snapshot {
        value: slot.value.clone(),
        error: slot.error.clone(),
        at_ms: slot.at_ms,
        refreshing: slot.refreshing || slot.dirty,
    }
}

/// Starts a refresh, with none running: it sees every change made until now.
fn begin<T: Clone + PartialEq + Send + Sync + 'static>(inner: &Arc<Inner<T>>, slot: &mut Slot<T>) {
    slot.refreshing = true;
    slot.catching_up = std::mem::take(&mut slot.dirty);
    start(inner.clone());
}

/// Starts the refresh a change waits for if `gap` has passed since the last one ended, else
/// says how long to wait before asking again.
fn refresh_if_due<T: Clone + PartialEq + Send + Sync + 'static>(
    inner: &Arc<Inner<T>>,
    slot: &mut Slot<T>,
    gap: Duration,
) -> Option<Duration> {
    if !slot.dirty {
        return None;
    }
    if slot.refreshing {
        return Some(gap);
    }
    let left = slot
        .ended_at
        .and_then(|at| gap.checked_sub(at.elapsed()))
        .filter(|left| !left.is_zero());
    if left.is_none() {
        begin(inner, slot);
    }
    left
}

/// Asks [`refresh_if_due`] after `wait`, and again until no change waits for a refresh.
fn refresh_later<T: Clone + PartialEq + Send + Sync + 'static>(
    inner: Arc<Inner<T>>,
    mut wait: Duration,
    gap: Duration,
) {
    let again = move || {
        let mut slot = inner.slot.lock().unwrap();
        let left = refresh_if_due(&inner, &mut slot, gap);
        slot.due = left.is_some();
        left
    };
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => {
            runtime.spawn(async move {
                loop {
                    tokio::time::sleep(wait).await;
                    let Some(left) = again() else { return };
                    wait = left;
                }
            });
        }
        Err(_) => {
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(wait);
                    let Some(left) = again() else { return };
                    wait = left;
                }
            });
        }
    }
}

/// Waits for `done`, for `wait` at most, as timed by a blocking thread: the runtime's timers
/// stop while one of its own threads is blocked, such as on the lock that a refresh also waits
/// for. The thread ends with this wait.
async fn within(wait: Duration, done: impl std::future::Future) {
    let (_ended, waiting) = std::sync::mpsc::channel::<()>();
    let limit = tokio::task::spawn_blocking(move || {
        let _ = waiting.recv_timeout(wait);
    });
    tokio::select! {
        _ = done => {}
        _ = limit => {}
    }
}

/// Runs the refresh off the async workers: on the runtime's blocking threads, or on a thread of
/// its own outside a runtime.
fn start<T: Clone + PartialEq + Send + Sync + 'static>(inner: Arc<Inner<T>>) {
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
/// [`Cached::set`] kept a newer one meanwhile, or it failed where the last state didn't.
fn refresh<T: Clone + PartialEq>(inner: &Inner<T>) {
    loop {
        let began = Instant::now();
        if let Some(delay) = inner.delay {
            std::thread::sleep(delay);
        }
        if let Some(forget) = &inner.before_catching_up {
            let catching_up = inner.slot.lock().unwrap().catching_up;
            if catching_up {
                forget();
            }
        }
        let worked = catch_unwind(AssertUnwindSafe(|| (inner.work)()));
        let mut slot = inner.slot.lock().unwrap();
        let mut changed = false;
        let mut previous = None;
        let mut failure = None;
        if let Ok(value) = worked
            && slot.at.is_none_or(|at| at <= began)
        {
            let failed = (inner.failure)(&value);
            slot.error.clone_from(&failed);
            let kept = slot
                .value
                .as_ref()
                .is_some_and(|last| (inner.failure)(last).is_none());
            if failed.is_some() && kept {
                failure = failed;
                // Stale, so the next request tries again.
                slot.at = None;
            } else {
                changed = slot.value.as_ref() != Some(&value);
                previous = slot.value.replace(value);
                slot.at = Some(Instant::now());
                slot.at_ms = Some(slot.clock.ms());
            }
        }
        let again = std::mem::take(&mut slot.again);
        slot.refreshing = again;
        slot.catching_up = again;
        if again {
            slot.dirty = false;
        }
        slot.ended_at = Some(Instant::now());
        inner.publish(&slot);
        inner.ended.send_modify(|ended| *ended += 1);
        drop(slot);
        // Dropping a large page of task summaries must not hold up readers.
        drop(previous);
        if let Some(error) = failure {
            eprintln!(
                "refreshing the {}: {error} (it answers from its last state)",
                inner.name
            );
        }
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
    async fn published_reads_do_not_wait_for_the_refresh_slot() {
        let cached = Cached::new(Duration::from_secs(60), || 2).with_publication();
        cached.set(1);
        {
            let _slot = cached.inner.slot.lock().unwrap();
            let copies = &cached.inner.published.as_ref().unwrap().copies;
            let _publishing = copies[0].write().unwrap();
            let query = Refresh {
                refresh: Some("1".into()),
            };
            let last = cached.read(&query);
            assert_eq!(last.value, Some(1));
            assert!(last.refreshing);
        }
        until(&cached, |state| state.value == Some(2));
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
                error: None,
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
        // The refresh tells of its change just after it ends, outside the slot's lock.
        until(&cached, |_| changes.load(Ordering::SeqCst) == 1);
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
        until(&cached, |_| changes.load(Ordering::SeqCst) == 3);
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

    /// Changes in a steady flow refresh a watched state once per gap, not once each. With nobody
    /// watching they only mark it stale, for the next read or the next action to refresh.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn frequent_changes_refresh_a_watched_state_once_per_gap_and_an_unwatched_one_on_a_read()
    {
        let runs = Arc::new(AtomicUsize::new(0));
        let counted = runs.clone();
        let cached = Cached::new(Duration::from_secs(3600), move || {
            counted.fetch_add(1, Ordering::SeqCst) + 1
        });
        let ran = || runs.load(Ordering::SeqCst);
        cached.get();
        until(&cached, |s| !s.refreshing);

        let gap = Duration::from_millis(400);
        for _ in 0..20 {
            cached.changed_often(gap, false);
        }
        tokio::time::sleep(gap * 2).await;
        assert_eq!(ran(), 1, "nobody watches: no refresh of its own");
        let read = cached.get();
        assert_eq!((read.value, read.refreshing), (Some(1), true));
        assert_eq!(until(&cached, |s| !s.refreshing).value, Some(2));

        let began = Instant::now();
        while began.elapsed() < gap * 3 {
            cached.changed_often(gap, true);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let most = 1 + began.elapsed().as_millis() / gap.as_millis();
        let during = ran() - 2;
        assert!(
            during >= 1 && during as u128 <= most,
            "{during} refreshes in {:?}",
            began.elapsed()
        );
        until(&cached, |s| !s.refreshing);

        // An action doesn't wait for the gap.
        let before = ran();
        cached.changed_often(Duration::from_secs(3600), true);
        let settled = cached.settled_within(Duration::from_secs(30)).await;
        assert_eq!(
            (settled.value, settled.refreshing),
            (Some(before + 1), false)
        );
    }

    fn read_report(state: &Current<u32>) -> (f64, bool) {
        let mut answer = json!({});
        state.stamp(&mut answer);
        (
            answer["state_refresh_wait_ms"].as_f64().unwrap(),
            answer["state_refresh_in_flight"].as_bool().unwrap(),
        )
    }

    /// A read right after a change shows it, even when the refresh that runs began before the
    /// change. It doesn't wait for a refresh of a state that is only old, nor for ever.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_current_read_waits_for_known_changes_but_not_for_an_old_state_or_for_ever() {
        let (runs, tx, work) = gated();
        let long = Duration::from_secs(30);
        let cached = Arc::new(Cached::new(long, work).with_publication());
        let read = |wait| {
            let cached = cached.clone();
            tokio::spawn(async move { cached.read_current(&Refresh::default(), wait).await })
        };
        cached.set(1);
        let fresh = read(long).await.unwrap();
        assert_eq!(fresh.snapshot.value, Some(1));
        assert!(!fresh.snapshot.refreshing);
        assert_eq!(fresh.snapshot.error, None);
        assert_eq!(read_report(&fresh), (0.0, false));

        cached.age_by(long);
        let old = tokio::time::timeout(long / 2, read(long)).await;
        let old = old.expect("only old: no wait").unwrap();
        assert_eq!(old.snapshot.value, Some(1));
        assert!(old.snapshot.refreshing);
        assert_eq!(read_report(&old), (0.0, true));
        until(&*cached, |_| runs.load(Ordering::SeqCst) == 1);

        cached.changed_often(Duration::from_secs(3600), false);
        let bounded = read(Duration::from_millis(50)).await.unwrap();
        assert_eq!(bounded.snapshot.value, Some(1));
        assert!(bounded.snapshot.refreshing);
        let (wait_ms, in_flight) = read_report(&bounded);
        assert!(wait_ms >= 40.0 && in_flight, "{wait_ms} ms, {in_flight}");
        let current = read(long);
        tx.send(2).unwrap();
        until(&*cached, |_| runs.load(Ordering::SeqCst) == 2);
        assert!(
            !current.is_finished(),
            "the refresh that ran began before the change"
        );
        // Another reader joins the refresh the change started.
        let query = Refresh::default();
        let (mut joined, ()) = tokio::join!(
            biased;
            cached.read_current(&query, long),
            async {
                tokio::time::sleep(Duration::from_millis(10)).await;
                tx.send(3).unwrap();
            }
        );
        assert_eq!(current.await.unwrap().snapshot.value, Some(3));
        assert_eq!(joined.snapshot.value, Some(3));
        assert!(!joined.snapshot.refreshing);
        let (wait_ms, in_flight) = read_report(&joined);
        assert!(wait_ms > 0.0 && in_flight, "{wait_ms} ms, {in_flight}");
        tx.send(4).unwrap();
        cached.refresh_current(&mut joined, long).await;
        assert_eq!(joined.snapshot.value, Some(4));
        assert!(read_report(&joined).0 > wait_ms);
        assert_eq!(read_report(&read(long).await.unwrap()), (0.0, false));
    }

    /// An action doesn't wait for ever on a refresh that hangs: it answers with the state as it
    /// is, and the refresh goes on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_action_answers_with_the_state_as_it_is_when_its_refresh_hangs() {
        let (runs, tx, work) = gated();
        let cached = Cached::new(Duration::from_secs(3600), work);
        cached.get();
        tx.send(1).unwrap();
        until(&cached, |s| !s.refreshing);
        let waited = cached.refreshed_within(Duration::from_millis(50)).await;
        assert_eq!((waited.value, waited.refreshing), (Some(1), true));
        until(&cached, |_| runs.load(Ordering::SeqCst) == 2);
        tx.send(2).unwrap();
        assert_eq!(until(&cached, |s| !s.refreshing).value, Some(2));
    }

    /// A failed refresh keeps the last state that didn't fail, stale so the next request tries
    /// again; a failure before any state is the state.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_refresh_keeps_the_last_good_state_and_the_next_request_tries_again() {
        let (runs, tx, work) = gated();
        let cached = Cached::fallible("test", Duration::from_secs(3600), move || match work() {
            0 => Err("gh failed".to_owned()),
            n => Ok(n),
        });
        cached.get();
        tx.send(0).unwrap();
        let first = until(&cached, |s| !s.refreshing);
        assert_eq!(first.value, Some(Err("gh failed".to_owned())));
        cached.changed();
        tx.send(1).unwrap();
        let good = until(&cached, |s| !s.refreshing);
        assert_eq!(good.value, Some(Ok(1)));
        cached.changed();
        tx.send(0).unwrap();
        let kept = until(&cached, |s| !s.refreshing);
        assert_eq!((kept.value, kept.at_ms), (Some(Ok(1)), good.at_ms));
        assert_eq!(runs.load(Ordering::SeqCst), 3);
        assert!(cached.get().refreshing, "the next request tries again");
        tx.send(2).unwrap();
        assert_eq!(until(&cached, |s| !s.refreshing).value, Some(Ok(2)));
    }
}
