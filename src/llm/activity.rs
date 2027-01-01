use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

use anyhow::Result;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until, timeout_at};

use crate::awake::{Clocks, TICK};
use crate::protocol::{Activity, ActivityCheck, ActivityCheckStatus};
use crate::step_activity::{AttemptLog, EventKind, Failure};

const REPORT_INTERVAL: Duration = Duration::from_secs(15);
const HEARTBEAT: Duration = Duration::from_secs(120);
/// How long a step's model may be silent before its attempt ends (#4360).
pub(crate) const SILENCE_LIMIT: Duration = Duration::from_secs(25 * 60);
/// How long past a tool call's own timeout its end may take to arrive before silence counts.
pub(crate) const TOOL_MARGIN: Duration = Duration::from_secs(20 * 60);
/// How long a dropped run's session gets to stop, in awake time: longer than a backend waits for its
/// answer, so the next attempt knows whether its process is frozen.
const STOP_WAIT: Duration = Duration::from_secs(45);
/// How long a session gets to answer a probe after its machine slept, or a CLI before its run
/// has a session, in awake time.
pub(crate) const PROBE_LIMIT: Duration = Duration::from_secs(30);
/// The most characters of a model message a note keeps.
const NOTE_CHARS: usize = 140;

/// `line` as a note: whole if it fits in [`NOTE_CHARS`] characters, else cut after its last
/// word that fits (mid-word only for a long run without spaces), with an ellipsis.
fn short_note(line: &str) -> String {
    if line.chars().count() <= NOTE_CHARS {
        return line.to_owned();
    }
    // The ellipsis takes the place of the space (or the last character) it's cut at.
    let head: String = line.chars().take(NOTE_CHARS).collect();
    match head
        .rfind(' ')
        .filter(|&at| head[..at].chars().count() >= NOTE_CHARS / 2)
    {
        Some(at) => format!("{}…", head[..at].trim_end()),
        None => format!("{}…", line.chars().take(NOTE_CHARS - 1).collect::<String>()),
    }
}

/// A model run ended because its session stopped answering.
#[derive(Debug)]
pub(crate) enum ModelSilent {
    /// It was silent for [`SILENCE_LIMIT`].
    Limit,
    /// It didn't answer a probe after the machine slept.
    Asleep,
    /// Its Copilot CLI stopped answering before the run had a session.
    NoSession,
}

impl std::fmt::Display for ModelSilent {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Limit => write!(
                formatter,
                "no activity for {} min: the model session stopped answering",
                SILENCE_LIMIT.as_secs() / 60
            ),
            Self::Asleep => {
                formatter.write_str("the machine slept and the model session didn't answer")
            }
            Self::NoSession => {
                formatter.write_str("the Copilot CLI stopped answering before the model started")
            }
        }
    }
}

impl std::error::Error for ModelSilent {}

type Answer = Pin<Box<dyn Future<Output = bool> + Send>>;

/// Asks a run's session whether it still answers, within [`PROBE_LIMIT`]: never a prompt.
type Probe = Box<dyn Fn() -> Answer + Send + Sync>;

/// Held while a run's session can be probed.
pub(crate) struct Probed(Arc<Mutex<Option<Probe>>>);

impl Drop for Probed {
    fn drop(&mut self) {
        *self.0.lock().unwrap() = None;
    }
}

/// The timeout a tool call has of its own.
pub(crate) enum CallTimeout {
    /// None, such as a shell command: no silence counts while it runs.
    Unlimited,
    Within(Duration),
    /// A `run_check`'s: each of its runs gets [`crate::checks_mcp::RUN_TIMEOUT`], which leaves
    /// out the wait for a check slot. The checks server says in this file which it is in
    /// ([`crate::checks_mcp::phase`]).
    Check(Option<PathBuf>),
}

/// A tool call in flight.
struct Call {
    started: Instant,
    /// Its own timeout and [`TOOL_MARGIN`]; none without a timeout.
    allowed: Option<Duration>,
    /// What is left of `allowed`, in awake time.
    left: Duration,
    phases: Option<PathBuf>,
    /// The last phase seen in `phases`.
    phase: Option<u64>,
}

impl Call {
    /// Takes in what the checks server says the call does now: a wait for a slot holds its
    /// timeout, and each run starts it again. Returns whether it waits.
    fn follow_check(&mut self) -> bool {
        let (Some(path), Some(allowed)) = (&self.phases, self.allowed) else {
            return false;
        };
        let Some(phase) = crate::checks_mcp::phase(path) else {
            return false;
        };
        if phase.waiting || self.phase != Some(phase.number) {
            self.left = allowed;
        }
        self.phase = Some(phase.number);
        phase.waiting
    }
}

/// The silence of a limited run, counted in ticks of awake time.
struct Silence {
    tick: Instant,
    counted: Duration,
}

#[derive(Default)]
struct State {
    summary: Activity,
    last_event: Option<Instant>,
    notes: VecDeque<String>,
    /// The tool calls in flight, by `toolCallId`.
    calls: BTreeMap<String, Call>,
    /// None while the run isn't limited ([`ActivityReporter::during_limited`]).
    silence: Option<Silence>,
}

