//! Follow-through: a lead session wakes on what it made (see [`develop::FollowThrough`]).
//!
//! A session follows the runs of the plans it ran (and the runs that resume them), and the
//! issues it filed and its runs are tracked on. The agent's own event flow tells it what
//! happens to them, with no polling: a step's progress (a pull request opened, CI failed or
//! passed, a maintenance round finished), a step that failed, timed out or was cancelled, a
//! run resumed on its own, a plan that ended, and an issue closed. Events are gathered for
//! [`develop::BATCH_MS`], then give the lead a turn of its own (at most
//! [`develop::MAX_WAKES_PER_HOUR`] an hour) with what happened as its message. They are kept
//! in the session's file, so a restart wakes the lead with them; the owner may pause it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::task::AbortHandle;

use super::{begin, find, not_found, now};
use crate::develop::{self, Ended, EventKind, Message, Session, Sessions};
use crate::plan::StepState;
use crate::retro::RoundKind;
use crate::tracker::TrackedRun;
use crate::ui::{ApiError, AppState, Shared, internal};

/// What the sessions follow (read from their files once) and the timers of their wakes.
#[derive(Default)]
pub(in crate::ui) struct Follow {
    index: Mutex<Option<Index>>,
    timers: Mutex<HashMap<String, AbortHandle>>,
    /// How long events are gathered, instead of [`develop::BATCH_MS`] (tests set a short
    /// one).
    pub(super) batch: OnceLock<Duration>,
}

/// The sessions following each run and issue, and the events each was told of.
#[derive(Default)]
struct Index {
    runs: HashMap<String, BTreeSet<String>>,
    /// By lowercase `owner/repo` and number.
    issues: HashMap<(String, u64), BTreeSet<String>>,
    seen: HashMap<String, HashSet<String>>,
}

impl Index {
    /// Takes in `session` as it is saved now: what it follows and was told of.
    fn put(&mut self, session: &Session) {
        self.remove(&session.id);
        for run in &session.follow.runs {
            self.runs
                .entry(run.run.clone())
                .or_default()
                .insert(session.id.clone());
        }
        for issue in &session.follow.issues {
            self.issues
                .entry((issue.repo.to_ascii_lowercase(), issue.number))
                .or_default()
                .insert(session.id.clone());
        }
        if !session.follow.seen.is_empty() {
            let seen = session.follow.seen.iter().cloned().collect();
            self.seen.insert(session.id.clone(), seen);
        }
    }

    fn remove(&mut self, id: &str) {
        for sessions in self.runs.values_mut().chain(self.issues.values_mut()) {
            sessions.remove(id);
        }
        self.runs.retain(|_, sessions| !sessions.is_empty());
        self.issues.retain(|_, sessions| !sessions.is_empty());
        self.seen.remove(id);
    }