impl State {
    /// How long the calls in flight still keep silence from counting, or none for as long as
    /// they run.
    fn covered(&self) -> Option<Duration> {
        self.calls
            .values()
            .try_fold(Duration::ZERO, |longest, call| {
                call.allowed.map(|_| longest.max(call.left))
            })
    }

    /// The silence counted `awake` after the last tick, or none while none counts.
    fn silent(&self, awake: Duration, now: Instant) -> Option<Duration> {
        let silence = self.silence.as_ref()?;
        let uncovered = awake.checked_sub(self.covered()?)?;
        let quiet = self
            .last_event
            .map_or(awake, |at| now.saturating_duration_since(at));
        Some(silence.counted + uncovered.min(quiet))
    }

    /// Ends a tick that was to last `asked`. Returns whether the silence reached its limit.
    fn tick(&mut self, asked: Duration, now: Instant) -> bool {
        let Some(started) = self.silence.as_ref().map(|silence| silence.tick) else {
            return false;
        };
        let awake = crate::awake::counted(asked, now.saturating_duration_since(started));
        let mut waiting = Vec::new();
        for (id, call) in &mut self.calls {
            if call.follow_check() {
                waiting.push(id.clone());
            }
        }
        let silent = self.silent(awake, now);
        for (id, call) in &mut self.calls {
            if !waiting.contains(id) {
                let ran = awake.min(now.saturating_duration_since(call.started));
                call.left = call.left.saturating_sub(ran);
            }
        }
        let silence = self.silence.as_mut().expect("the run is limited");
        silence.tick = now;
        silence.counted = silent.unwrap_or(silence.counted);
        silence.counted >= SILENCE_LIMIT
    }
}

/// What an attempt keeps when it starts over after a sleep.
#[derive(Default)]
struct Kept {
    /// The awake time its model runs took of their limit.
    worked: Duration,
    started_over: bool,
}

/// Names a count of the machine's sleeps ([`Activity::sleep_count`]): at random, so that it
/// differs from those before this agent restarted too.
#[derive(Clone, Copy)]
struct SleepCount(u32);

impl Default for SleepCount {
    fn default() -> Self {
        Self(uuid::Uuid::new_v4().as_fields().0)
    }
}

/// A model attempt's activity, kept even when the attempt returns an error, and when it starts
/// over because its session didn't answer after a sleep (#4360).
#[derive(Clone, Default)]
pub struct ActivityReporter {
    state: watch::Sender<State>,
    /// How long the machine slept since the attempt's first start.
    slept: watch::Sender<Duration>,
    /// Which count `slept` is.
    sleep_count: SleepCount,
    /// Tells the machine's sleeps: one for all that look, so each sleep counts once.
    clocks: Arc<Mutex<Clocks>>,
    kept: Arc<Mutex<Kept>>,
    log: Option<AttemptLog>,
    /// What stops the sessions whose runs were dropped.
    stops: Arc<Mutex<Vec<JoinHandle<()>>>>,
    /// Asks the session of the run going on whether it still answers.
    probe: Arc<Mutex<Option<Probe>>>,
    /// Its provider reports no events, so no silence counts.
    eventless: bool,
}

impl ActivityReporter {
    /// A reporter that also logs the model's key events in its attempt's `log` (#2783).
    pub fn logging(log: AttemptLog) -> Self {
        Self {
            log: Some(log),
            ..Self::default()
        }
    }

    /// A reporter for the next run of the same attempt, logging to `log`: the attempt still
    /// slept as long, and still starts over at most once.
    pub(crate) fn going_on(&self, log: AttemptLog) -> Self {
        let next = Self {
            sleep_count: self.sleep_count,
            ..Self::logging(log)
        };
        next.slept.send_replace(*self.slept.borrow());
        next.kept.lock().unwrap().started_over = self.kept.lock().unwrap().started_over;
        next
    }

    /// For a provider that reports no events: its silence says nothing.
    pub(crate) fn without_events(self) -> Self {
        Self {
            eventless: true,
            ..self
        }
    }

    /// While the guard is held, `probe` asks the run's session whether it still answers.
    pub(crate) fn probed_by<F>(&self, probe: impl Fn() -> F + Send + Sync + 'static) -> Probed
    where
        F: Future<Output = bool> + Send + 'static,
    {
        *self.probe.lock().unwrap() = Some(Box::new(move || Box::pin(probe())));
        Probed(self.probe.clone())
    }

    /// Whether the attempt whose run ended with `error` starts over without using a try: its
    /// session didn't answer after a sleep, for the first time in this attempt.
    pub(crate) fn starts_over(&self, error: &anyhow::Error) -> bool {
        let asleep = matches!(error.downcast_ref(), Some(ModelSilent::Asleep));
        asleep && !std::mem::replace(&mut self.kept.lock().unwrap().started_over, true)
    }

    /// Adds `time` the machine slept to the attempt's total, which is reported at once.
    pub(crate) fn add_sleep(&self, time: Duration) {
        let total = *self.slept.borrow() + time;
        if let Some(log) = &self.log {
            log.slept(total);
        }
        self.slept.send_replace(total);
    }

    /// Adds a sleep of the machine since the last look, if there was one, and says so. Call it
    /// at least every [`TICK`].
    pub(crate) fn look(&self) -> bool {
        let mut clocks = self.clocks.lock().unwrap();
        let slept = clocks.look();
        if let Some(slept) = slept {
            self.add_sleep(slept);
        }
        slept.is_some()
    }

    /// What is left of `limit` for the attempt's model, after its runs so far.
    pub(crate) fn left_of(&self, limit: Duration) -> Duration {
        limit.saturating_sub(self.kept.lock().unwrap().worked)
    }

    /// The attempt's model run took `awake` more of its limit.
    pub(crate) fn worked(&self, awake: Duration) {
        self.kept.lock().unwrap().worked += awake;
    }

    /// Logs an event of the model's in its attempt's log, if it keeps one.
    pub(crate) fn log(&self, kind: EventKind, ok: Option<bool>, text: &str) {
        if let Some(log) = &self.log {
            log.push(kind, ok, text);
        }
    }

    /// Logs a command of the model's that failed, and why, in its attempt's log, if it keeps
    /// one: `noticed` if the runtime's sandbox text was already taken out of it.
    pub(crate) fn log_failed_command(&self, text: &str, failure: Failure, noticed: bool) {
        if let Some(log) = &self.log {
            log.failed_command(text, failure, noticed);
        }
    }

    /// Records a model event and, if it was a message, keeps a short redacted note.
    pub fn record(&self, message: Option<&str>, update: impl FnOnce(&mut Activity)) {
        let now = Instant::now();
        let note: Option<String> = message
            .and_then(|text| text.lines().next())
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| {
                // Keep token separators while dropping terminal controls.
                let line: String = line
                    .chars()
                    .filter_map(|ch| {
                        if ch.is_control() {
                            ch.is_whitespace().then_some(' ')
                        } else {
                            Some(ch)
                        }
                    })
                    .collect();
                crate::redact::redact(&line).0
            })
            .map(|line| short_note(&line));
        self.state.send_modify(|state| {
            update(&mut state.summary);
            if let Some(note) = note {
                if state.notes.len() == 3 {
                    state.notes.pop_front();
                }
                state.notes.push_back(note.clone());
                state.summary.note = Some(note);
            }
            state.last_event = Some(now);
            if let Some(silence) = &mut state.silence {
                silence.counted = Duration::ZERO;
            }
        });
    }

    /// Tool call `id` started: while it runs, silence counts only past its `timeout`.
    pub(crate) fn call_started(&self, id: &str, timeout: CallTimeout) {
        let (timeout, phases) = match timeout {
            CallTimeout::Unlimited => (None, None),
            CallTimeout::Within(timeout) => (Some(timeout), None),
            CallTimeout::Check(phases) => (Some(crate::checks_mcp::RUN_TIMEOUT), phases),
        };
        let allowed = timeout.map(|timeout| timeout.saturating_add(TOOL_MARGIN));
        let call = Call {
            started: Instant::now(),
            allowed,
            left: allowed.unwrap_or_default(),
            phases,
            phase: None,
        };
        self.quietly(|state| {
            state.calls.insert(id.to_owned(), call);
        });
    }

    pub(crate) fn call_ended(&self, id: &str) {
        self.quietly(|state| {
            state.calls.remove(id);
        });
    }

    /// Every tool call has ended: the model goes on.
    pub(crate) fn calls_ended(&self) {
        self.quietly(|state| state.calls.clear());
    }

    /// Events were missed. A call without a timeout may have started in them, so no silence
    /// counts until the model goes on.
    pub(crate) fn missed_events(&self) {
        self.call_started("", CallTimeout::Unlimited);
    }

    /// Changes the state without reporting it as an event.
    fn quietly(&self, change: impl FnOnce(&mut State)) {
        self.state.send_if_modified(|state| {
            change(state);
            false
        });
    }

    /// `stop` ends the session of a run that was dropped: [`Self::stopped`] waits for it.
    pub(crate) fn stopping(&self, stop: JoinHandle<()>) {
        self.stops.lock().unwrap().push(stop);
    }

    /// Waits until the sessions of the runs that were dropped stopped, for [`STOP_WAIT`] at
    /// most. A wait that is dropped leaves the rest to the next one.
    pub(crate) async fn stopped(&self) {
        if !self.stopped_within(STOP_WAIT).await {
            self.stops.lock().unwrap().clear();
        }
    }

    /// [`Self::stopped`] for `limit` at most, when that is shorter: it leaves the sessions that
    /// didn't stop by then to the next wait. Whether all did.
    pub(crate) async fn stopped_within(&self, limit: Duration) -> bool {
        let stopped = std::future::poll_fn(|cx| {
            let mut stops = self.stops.lock().unwrap();
            stops.retain_mut(|stop| Pin::new(stop).poll(cx).is_pending());
            if stops.is_empty() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        });
        let limit = limit.min(STOP_WAIT);
        let all = crate::awake::timeout(limit, stopped).await.is_some();
        if !all {
            eprintln!("  a model session didn't confirm that it stopped");
        }
        all
    }