    fn of_run(&self, run: &str) -> Vec<String> {
        self.runs
            .get(run)
            .map(|sessions| sessions.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn of_issue(&self, repo: &str, number: u64) -> Vec<String> {
        self.issues
            .get(&(repo.to_ascii_lowercase(), number))
            .map(|sessions| sessions.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn saw(&self, session: &str, key: &str) -> bool {
        self.seen
            .get(session)
            .is_some_and(|keys| keys.contains(key))
    }
}

impl Follow {
    fn batch_ms(&self) -> u64 {
        self.batch.get().map_or(develop::BATCH_MS, |batch| {
            u64::try_from(batch.as_millis()).unwrap_or(u64::MAX)
        })
    }

    fn timers(&self) -> MutexGuard<'_, HashMap<String, AbortHandle>> {
        self.timers.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn stop_timer(&self, session: &str) {
        if let Some(timer) = self.timers().remove(session) {
            timer.abort();
        }
    }

    /// Stops every wake's timer, as the agent stopping does.
    #[cfg(test)]
    pub(super) fn stop(&self) {
        for (_, timer) in self.timers().drain() {
            timer.abort();
        }
    }
}

/// Runs `f` on the index, reading it from the sessions' files the first time.
fn index<R>(s: &Shared, f: impl FnOnce(&mut Index) -> R) -> R {
    let mut guard = s
        .develop
        .follow
        .index
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let loaded = guard.get_or_insert_with(|| {
        let mut read = Index::default();
        for session in Sessions::of(&s.info.profile).list().unwrap_or_default() {
            read.put(&session);
        }
        read
    });
    f(loaded)
}

/// Changes session `id` with `change`, and keeps the index up to date; none if there is no
/// such session, or it couldn't be saved (which the feed says).
fn update<T>(s: &Shared, id: &str, change: impl FnOnce(&mut Session) -> T) -> Option<(Session, T)> {
    match Sessions::of(&s.info.profile).update(id, |session| Ok(change(session))) {
        Ok(Some((session, value))) => {
            index(s, |index| index.put(&session));
            Some((session, value))
        }
        Ok(None) => {
            index(s, |index| index.remove(id));
            None
        }
        Err(e) => {
            s.system(
                "warn",
                format!("A lead session's follow-through wasn't saved: {e:#}"),
            );
            None
        }
    }
}

/// Session `session` follows run `run` of plan `plan`, which it ran (before the run starts,
/// so it misses nothing).
pub(in crate::ui) fn follow_run(s: &Shared, session: &str, plan: u64, run: &str) {
    update(s, session, |session| session.follow.follow_run(plan, run));
}

/// Session `session` follows issue `number` of `repo`, which it filed.
pub(super) fn follow_issue(s: &Shared, session: &str, repo: &str, number: u64) {
    update(s, session, |session| {
        session.follow.follow_issue(repo, number)
    });
}

/// Run `run` of plan `plan` resumes run `earlier` (on its own, when `automatic` says why):
/// the sessions following `earlier` follow it too, and are told of a resume on its own.
pub(in crate::ui) fn follow_resumed(
    s: &AppState,
    earlier: &str,
    plan: u64,
    run: &str,
    automatic: Option<&str>,
) {
    let sessions = index(s, |index| index.of_run(earlier));
    if sessions.is_empty() {
        return;
    }
    for id in &sessions {
        update(s, id, |session| session.follow.follow_run(plan, run));
    }
    if let Some(why) = automatic {
        let text = format!(
            "Run {earlier} stopped and resumed on its own as plan {plan} (run {run}): {why}"
        );
        let key = format!("resumed:{run}");
        happened(s, &sessions, EventKind::AutoResumed, &text, Some(key));
    }
}

/// Step `step` of plan `plan` (run `run`) is in `state` now: the sessions following the run
/// are told what it means.
pub(in crate::ui) fn step_changed(
    s: &AppState,
    run: &str,
    plan: u64,
    step: &str,
    state: &StepState,
) {
    let events = step_events(plan, step, state);
    if events.is_empty() {
        return;
    }
    let sessions = index(s, |index| index.of_run(run));
    for (kind, text, key) in events {
        happened(s, &sessions, kind, &text, key);
    }
}

/// An event's kind, its text, and the key it is told once by (if it may come again).
type StepEvent = (EventKind, String, Option<String>);

/// What step `step` of plan `plan` being in `state` tells the sessions following its run.
fn step_events(plan: u64, step: &str, state: &StepState) -> Vec<StepEvent> {
    let at = format!("Plan {plan}, step {step}");
    match state {
        StepState::Running {
            progress: Some(progress),
            ..
        } => {
            let mut events = Vec::new();
            let pull = progress.pull.as_ref().map_or_else(
                || "its pull request".to_owned(),
                |pull| format!("pull request #{}", pull.number),
            );
            if let Some(opened) = &progress.pull {
                events.push((
                    EventKind::PullOpened,
                    format!(
                        "{at} opened pull request #{} ({})",
                        opened.number, opened.url
                    ),
                    Some(format!("pull:{}", opened.url)),
                ));
            }
            if let Some(round) = &progress.pull_round {
                let did = if round.pushed {
                    "pushed a change"
                } else {
                    "left the work for a person"
                };
                let (kind, text) = match round.kind {
                    RoundKind::Ci => {
                        let checks = if round.failing_checks.is_empty() {
                            String::new()
                        } else {
                            format!(" ({})", round.failing_checks.join(", "))
                        };
                        (
                            EventKind::CiFailed,
                            format!("{at}: CI failed on {pull}{checks}; the step {did}"),
                        )
                    }
                    RoundKind::Conflict | RoundKind::Review | RoundKind::Other => {
                        let what = match round.kind {
                            RoundKind::Conflict => " (merging the base branch, which conflicted)",
                            RoundKind::Review => " (addressing review comments)",
                            _ => "",
                        };
                        (
                            EventKind::RoundFinished,
                            format!("{at}: a maintenance round on {pull}{what} finished; it {did}"),
                        )
                    }
                };
                events.push((kind, text, None));
            }
            if let Some(ready) = &progress.ready_pull_request {
                let head: String = ready.head.chars().take(12).collect();
                events.push((
                    EventKind::CiPassed,
                    format!(
                        "{at}: pull request #{} passed its checks and is ready to merge (head \
                         {head})",
                        ready.number
                    ),
                    Some(format!("ready:{}:{}", ready.url, ready.head)),
                ));
            }
            events
        }
        StepState::Failed {
            error,
            machine_stop,
            ..
        } => {
            let out_of_time = [Some(error.as_str()), machine_stop.as_deref()]
                .into_iter()
                .flatten()
                .any(timed_out);
            let (kind, ended) = if out_of_time {
                (EventKind::StepTimedOut, "timed out")
            } else {
                (EventKind::StepFailed, "failed")
            };
            vec![(kind, format!("{at} {ended}: {error}"), None)]
        }
        StepState::Cancelled { by, .. } => vec![(
            EventKind::StepCancelled,
            format!("{at} was cancelled by {by}"),
            None,
        )],
        _ => Vec::new(),
    }
}

/// Whether a step's error says it ran out of time.
fn timed_out(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    ["timed out", "timeout", "ran out of time"]
        .iter()
        .any(|words| text.contains(words))
}

/// Run `run` of plan `plan` ended (`verdict`, in plain words): the sessions following it are
/// told, and follow the issue it is `tracked` on.
pub(in crate::ui) fn plan_ended(
    s: &AppState,
    run: &str,
    plan: u64,
    verdict: &str,
    tracked: Option<&TrackedRun>,
) {
    let sessions = index(s, |index| index.of_run(run));
    if sessions.is_empty() {
        return;
    }
    if let Some(tracked) = tracked
        && let Some(issue) = &tracked.issue
        && let Some(repo) = tracked.repo.clone().or_else(|| repo_of(&issue.url))
    {
        for id in &sessions {
            update(s, id, |session| {
                session.follow.follow_issue(&repo, issue.number)
            });
        }
    }
    let text = format!("Plan {plan} (run {run}) ended: {verdict}");
    let key = format!("done:{run}");
    happened(s, &sessions, EventKind::PlanDone, &text, Some(key));
}

/// The `owner/repo` of a GitHub issue's `url`.
fn repo_of(url: &str) -> Option<String> {
    let (_, address) = url.split_once("://")?;
    let (_, path) = address.split_once('/')?;
    let (repo, _) = path.rsplit_once("/issues/")?;
    (repo.split('/').count() == 2).then(|| repo.to_owned())
}

/// Issues `numbers` of `repo` are closed (`why`, in plain words after "closed"): the
/// sessions following one are told.
pub(in crate::ui) fn issues_closed(s: &AppState, repo: &str, numbers: &[u64], why: &str) {
    // A plan may wait for one of them.
    super::after::soon(s);
    for number in numbers {
        let sessions = index(s, |index| index.of_issue(repo, *number));
        if sessions.is_empty() {
            continue;
        }
        let text = format!("Issue {repo}#{number} is closed{why}");
        let key = format!("closed:{}#{number}", repo.to_ascii_lowercase());
        happened(s, &sessions, EventKind::IssueClosed, &text, Some(key));
    }
}

/// Tells `sessions` of an event (each once by its `key`, if it has one), and sets their
/// wakes.
pub(super) fn happened(
    s: &AppState,
    sessions: &[String],
    kind: EventKind,
    text: &str,
    key: Option<String>,
) {
    let batch = s.develop.follow.batch_ms();
    for id in sessions {
        if let Some(key) = &key
            && index(s, |index| index.saw(id, key))
        {
            continue;
        }
        let event = develop::Event::new(kind, text, now());
        let added = update(s, id, |session| {
            if session.follow.add(event, key.as_deref(), batch) {
                session.follow.wake_at()
            } else {
                None
            }
        });
        if let Some((_, Some(at))) = added {
            schedule(s, id, at);
            s.send(json!({ "type": "develop", "session": id }));
        }
    }
}

/// Wakes session `id`'s lead at `at_ms` (at once, if that is past), instead of when it was
/// to.
fn schedule(s: &AppState, id: &str, at_ms: u64) {
    let delay = Duration::from_millis(at_ms.saturating_sub(now()));
    let (shared, session) = (Arc::downgrade(s), id.to_owned());
    let timer = tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        if let Some(s) = shared.upgrade() {
            wake(&s, &session);
        }
    });
    let earlier = s
        .develop
        .follow
        .timers()
        .insert(id.to_owned(), timer.abort_handle());
    if let Some(earlier) = earlier {
        earlier.abort();
    }
}

/// What a wake found.
enum Woke {
    /// What happened is the lead's new message.
    Now,
    /// It isn't due before then.
    Later(u64),
    /// Nothing waits, or the lead waits for the owner's answer to its request (the turn
    /// that answer starts takes it up when it ends).
    Not,
    /// The session has no room for another turn: its follow-through is paused.
    Full,
}

/// Wakes session `id`'s lead with what happened, if it is due and the lead isn't answering
/// or waiting for the owner (the end of that turn takes it up, see [`after_turn`]).
fn wake(s: &AppState, id: &str) {
    if s.develop.turns().contains_key(id) {
        return;
    }
    let at = now();
    let woke = update(s, id, |session| {
        if session.waiting().is_some() {
            return Woke::Not;
        }
        match session.follow.wake_at() {
            None => Woke::Not,
            Some(due) if due > at => Woke::Later(due),
            Some(_) => {
                if session.wake(at) {
                    Woke::Now
                } else {
                    Woke::Full
                }
            }
        }
    });
    match woke {
        Some((_, Woke::Later(due))) => schedule(s, id, due),
        Some((session, Woke::Now)) => {
            s.send(json!({ "type": "develop", "session": id }));
            if let Err((_, Json(error))) = begin(s, id, None) {
                // The owner's own message started a turn meanwhile: it answers both.
                if s.develop.turns().contains_key(id) {
                    return;
                }
                let why = format!(
                    "The lead couldn't follow through on what happened: {}",
                    error["error"].as_str().unwrap_or("its turn didn't start")
                );
                let ended = Message::ended(Ended::Failed, &why, Vec::new(), now());
                update(s, id, |session| session.answer(ended));
                s.system("warn", format!("Lead session \"{}\": {why}", session.title));
                s.send(json!({ "type": "develop", "session": id }));
            }
        }
        Some((session, Woke::Full)) => {
            s.system(
                "warn",
                format!(
                    "Lead session \"{}\" keeps at most {} messages, so what happened to what it \
                     made can't wake its lead: its follow-through is paused. Start a new \
                     session to go on.",
                    session.title,
                    develop::MAX_MESSAGES
                ),
            );
            s.send(json!({ "type": "develop", "session": id }));
        }
        Some((_, Woke::Not)) | None => {}
    }
}

/// Session `id`'s turn ended (or didn't start): what happened meanwhile wakes its lead when
/// it is due.
pub(super) fn after_turn(s: &AppState, id: &str) {
    let at = Sessions::of(&s.info.profile)
        .get(id)
        .ok()
        .flatten()
        .and_then(|session| session.follow.wake_at());
    if let Some(at) = at {
        schedule(s, id, at);
    }
}

/// When the agent starts: reads what the sessions follow, and sets the wakes they were
/// waiting for when it stopped.
pub(in crate::ui) fn resume(s: &AppState) {
    let sessions = Sessions::of(&s.info.profile).list().unwrap_or_default();
    index(s, |index| {
        for session in &sessions {
            index.put(session);
        }
    });
    for session in &sessions {
        if let Some(at) = session.follow.wake_at() {
            schedule(s, &session.id, at);
        }
    }
}

/// Session `id` was deleted: it follows nothing, and won't wake.
pub(super) fn forget(s: &Shared, id: &str) {
    s.develop.follow.stop_timer(id);
    index(s, |index| index.remove(id));
}

/// Session `session` is back at hand (restored, or its deletion undone): it follows what it
/// did, and what waited wakes its lead when it is due.
pub(super) fn restored(s: &AppState, session: &Session) {
    index(s, |index| index.put(session));
    if let Some(at) = session.follow.wake_at() {
        schedule(s, &session.id, at);
    }
}

/// What the page shows of a session's follow-through: whether it is paused, how many plans
/// and issues it follows, how many events wait and when they wake its lead (`held`: later
/// than they are due, for the hourly limit).
pub(super) fn view(session: &Session) -> Value {
    let follow = &session.follow;
    let plans: BTreeSet<u64> = follow.runs.iter().map(|run| run.plan).collect();
    let wake_ms = follow.wake_at();
    json!({
        "paused": follow.paused,
        "plans": plans.len(),
        "issues": follow.issues.len(),
        "pending": follow.pending.len() + follow.left_out as usize,
        "wake_ms": wake_ms,
        "held": wake_ms.is_some_and(|at| follow.due_ms.is_some_and(|due| at > due)),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::ui) struct FollowBody {
    pub(super) paused: bool,
}

/// `POST /api/develop/sessions/{id}/follow`: pauses the session's follow-through (`paused`:
/// what waits is dropped, and nothing wakes its lead) or takes it up again.
pub(in crate::ui) async fn set_follow(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<FollowBody>,
) -> Result<Json<Value>, ApiError> {
    find(&s, &id)?;
    let session = Sessions::of(&s.info.profile)
        .update(&id, |session| {
            session.follow.pause(body.paused);
            Ok(())
        })
        .map_err(internal)?
        .ok_or_else(not_found)?
        .0;
    if body.paused {
        s.develop.follow.stop_timer(&id);
    }
    s.send(json!({ "type": "develop", "session": id }));
    Ok(Json(super::view(&s, &session)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_the_machine_stopped_for_time_is_told_as_timed_out() {
        let mut state = StepState::failed(Some("zed".to_owned()), "the task stopped".to_owned());
        if let StepState::Failed { machine_stop, .. } = &mut state {
            *machine_stop = Some("Timeout: the task ran 60 minutes".to_owned());
        }
        assert_eq!(
            step_events(5, "build", &state),
            [(
                EventKind::StepTimedOut,
                "Plan 5, step build timed out: the task stopped".to_owned(),
                None,
            )]
        );
        let failed = StepState::failed(None, "the model gave up".to_owned());
        assert_eq!(step_events(5, "build", &failed)[0].0, EventKind::StepFailed);
        assert_eq!(
            repo_of("https://github.com/acme/app/issues/50").as_deref(),
            Some("acme/app")
        );
        assert_eq!(repo_of("https://github.com/acme/issues/50"), None);
    }
}