    pub(crate) fn handoff(&self) -> (Vec<ActivityCheck>, Vec<String>) {
        let state = self.state.borrow();
        (
            state.summary.checks.clone(),
            state.notes.iter().cloned().collect(),
        )
    }

    /// Whether the model's last event came less than `window` ago.
    pub(crate) fn active_within(&self, window: Duration) -> bool {
        self.state
            .borrow()
            .last_event
            .is_some_and(|at| at.elapsed() < window)
    }

    /// Whether a check the model asked for waits for a slot now, not running yet (#4664).
    pub(crate) fn waits_for_check(&self) -> bool {
        let state = self.state.borrow();
        let mut asked = state.calls.values().filter_map(|c| c.phases.as_deref());
        asked.any(|path| crate::checks_mcp::phase(path).is_some_and(|phase| phase.waiting))
    }

    /// The attempt's activity as it is reported now.
    pub(crate) fn summary(&self) -> Activity {
        let state = self.state.borrow();
        let mut summary = state.summary.clone();
        let now = Instant::now();
        let awake = state.silence.as_ref().map_or(Duration::ZERO, |silence| {
            crate::awake::counted(TICK, now.saturating_duration_since(silence.tick))
        });
        summary.silent_secs = state.silent(awake, now).map(|silent| silent.as_secs());
        // Before its first event, a model has been idle for as long as it was silent.
        summary.idle_secs = match state.last_event {
            Some(at) => at.elapsed().as_secs(),
            None => summary.silent_secs.unwrap_or(0),
        };
        summary.slept_secs = Some(self.slept.borrow().as_secs()).filter(|&secs| secs > 0);
        summary.sleep_count = summary.slept_secs.map(|_| self.sleep_count.0);
        summary
    }

    #[cfg(test)]
    pub(super) fn snapshot(&self) -> Activity {
        self.state.borrow().summary.clone()
    }

    /// Follows the run without holding up its result or reporting after it ends. It reports from
    /// the model's first event on or, in a limited run still without one, its silence so far.
    pub(crate) async fn during<T>(
        &self,
        run: impl Future<Output = T>,
        mut send: impl FnMut(Activity),
    ) -> T {
        let mut changes = self.state.subscribe();
        let mut sleeps = self.slept.subscribe();
        let follow = async {
            // The time asleep that was sent. It doesn't wait for an event, nor for the interval.
            let mut told = Duration::ZERO;
            let mut silent = false;
            loop {
                let (events, limited) = {
                    let state = changes.borrow_and_update();
                    (state.last_event.is_some(), state.silence.is_some())
                };
                // What is sent first after a sleep says it, as the boss takes a report without
                // it for the peer's word that it didn't sleep. Only a limited run is looked at
                // often enough between its reports.
                if limited {
                    self.look();
                }
                let slept = *sleeps.borrow_and_update();
                if events || silent || slept != told {
                    told = slept;
                    send(self.summary());
                }
                let sent = Instant::now();
                let more = async {
                    if events {
                        sleep_until(sent + REPORT_INTERVAL).await;
                    }
                    if events || limited {
                        if let Ok(changed) = timeout_at(sent + HEARTBEAT, changes.changed()).await {
                            changed.expect("reporter is still here");
                            false
                        } else {
                            self.summary().silent_secs.is_some()
                        }
                    } else {
                        changes.changed().await.expect("reporter is still here");
                        false
                    }
                };
                silent = tokio::select! {
                    slept = sleeps.changed() => {
                        slept.expect("reporter is still here");
                        false
                    }
                    silent = more => silent,
                };
            }
        };
        tokio::select! {
            biased;
            result = run => result,
            _ = follow => unreachable!("activity reporting runs until the model ends"),
        }
    }

    /// [`Self::during`] for a step's attempt, which ends with [`ModelSilent`] once its model
    /// was silent for [`SILENCE_LIMIT`]: from its last event, or from [`TOOL_MARGIN`] past the
    /// longest timeout of the tool calls in flight. No silence counts while a call without a
    /// timeout runs, or while the machine sleeps. After a sleep, a session that can be probed
    /// ([`Self::probed_by`]) and doesn't answer ends the run too. The run is dropped then, and
    /// its session gets [`STOP_WAIT`] to stop before this returns.
    pub(crate) async fn during_limited<T>(
        &self,
        run: impl Future<Output = Result<T>>,
        send: impl FnMut(Activity),
    ) -> Result<T> {
        self.quietly(|state| {
            let now = Instant::now();
            state.silence = (!self.eventless).then_some(Silence {
                tick: now,
                counted: Duration::ZERO,
            });
            // What an attempt that starts over had in flight went with its session.
            state.calls.clear();
            for check in &mut state.summary.checks {
                if check.status == ActivityCheckStatus::Running {
                    check.status = ActivityCheckStatus::NoResult;
                }
            }
            state.last_event = state.last_event.map(|_| now);
        });
        // Nobody may have looked since the reporter was made or its last run ended.
        *self.clocks.lock().unwrap() = Clocks::start();
        // Dropped once its session stopped answering, the run stops it.
        let run = Box::pin(self.during(run, send));
        let ran = tokio::select! {
            biased;
            ran = run => Ok(ran),
            why = self.stalled() => Err(why),
        };
        self.quietly(|state| state.silence = None);
        let why = match ran {
            Ok(ran) => return ran,
            Err(why) => why,
        };
        self.stopped().await;
        Err(why.into())
    }

    /// Waits until the run was silent for [`SILENCE_LIMIT`], or its session didn't answer after
    /// the machine slept. A silence that reached its limit waits for a probe going on, so a
    /// sleep never ends a run by itself.
    async fn stalled(&self) -> ModelSilent {
        let mut known = *self.slept.borrow();
        let mut probing: Option<(Instant, Answer)> = None;
        loop {
            let counted = self
                .state
                .borrow()
                .silence
                .as_ref()
                .map_or(Duration::ZERO, |silence| silence.counted);
            let asked = match probing {
                Some(_) => TICK,
                None => TICK.min(SILENCE_LIMIT.saturating_sub(counted)),
            };
            let answer = async {
                match &mut probing {
                    Some((_, answer)) => answer.await,
                    None => std::future::pending().await,
                }
            };
            let answered = tokio::select! {
                biased;
                () = tokio::time::sleep(asked) => None,
                answered = answer => Some(answered),
            };
            if let Some(answered) = answered {
                let since = probing.take().map(|(since, _)| since);
                // An event that came meanwhile answers as well.
                if !answered && self.state.borrow().last_event <= since {
                    return ModelSilent::Asleep;
                }
                continue;
            }
            self.look();
            let slept = *self.slept.borrow();
            if slept != known {
                known = slept;
                // It is reported before the probe's result.
                tokio::task::yield_now().await;
                // A new sleep's probe takes the place of the one it interrupted.
                let probe = self.probe.lock().unwrap();
                probing = probe.as_ref().map(|ask| (Instant::now(), ask()));
            }
            let mut over = false;
            self.quietly(|state| over = state.tick(asked, Instant::now()));
            if over && probing.is_none() {
                return ModelSilent::Limit;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn activity_updates_coalesce_at_15_seconds_and_heartbeat_at_two_minutes() {
        let activity = ActivityReporter::default();
        let start = Instant::now();
        let mut sent = Vec::new();
        activity
            .during(
                async {
                    activity.record(None, |summary| summary.tool_calls += 1);
                    sleep_until(start + Duration::from_secs(2)).await;
                    activity.record(None, |summary| summary.tool_calls += 1);
                    sleep_until(start + Duration::from_secs(4)).await;
                    activity.record(None, |summary| summary.tool_calls += 1);
                    sleep_until(start + Duration::from_secs(140)).await;
                },
                |summary| {
                    sent.push((
                        start.elapsed().as_secs(),
                        summary.tool_calls,
                        summary.idle_secs,
                    ));
                },
            )
            .await;
        assert_eq!(sent, [(0, 1, 0), (15, 3, 11), (135, 3, 131)]);
    }

    const MINUTE: Duration = Duration::from_secs(60);
    const HOUR: Duration = Duration::from_secs(60 * 60);

    /// How a limited run went.
    struct Limited {
        /// Why it was ended, or none if it ended by itself.
        ended: Option<String>,
        took: Duration,
        /// Each report's time, `idle_secs` and `silent_secs`.
        sent: Vec<(u64, u64, Option<u64>)>,
    }

    impl Limited {
        /// Whether it was ended `at`, give or take the tick a change came in.
        fn cut_at(&self, at: Duration) -> bool {
            self.ended.is_some() && self.took.abs_diff(at) <= crate::awake::TICK
        }
    }

    async fn limited(activity: &ActivityReporter, run: impl Future<Output = ()>) -> Limited {
        let start = Instant::now();
        let mut sent = Vec::new();
        let ran = activity
            .during_limited(
                async {
                    activity.record(None, |_| {});
                    run.await;
                    Ok(())
                },
                |summary| {
                    sent.push((
                        start.elapsed().as_secs(),
                        summary.idle_secs,
                        summary.silent_secs,
                    ));
                },
            )
            .await;
        Limited {
            ended: ran.err().map(|error| {
                assert!(error.is::<ModelSilent>(), "{error:#}");
                format!("{error:#}")
            }),
            took: start.elapsed(),
            sent,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_model_with_no_tool_call_is_ended_after_25_minutes() {
        let activity = ActivityReporter::default();
        let run = limited(&activity, std::future::pending()).await;
        assert_eq!(
            run.ended.as_deref(),
            Some("no activity for 25 min: the model session stopped answering")
        );
        assert_eq!(run.took, 25 * MINUTE);
        // With no call in flight, all the time since the last event is silence.
        assert!(run.sent.len() > 10, "{:?}", run.sent);
        for (at, idle, silent) in run.sent {
            assert_eq!((idle, silent), (at, Some(at)));
        }
    }

    /// #4360: a model that freezes before its first event has its silence reported too, well
    /// before its attempt ends. A run whose provider reports no events says nothing.
    #[tokio::test(start_paused = true)]
    async fn a_model_silent_from_its_start_reports_its_silence_before_its_attempt_ends() {
        let activity = ActivityReporter::default();
        let start = Instant::now();
        let mut sent = Vec::new();
        let frozen = std::future::pending::<Result<()>>();
        let send = |summary: Activity| {
            let at = start.elapsed().as_secs();
            sent.push((at, summary.idle_secs, summary.silent_secs));
        };
        let error = activity.during_limited(frozen, send).await.unwrap_err();
        assert!(error.is::<ModelSilent>(), "{error:#}");
        assert_eq!(start.elapsed(), 25 * MINUTE);
        let every: Vec<_> = (1..=12)
            .map(|n| n * HEARTBEAT.as_secs())
            .map(|at| (at, at, Some(at)))
            .collect();
        assert_eq!(sent, every);

        let eventless = ActivityReporter::default().without_events();
        let run = async {
            tokio::time::sleep(HOUR).await;
            Ok(())
        };
        let said = |summary| panic!("{summary:?}");
        eventless.during_limited(run, said).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn an_event_resets_the_silence_and_the_machines_sleep_isnt_silence() {
        let activity = ActivityReporter::default();
        let run = limited(&activity, async {
            tokio::time::sleep(20 * MINUTE).await;
            activity.record(None, |_| {});
            std::future::pending().await
        })
        .await;
        assert!(run.cut_at(45 * MINUTE), "{:?}", run.took);
        assert_eq!(
            run.sent.last().unwrap().1,
            run.sent.last().unwrap().2.unwrap()
        );

        let run = limited(&activity, async {
            tokio::time::sleep(5 * MINUTE).await;
            tokio::time::advance(7 * HOUR).await;
            std::future::pending().await
        })
        .await;
        assert!(run.cut_at(7 * HOUR + 25 * MINUTE), "{:?}", run.took);
    }

    #[tokio::test(start_paused = true)]
    async fn a_run_check_is_cut_short_only_25_minutes_past_its_timeout_and_margin() {
        let activity = ActivityReporter::default();
        let run = limited(&activity, async {
            activity.call_started("check", CallTimeout::Check(None));
            tokio::time::sleep(29 * MINUTE).await;
            activity.call_ended("check");
        })
        .await;
        assert_eq!((run.ended, run.took), (None, 29 * MINUTE));
        assert!(run.sent.iter().all(|sent| sent.2.is_none()));

        // Its 30 minutes and the 20 of the margin, then the limit.
        let run = limited(&activity, async {
            activity.call_started("check", CallTimeout::Check(None));
            std::future::pending().await
        })
        .await;
        assert!(run.cut_at(75 * MINUTE), "{:?}", run.took);
        for (at, idle, silent) in run.sent {
            assert_eq!((idle, silent), (at, at.checked_sub(50 * 60)));
        }
        activity.calls_ended();

        // Of several calls, the one that may take longest counts, whichever started last.
        let run = limited(&activity, async {
            activity.call_started("short", CallTimeout::Within(5 * MINUTE));
            tokio::time::sleep(10 * MINUTE).await;
            activity.call_started("check", CallTimeout::Check(None));
            activity.call_started("shorter", CallTimeout::Within(MINUTE));
            std::future::pending().await
        })
        .await;
        assert!(run.cut_at(85 * MINUTE), "{:?}", run.took);
    }

    #[tokio::test(start_paused = true)]
    async fn a_run_checks_wait_for_a_slot_isnt_part_of_its_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("task.phase");
        let activity = ActivityReporter::default();
        let run = limited(&activity, async {
            activity.call_started("check", CallTimeout::Check(Some(file.clone())));
            for (phase, time) in [
                ("1 wait", 3 * HOUR),
                ("2 run", 29 * MINUTE),
                ("3 wait", 2 * HOUR),
            ] {
                std::fs::write(&file, phase).unwrap();
                tokio::time::sleep(time).await;
            }
            std::fs::write(&file, "4 run").unwrap();
            std::future::pending().await
        })
        .await;
        let ran = 5 * HOUR + 29 * MINUTE;
        assert!(run.cut_at(ran + 75 * MINUTE), "{:?}", run.took);
    }

    #[tokio::test(start_paused = true)]
    async fn a_tool_call_without_a_timeout_is_never_cut_short_for_silence() {
        let activity = ActivityReporter::default();
        let run = limited(&activity, async {
            activity.call_started("build", CallTimeout::Unlimited);
            activity.call_started("search", CallTimeout::Within(MINUTE));
            tokio::time::sleep(10 * HOUR).await;
            activity.calls_ended();
            activity.record(None, |_| {});
            std::future::pending().await
        })
        .await;
        assert!(run.cut_at(10 * HOUR + 25 * MINUTE), "{:?}", run.took);
        let ten = 10 * HOUR.as_secs();
        assert!(
            run.sent
                .iter()
                .all(|&(at, _, silent)| at >= ten || silent.is_none())
        );

        // After missed events, such a call may be running until the model goes on.
        let run = limited(&activity, async {
            activity.missed_events();
            tokio::time::sleep(10 * HOUR).await;
        })
        .await;
        assert_eq!((run.ended, run.took), (None, 10 * HOUR));
    }

    /// Hands the reporter what stops the session when its run is dropped, as a backend does.
    struct Stops<'a>(&'a ActivityReporter, Option<JoinHandle<()>>);

    impl Drop for Stops<'_> {
        fn drop(&mut self) {
            self.0.stopping(self.1.take().unwrap());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_session_gets_45_seconds_to_stop_before_its_attempt_ends() {
        for (stop, waited) in [(5, 5), (24 * 60 * 60, 45)] {
            let activity = ActivityReporter::default();
            let run = limited(&activity, async {
                let stop = 25 * MINUTE + Duration::from_secs(stop);
                let _stops = Stops(&activity, Some(tokio::spawn(tokio::time::sleep(stop))));
                std::future::pending().await
            })
            .await;
            assert!(run.ended.is_some());
            assert_eq!(run.took, 25 * MINUTE + Duration::from_secs(waited));
        }
    }

    /// The machine sleeps for `time`: only the wall clock shows it, or `both` clocks do.
    async fn machine_sleeps(both: bool, time: Duration) {
        if both {
            tokio::time::advance(time).await;
        } else {
            crate::awake::fake::sleep(time);
        }
    }

    /// Whether `secs` is `time`, give or take the tick the machine woke in from each of its
    /// `sleeps`.
    fn about(secs: Option<u64>, time: Duration, sleeps: u32) -> bool {
        secs.is_some_and(|secs| Duration::from_secs(secs).abs_diff(time) <= sleeps * TICK)
    }

    /// #4360: a sleep far longer than the silence limit ends no session that answers its probe.
    /// One that doesn't answer ends, and its attempt starts over once without using a try.
    #[tokio::test(start_paused = true)]
    async fn after_a_sleep_a_session_that_answers_goes_on_and_one_that_doesnt_starts_over_once() {
        for both in [false, true] {
            let (answering, frozen) = (ActivityReporter::default(), ActivityReporter::default());
            let goes_on = limited(&answering, async {
                let _probed = answering.probed_by(|| async {
                    tokio::time::sleep(Duration::from_secs(20)).await;
                    true
                });
                tokio::time::sleep(5 * MINUTE).await;
                // The machine is awake again: the run has 20 min of its silence left.
                tokio::time::sleep(15 * MINUTE).await;
            });
            let stops = limited(&frozen, async {
                let _probed = frozen.probed_by(|| async {
                    let never = std::future::pending::<()>();
                    crate::awake::timeout(PROBE_LIMIT, never).await.is_some()
                });
                std::future::pending().await
            });
            let sleeps = async {
                tokio::time::sleep(MINUTE + Duration::from_secs(5)).await;
                machine_sleeps(both, 40 * HOUR).await;
            };
            let (goes_on, stops, ()) = tokio::join!(goes_on, stops, sleeps);
            assert_eq!(goes_on.ended, None, "both clocks: {both}");
            assert_eq!(
                stops.ended.as_deref(),
                Some("the machine slept and the model session didn't answer")
            );
            let asleep = if both { 40 * HOUR } else { Duration::ZERO };
            let ended = asleep + MINUTE + PROBE_LIMIT;
            assert!(
                stops.took.abs_diff(ended) <= 2 * crate::awake::TICK,
                "{:?}",
                stops.took
            );

            assert!(!frozen.starts_over(&ModelSilent::Limit.into()));
            assert!(frozen.starts_over(&ModelSilent::Asleep.into()));
            // A second freeze of the attempt uses a try, whichever finds it.
            let later = frozen.going_on(AttemptLog::new(None, Some(1)));
            for reporter in [&frozen, &later] {
                assert!(!reporter.starts_over(&ModelSilent::Asleep.into()));
                assert!(!reporter.starts_over(&ModelSilent::Limit.into()));
            }
        }
    }

    /// #4360: neither awake time nor a small correction of the wall clock probes a session.
    #[tokio::test(start_paused = true)]
    async fn without_a_sleep_no_session_is_probed() {
        let activity = ActivityReporter::default();
        let asked = Arc::new(Mutex::new(0));
        let run = limited(&activity, async {
            let asked = asked.clone();
            let _probed = activity.probed_by(move || {
                *asked.lock().unwrap() += 1;
                async { false }
            });
            for _ in 0..12 {
                tokio::time::sleep(10 * MINUTE).await;
                crate::awake::fake::sleep(Duration::from_secs(10));
                activity.record(None, |_| {});
            }
        })
        .await;
        assert_eq!((run.ended, run.took), (None, 2 * HOUR));
        assert_eq!(*asked.lock().unwrap(), 0);
        assert_eq!(activity.summary().slept_secs, None);
    }

    /// #4360: an attempt's sleeps add up in its reports, each sent before its probe's result
    /// even when the provider sends no events, and its other runs keep the total.
    #[tokio::test(start_paused = true)]
    async fn time_asleep_adds_up_is_sent_before_the_probes_result_and_is_kept_on_a_start_over() {
        #[derive(Debug, PartialEq)]
        enum Seen {
            Slept(Option<u64>),
            Answered(bool),
        }
        for both in [false, true] {
            let activity = ActivityReporter::default().without_events();
            let seen = Arc::new(Mutex::new(Vec::new()));
            let send = |activity: Activity| {
                seen.lock().unwrap().push(Seen::Slept(activity.slept_secs));
            };
            let run = async {
                let seen = seen.clone();
                let _probed = activity.probed_by(move || {
                    let seen = seen.clone();
                    async move {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        let mut seen = seen.lock().unwrap();
                        let first = !seen.iter().any(|seen| matches!(seen, Seen::Answered(_)));
                        seen.push(Seen::Answered(first));
                        first
                    }
                });
                for hours in [7, 2] {
                    tokio::time::sleep(5 * MINUTE).await;
                    machine_sleeps(both, hours * HOUR).await;
                }
                std::future::pending::<Result<()>>().await
            };
            let error = activity.during_limited(run, send).await.unwrap_err();
            assert!(activity.starts_over(&error), "{error:#}");
            {
                let seen = seen.lock().unwrap();
                let [
                    Seen::Slept(first),
                    Seen::Answered(true),
                    Seen::Slept(second),
                    Seen::Answered(false),
                ] = seen[..]
                else {
                    panic!("both clocks: {both}: {seen:?}");
                };
                assert!(about(first, 7 * HOUR, 1), "{first:?}");
                assert!(about(second, 9 * HOUR, 2), "{second:?}");
            }

            let run = async {
                tokio::time::sleep(5 * MINUTE).await;
                machine_sleeps(both, HOUR).await;
                tokio::time::sleep(MINUTE).await;
                Ok(())
            };
            activity.during_limited(run, |_| {}).await.unwrap();
            let next = activity.going_on(AttemptLog::new(None, Some(1)));
            for reporter in [&activity, &next] {
                let slept = reporter.summary().slept_secs;
                assert!(about(slept, 10 * HOUR, 3), "both clocks: {both}: {slept:?}");
            }
        }
    }

    /// #4360: the first report after a sleep says how long it was, whether the model's event or
    /// its silence is what is reported, and its session is still probed, once.
    #[tokio::test(start_paused = true)]
    async fn the_first_report_after_a_sleep_says_it_and_the_session_is_still_probed() {
        for (both, event) in [(false, false), (false, true), (true, false), (true, true)] {
            let activity = ActivityReporter::default();
            let probes = Arc::new(Mutex::new(0));
            let woke = Mutex::new(None);
            let run = async {
                let asked = probes.clone();
                let _probed = activity.probed_by(move || {
                    *asked.lock().unwrap() += 1;
                    async { true }
                });
                activity.record(None, |_| {});
                // A second before its silence is reported.
                tokio::time::sleep(HEARTBEAT - Duration::from_secs(1)).await;
                *woke.lock().unwrap() = Some(Vec::new());
                machine_sleeps(both, HOUR).await;
                if event {
                    activity.record(None, |_| {});
                }
                tokio::time::sleep(MINUTE).await;
                Ok(())
            };
            let send = |activity: Activity| {
                if let Some(sent) = woke.lock().unwrap().as_mut() {
                    sent.push(activity.slept_secs);
                }
            };
            activity.during_limited(run, send).await.unwrap();
            let sent = woke.lock().unwrap().take().unwrap();
            let case = format!("both clocks: {both}, an event: {event}: {sent:?}");
            assert!(!sent.is_empty(), "{case}");
            assert!(sent.iter().all(|&slept| about(slept, HOUR, 1)), "{case}");
            assert_eq!(*probes.lock().unwrap(), 1, "{case}");
        }
    }

    /// #4360: the total an attempt slept keeps the name of its count in the attempt's next run,
    /// and a total that starts from zero has another.
    #[test]
    fn a_total_slept_names_its_count_and_one_from_zero_another() {
        let activity = ActivityReporter::default();
        assert_eq!(activity.summary().sleep_count, None);
        activity.add_sleep(MINUTE);
        let count = activity.summary().sleep_count;
        assert!(count.is_some());
        let next = activity.going_on(AttemptLog::new(None, Some(1)));
        assert_eq!(next.without_events().summary().sleep_count, count);
        let anew = ActivityReporter::default();
        anew.add_sleep(MINUTE);
        assert_ne!(anew.summary().sleep_count, count);
    }

    #[test]
    fn a_long_note_is_cut_after_a_word_with_an_ellipsis() {
        let activity = ActivityReporter::default();
        let note = |message: &str| {
            activity.record(Some(message), |_| {});
            activity.snapshot().note.unwrap()
        };
        let cut = note(&format!("{}even after verifying it", "word ".repeat(27)));
        assert!(cut.ends_with(" word even…"), "{cut}");
        assert!(cut.chars().count() <= NOTE_CHARS, "{cut}");
        let unbroken = note(&"x".repeat(200));
        assert_eq!(unbroken, format!("{}…", "x".repeat(NOTE_CHARS - 1)));
        assert_eq!(note("Short and whole\nnot this line"), "Short and whole");
    }
}
