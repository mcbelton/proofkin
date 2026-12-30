//! Follow-through: a lead session wakes on what it made (see [`develop::FollowThrough`]).
//!
//! A session follows the runs of the plans it ran (and the runs that resume them), and the
//! issues it filed and its runs are tracked on. The agent's own event flow tells it what
//! happens to them, with no polling: a step's progress (a pull request opened, CI failed or
//! passed, a maintenance round finished), a step that failed, timed out or was cancelled, a
//! run resumed on its own, a plan that ended, and an issue closed. Events are gathered for
//! [`develop::BATCH_MS`], then give the lead a turn of its own (at most
//! [`develop::MAX_WAKES_PER_HOUR`] an hour) with what happened as its message. They are kept
//! in the session's file, so a restart wakes the lead with them; the owner may pause it. A
//! plan the lead asked to draft (see [`super::drafts`]) is kept with the session while it is
//! drafted, and its end wakes the lead at once ([`drafted`]).
//!
//! The session that keeps watch (#1814, see [`super::watch`]) is told the same of every run,
//! pull request and issue the boss tracks, whoever started it, and more: a step paused or
//! waiting for a person, a sign-off waiting, a check cancelled, conflicts, rounds run out, an
//! automatic resume coming, and the feed's warnings about peers, upgrades and capacity. Its
//! wakes count in its own turns a day: once they are spent it waits for the next day.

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
use crate::protocol::Waiting;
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

/// The sessions following each run and issue, the session keeping watch, and the events each
/// was told of.
#[derive(Default)]
struct Index {
    runs: HashMap<String, BTreeSet<String>>,
    /// By lowercase `owner/repo` and number.
    issues: HashMap<(String, u64), BTreeSet<String>>,
    seen: HashMap<String, HashSet<String>>,
    /// The session that keeps watch over everything the boss runs (#1814).
    watching: Option<String>,
}

impl Index {
    /// Takes in `session` as it is saved now: what it follows and was told of, and whether it
    /// keeps watch.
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
        if session.keeps_watch() {
            self.watching = Some(session.id.clone());
        }
    }

    fn remove(&mut self, id: &str) {
        for sessions in self.runs.values_mut().chain(self.issues.values_mut()) {
            sessions.remove(id);
        }
        self.runs.retain(|_, sessions| !sessions.is_empty());
        self.issues.retain(|_, sessions| !sessions.is_empty());
        self.seen.remove(id);
        if self.watching.as_deref() == Some(id) {
            self.watching = None;
        }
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
pub(super) fn update<T>(
    s: &Shared,
    id: &str,
    change: impl FnOnce(&mut Session) -> T,
) -> Option<(Session, T)> {
    let saved = Sessions::of(&s.info.profile).update(id, |session| Ok(change(session)));
    updated(s, id, saved)
}

fn updated<T>(
    s: &Shared,
    id: &str,
    saved: anyhow::Result<Option<(Session, T)>>,
) -> Option<(Session, T)> {
    match saved {
        Ok(Some((session, value))) => {
            if session.archived_ms.is_none() {
                index(s, |index| index.put(&session));
            } else {
                index(s, |index| index.remove(id));
            }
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

/// The session that keeps watch over everything the boss runs, if one does (#1814).
pub(super) fn watching(s: &Shared) -> Option<String> {
    index(s, |index| index.watching.clone())
}

/// Whether lead session `session` (none: no session asked) keeps watch, so that the run it
/// starts or resumes now carries that origin (see [`crate::runs::RunRecord::by_watch`]).
pub(in crate::ui) fn started_by_watch(s: &Shared, session: Option<&str>) -> bool {
    session.is_some_and(|id| watching(s).as_deref() == Some(id))
}

/// `sessions`, and the session keeping watch (once).
fn with_watching(s: &Shared, mut sessions: Vec<String>) -> Vec<String> {
    if let Some(watching) = watching(s)
        && !sessions.contains(&watching)
    {
        sessions.push(watching);
    }
    sessions
}

/// Session `session` follows run `run` of plan `plan`, which it ran (before the run starts,
/// so it misses nothing).
pub(in crate::ui) fn follow_run(s: &Shared, session: &str, plan: u64, run: &str) {
    let saved = Sessions::of(&s.info.profile).follow_run(session, plan, run);
    // A kept plan can start without a wake to refresh the open session's chips.
    if let Some((saved, ())) = updated(s, session, saved)
        && (saved.follow.paused || saved.archived_ms.is_some())
    {
        s.send(json!({ "type": "develop", "session": session }));
    }
}

/// Session `session` follows issue `number` of `repo`, which it filed.
pub(super) fn follow_issue(s: &Shared, session: &str, repo: &str, number: u64) {
    update(s, session, |session| session.filed_issue(repo, number));
}

/// Session `session`'s lead asked to draft a plan (`draft`): the session keeps it until it
/// ends (see [`drafted`]). Refused while the session's follow-through is paused (its end
/// couldn't wake the lead), when the lead drafts [`develop::MAX_DRAFTS`] plans already, or one
/// for the same issue.
pub(super) fn drafting(s: &Shared, session: &str, draft: develop::Drafting) -> anyhow::Result<()> {
    let kept = Sessions::of(&s.info.profile).update(session, |session| {
        let follow = &mut session.follow;
        if follow.paused {
            anyhow::bail!(
                "this session's follow-through is paused, so a draft couldn't wake you with its \
                 plan: tell the owner, who can resume it (Resume follow-through)"
            );
        }
        let same = draft.issue.as_ref().and_then(|issue| {
            follow
                .drafts
                .iter()
                .find(|d| d.issue.as_ref() == Some(issue))
        });
        if let Some(same) = same {
            anyhow::bail!(
                "a plan for {} is being drafted already (draft {}, started {} UTC): you'll wake \
                 with it when it ends",
                same.issue.as_deref().unwrap_or_default(),
                same.id,
                crate::runs::utc(same.started_ms / 1000)
            );
        }
        if follow.drafts.len() >= develop::MAX_DRAFTS {
            anyhow::bail!(
                "this session drafts {} plans already, the most it drafts at once: you'll wake \
                 with each when it ends; draft this one then",
                follow.drafts.len()
            );
        }
        follow.drafts.push(draft);
        Ok(())
    })?;
    let (session, ()) = kept.ok_or_else(|| anyhow::anyhow!("this turn's session is gone"))?;
    index(s, |index| index.put(&session));
    Ok(())
}

/// Draft `draft` of session `session` ended (`kind`: drafted or not, `text`: the plan and its
/// check's problems, or why): the session no longer keeps it, and its end wakes the lead at
/// once with what gathered before it (see [`develop::FollowThrough::add_now`]), told once.
/// Whether the lead is told (or was, by an earlier end of the same draft): none when the
/// session isn't at hand, false when its follow-through is paused, which keeps nothing.
pub(super) fn drafted(
    s: &AppState,
    session: &str,
    draft: &str,
    kind: EventKind,
    text: &str,
) -> Option<bool> {
    let key = format!("draft:{draft}");
    let event = develop::Event::new(kind, text, now());
    let (_, (told, wake)) = update(s, session, |session| {
        session.follow.drafts.retain(|d| d.id != draft);
        session.follow.add_now(event, Some(&key));
        (!session.follow.paused, session.follow.wake_at())
    })?;
    if let Some(at) = wake {
        schedule(s, session, at);
    }
    s.send(json!({ "type": "develop", "session": session }));
    Some(told)
}

/// Run `run` of plan `plan` resumes run `earlier` (on its own, when `automatic` says why):
/// the sessions following `earlier` follow it too, and they and the session keeping watch are
/// told of a resume on its own.
pub(in crate::ui) fn follow_resumed(
    s: &AppState,
    earlier: &str,
    plan: u64,
    run: &str,
    automatic: Option<&str>,
) {
    let sessions = index(s, |index| index.of_run(earlier));
    for id in &sessions {
        follow_run(s, id, plan, run);
    }
    if let Some(why) = automatic {
        let text = format!(
            "Run {earlier} stopped and resumed on its own as plan {plan} (run {run}): {why}"
        );
        let key = format!("resumed:{run}");
        let told = with_watching(s, sessions);
        happened(s, &told, EventKind::AutoResumed, &text, Some(key));
    }
}

/// Step `step` of plan `plan` (run `run`) is in `state` now: the sessions following the run
/// are told what it means, and the session keeping watch is told that and more (see
/// [`watch_events`]). The end of its review round releases the merge holds leads left for it,
/// and its own end forgets them (see [`super::holds::step_changed`]).
pub(in crate::ui) fn step_changed(
    s: &AppState,
    run: &str,
    plan: u64,
    step: &str,
    state: &StepState,
) {
    super::holds::step_changed(s, run, step, state);
    let (mut followers, watching) = index(s, |index| (index.of_run(run), index.watching.clone()));
    let events = step_events(plan, step, state);
    if let Some(watching) = &watching {
        followers.retain(|id| id != watching);
    }
    if !followers.is_empty() {
        for (kind, text, key) in &events {
            happened(s, &followers, *kind, text, key.clone());
        }
    }
    if let Some(watching) = watching {
        let signoff = matches!(state, StepState::Running { .. })
            .then(|| signoff_of(s, plan, step))
            .flatten();
        let mut told = events;
        told.extend(watch_events(run, plan, step, state, signoff.as_ref()));
        for (kind, text, key) in told {
            happened(s, std::slice::from_ref(&watching), kind, &text, key);
        }
    }
}

/// A sign-off step as the session keeping watch is told of it: whose it is, and what it
/// approves.
struct Signoff {
    owner: bool,
    title: String,
}

/// Step `step` of plan `plan`, if it is a sign-off.
fn signoff_of(s: &Shared, plan: u64, step: &str) -> Option<Signoff> {
    let tasks = s.tasks.lock().unwrap_or_else(|e| e.into_inner());
    let task = tasks
        .iter()
        .find(|t| t.plan == Some(plan) && t.step.as_deref() == Some(step))?;
    task.approval.then(|| Signoff {
        owner: task.owner_approval,
        title: crate::llm::title_of(&task.prompt),
    })
}

/// A short, steady key for `text`, to tell what it says once.
fn digest(text: &str) -> String {
    crate::evidence::sha256_hex(text.as_bytes())[..16].to_owned()
}

/// What the session keeping watch is told of step `step` of plan `plan` (run `run`) being in
/// `state`, besides what a session following the run is (see [`step_events`]): a sign-off
/// that waits (`signoff`: the step is one), a step that waits for a person, its pull
/// request's check cancelled, its conflicts or its rounds run out. Each is told once as it
/// says it.
fn watch_events(
    run: &str,
    plan: u64,
    step: &str,
    state: &StepState,
    signoff: Option<&Signoff>,
) -> Vec<StepEvent> {
    let at = format!("Plan {plan}, step {step}");
    match (state, signoff) {
        (StepState::Running { peer, progress }, Some(signoff)) => {
            let who = if signoff.owner {
                "the owner's".to_owned()
            } else {
                format!("{peer}'s")
            };
            let said = progress.as_ref().map(|p| p.text.as_str()).unwrap_or("");
            let key = format!("signoff:{run}:{step}:{}", digest(&format!("{peer}{said}")));
            vec![(
                EventKind::SignoffWaits,
                format!("{at} waits for {who} sign-off: {}", signoff.title),
                Some(key),
            )]
        }
        (StepState::WaitingForPeer { progress }, _)
            if progress.waiting == Some(Waiting::Signoff) =>
        {
            let key = format!("signoff:{run}:{step}:{}", digest(&progress.text));
            vec![(
                EventKind::SignoffWaits,
                format!(
                    "{at} waits for a sign-off: {}",
                    crate::runs::one_line(&progress.text)
                ),
                Some(key),
            )]
        }
        (
            StepState::Running {
                progress: Some(progress),
                ..
            },
            None,
        ) => {
            let said = crate::runs::one_line(&progress.text);
            // How a pull request step says a check was cancelled with no other run replacing
            // it (see `crate::pulls::CancelledCheck`).
            let kind = if said.contains("cancelled on `") {
                EventKind::CiCancelled
            } else if progress.waiting != Some(Waiting::Person) && !progress.retry {
                return Vec::new();
            } else if said.contains("rounds are used up") {
                EventKind::RoundsRanOut
            } else if said.to_ascii_lowercase().contains("conflict") {
                EventKind::Conflict
            } else {
                EventKind::PersonNeeded
            };
            let what = match kind {
                EventKind::CiCancelled => "a check of its pull request was cancelled",
                EventKind::RoundsRanOut => "its pull request's rounds ran out",
                EventKind::Conflict => "its pull request has conflicts",
                _ => "it waits for a person",
            };
            let key = format!("person:{run}:{step}:{}", digest(&said));
            vec![(kind, format!("{at}: {what}: {said}"), Some(key))]
        }
        _ => Vec::new(),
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
                    "pushed a change".to_owned()
                } else if let Some(refusal) = &round.push_failed {
                    let refusal = crate::runs::one_line(refusal);
                    format!("couldn't push its checked work: {refusal}")
                } else {
                    "left the work for a person".to_owned()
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
                    RoundKind::Conflict
                    | RoundKind::Update
                    | RoundKind::Review
                    | RoundKind::Other => {
                        let what = match round.kind {
                            RoundKind::Conflict => " (merging the base branch, which conflicted)",
                            RoundKind::Update => {
                                " (merging the base branch in, as the boss's merge queue asked)"
                            }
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
/// told, and follow the issue it is `tracked` on; so is the session keeping watch.
pub(in crate::ui) fn plan_ended(
    s: &AppState,
    run: &str,
    plan: u64,
    verdict: &str,
    tracked: Option<&TrackedRun>,
) {
    let sessions = index(s, |index| index.of_run(run));
    if let Some(tracked) = tracked.filter(|tracked| !tracked.in_boards())
        && let Some(issue) = &tracked.issue
        && let own = crate::tracker::own_host(&s.info.profile)
        && let Some(repo) =
            crate::tracker::repo_of_issue(&own, issue).or_else(|| tracked.repo.clone())
    {
        for id in &sessions {
            update(s, id, |session| {
                session.follow.follow_issue(&repo, issue.number)
            });
        }
    }
    let told = with_watching(s, sessions);
    if told.is_empty() {
        return;
    }
    let text = format!("Plan {plan} (run {run}) ended: {verdict}");
    let key = format!("done:{run}");
    happened(s, &told, EventKind::PlanDone, &text, Some(key));
}

/// The `owner/repo` of a GitHub issue's `url`.
pub(super) fn repo_of(url: &str) -> Option<String> {
    let (_, address) = url.split_once("://")?;
    let (_, path) = address.split_once('/')?;
    let (repo, _) = path.rsplit_once("/issues/")?;
    (repo.split('/').count() == 2).then(|| repo.to_owned())
}

/// Issues `numbers` of `repo` on `host` are closed (`why`, in plain words after "closed"): the
/// sessions following one are told, and so is the session keeping watch.
pub(in crate::ui) fn issues_closed(
    s: &AppState,
    host: &str,
    repo: &str,
    numbers: &[u64],
    why: &str,
) {
    // A plan may wait for one of them.
    super::after::soon(s);
    if numbers.is_empty() {
        return;
    }
    let repo = crate::tracker::repo_on(&crate::tracker::own_host(&s.info.profile), host, repo);
    for number in numbers {
        let sessions = with_watching(s, index(s, |index| index.of_issue(&repo, *number)));
        if sessions.is_empty() {
            continue;
        }
        let text = format!("Issue {repo}#{number} is closed{why}");
        let key = format!("closed:{}#{number}", repo.to_ascii_lowercase());
        happened(s, &sessions, EventKind::IssueClosed, &text, Some(key));
    }
}

/// Run `run` of plan `plan` was saved: if the boss resumes it on its own, the session keeping
/// watch is told when.
pub(in crate::ui) fn resume_coming(s: &AppState, run: &str, plan: u64) {
    let Some(watching) = watching(s) else {
        return;
    };
    let profile = s.profile_now();
    if profile.config.auto_resume_off || !crate::resume::automatic::pending(&profile, run) {
        return;
    }
    let lists = s.run_lists.now(&profile);
    let Some(coming) = lists.auto_resumes.iter().find(|r| r.run == run) else {
        return;
    };
    let text = format!(
        "Plan {plan} (run {run}) stopped, and the boss resumes it on its own at {} UTC (try {} \
         of {}): {}",
        crate::runs::utc(coming.due_unix),
        coming.try_number,
        coming.tries,
        crate::runs::one_line(&coming.reason)
    );
    let key = format!("coming:{run}");
    happened(s, &[watching], EventKind::ResumeComing, &text, Some(key));
}

/// What of run `run` of plan `plan` is paused now (`paused`): the session keeping watch is
/// told of each pause once.
pub(in crate::ui) fn pauses_changed(
    s: &AppState,
    run: &str,
    plan: u64,
    paused: &crate::plan::Paused,
) {
    let Some(watching) = watching(s) else {
        return;
    };
    let by = |by: &str| {
        if by == "you" {
            "the owner".to_owned()
        } else {
            by.to_owned()
        }
    };
    let pauses = paused
        .plan
        .iter()
        .map(|pause| (format!("Plan {plan}"), "(plan)", pause))
        .chain(
            paused
                .steps
                .iter()
                .map(|(step, pause)| (format!("Plan {plan}, step {step}"), step.as_str(), pause)),
        );
    for (what, which, pause) in pauses {
        let text = format!(
            "{what} was paused by {} at {} UTC",
            by(&pause.by),
            crate::runs::utc(pause.at)
        );
        let key = format!("paused:{run}:{which}:{}", pause.at);
        happened(
            s,
            std::slice::from_ref(&watching),
            EventKind::StepPaused,
            &text,
            Some(key),
        );
    }
}

/// The feed warned (`text`, of `kind`: a peer away for long, an upgrade refused, capacity):
/// the session keeping watch is told (once by `key`, if it has one).
pub(in crate::ui) fn feed_warned(s: &AppState, kind: EventKind, text: &str, key: Option<String>) {
    if let Some(watching) = watching(s) {
        happened(s, &[watching], kind, text, key);
    }
}

/// Session `session` made a change (`text`, seen at `link`): while it keeps watch, its list
/// of what it did has it.
pub(super) fn did(s: &Shared, session: &str, text: &str, link: String) {
    if watching(s).as_deref() != Some(session) {
        return;
    }
    let did = develop::Did {
        at_ms: now(),
        text: text.to_owned(),
        link,
    };
    let listed = update(s, session, |session| match session.watch.as_mut() {
        Some(watch) => {
            watch.did(did);
            true
        }
        None => false,
    });
    if matches!(listed, Some((_, true))) {
        s.send(json!({ "type": "develop", "session": session }));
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
    let event = develop::Event::new(kind, text, now());
    tell_event(s, sessions, &event, key.as_deref());
}

/// [`happened`], for an `event` made already.
pub(super) fn tell_event(
    s: &AppState,
    sessions: &[String],
    event: &develop::Event,
    key: Option<&str>,
) {
    let batch = s.develop.follow.batch_ms();
    for id in sessions {
        if let Some(key) = key
            && index(s, |index| index.saw(id, key))
        {
            continue;
        }
        let added = update(s, id, |session| {
            if session.follow.add(event.clone(), key, batch) {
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
    /// The session keeps watch and its turns for today are spent (`lead`: the lead's are):
    /// what happened waits until the next day starts, at `until`. `first`: not said yet today.
    Spent {
        until: u64,
        first: bool,
        most: u32,
        lead: bool,
    },
}

/// Wakes session `id`'s lead with what happened, if it is due and the lead isn't answering
/// or waiting for the owner (the end of that turn takes it up, see [`after_turn`]). A session
/// keeping watch wakes only within its turns a day, and the lead's: past them it waits for the
/// next day, and the feed says so once a day.
fn wake(s: &AppState, id: &str) {
    if s.develop.turns().contains_key(id) {
        return;
    }
    // While a restart waits, no turn starts: what happened wakes the lead after it, or a
    // minute later if it no longer waits (#1800).
    if s.agent.restart_waits() {
        schedule(s, id, now() + 60_000);
        return;
    }
    let at = now();
    let store = Sessions::of(&s.info.profile);
    let lead = store.settings().unwrap_or_default().turns_per_day;
    let lead_spent = store.turns_today(at).is_ok_and(|turns| turns >= lead);
    let woke = update(s, id, |session| {
        if session.waiting().is_some() {
            return Woke::Not;
        }
        match session.follow.wake_at() {
            None => Woke::Not,
            Some(due) if due > at => Woke::Later(due),
            Some(_) => {
                let keeps = session.keeps_watch();
                if let Some(watch) = session.watch.as_mut().filter(|_| keeps) {
                    let own = watch.spent_until(lead, at);
                    let until = own.or_else(|| lead_spent.then(|| develop::next_day_ms(at)));
                    if let Some(until) = until {
                        return Woke::Spent {
                            until,
                            first: watch.tell_spent(at),
                            most: if own.is_some() {
                                watch.budget(lead)
                            } else {
                                lead
                            },
                            lead: own.is_none(),
                        };
                    }
                }
                if !session.wake(at) {
                    return Woke::Full;
                }
                if let Some(watch) = session.watch.as_mut().filter(|_| keeps) {
                    watch.take_turn(at);
                }
                Woke::Now
            }
        }
    });
    match woke {
        Some((_, Woke::Later(due))) => schedule(s, id, due),
        Some((
            session,
            Woke::Spent {
                until,
                first,
                most,
                lead,
            },
        )) => {
            schedule(s, id, until);
            if first {
                let turns = if most == 1 { "turn" } else { "turns" };
                let spent = if lead {
                    format!("the lead had its {most} {turns} for today (UTC)")
                } else {
                    format!("it took its {most} {turns} of keeping watch for today (UTC)")
                };
                s.system(
                    "warn",
                    format!(
                        "Lead session \"{}\" keeps watch, but {spent}: it goes on at {} UTC, \
                         with what happened meanwhile",
                        session.title,
                        crate::runs::utc(until / 1000)
                    ),
                );
                s.send(json!({ "type": "develop", "session": id }));
            }
        }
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
/// waiting for when it stopped. A plan a lead was drafting when it stopped wasn't drafted:
/// that wakes it (see [`super::drafts::settle`]).
pub(in crate::ui) fn resume(s: &AppState) {
    let sessions = Sessions::of(&s.info.profile).list().unwrap_or_default();
    index(s, |index| {
        for session in &sessions {
            index.put(session);
        }
    });
    for session in &sessions {
        if super::drafts::settle(s, session, super::drafts::STOPPED) {
            continue;
        }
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
/// did, and what waited wakes its lead when it is due. A plan its lead was drafting that
/// ended meanwhile never came back to it: that wakes it (see [`super::drafts::settle`]).
pub(super) fn restored(s: &AppState, session: &Session) {
    index(s, |index| index.put(session));
    if super::drafts::settle(s, session, super::drafts::AWAY) {
        return;
    }
    if let Some(at) = session.follow.wake_at() {
        schedule(s, &session.id, at);
    }
}

/// What the page shows of a session's follow-through: whether it is paused, how many plans
/// and issues it made, how many events wait and when they wake its lead (`held`: later
/// than they are due, for the hourly limit).
pub(super) fn view(session: &Session, made: &[develop::Made]) -> Value {
    let follow = &session.follow;
    // A run may also be tracked on an existing issue. It still wakes the lead, but
    // doesn't count as an issue the session filed.
    let plans = made
        .iter()
        .filter(|item| matches!(item, develop::Made::Plan { .. }))
        .count();
    let wake_ms = follow.wake_at();
    json!({
        "paused": follow.paused,
        "plans": plans,
        "issues": made.len() - plans,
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
/// what waits is dropped, and nothing wakes its lead) or takes it up again. For the session
/// keeping watch, this is its Pause and resume: resumed, it sweeps at once.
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
    index(&s, |index| index.put(&session));
    if body.paused {
        s.develop.follow.stop_timer(&id);
    } else if session.keeps_watch() {
        super::watch::soon(&s);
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

    /// Issue #2805: a round that merged the base in because the boss's merge queue asked is
    /// told as an update, not as a conflict; a conflict round is still told as one.
    #[test]
    fn a_round_the_merge_queue_asked_for_is_told_as_an_update_not_a_conflict() {
        use crate::protocol::{Phase, Progress};
        use crate::retro::PullRound;

        let told = |round: PullRound| {
            let mut progress = Progress::new(Phase::PullRequest, "round ended");
            progress.pull_round = Some(round);
            let state = StepState::Running {
                peer: "me".to_owned(),
                progress: Some(progress),
            };
            step_events(5, "ship", &state)
                .into_iter()
                .find(|(kind, ..)| *kind == EventKind::RoundFinished)
                .map(|(_, text, _)| text)
                .unwrap()
        };
        assert_eq!(
            told(PullRound::update(true)),
            "Plan 5, step ship: a maintenance round on its pull request (merging the base \
             branch in, as the boss's merge queue asked) finished; it pushed a change"
        );
        assert!(told(PullRound::conflict(true)).contains("which conflicted"));
    }

    /// Issue #1814: the session keeping watch hears of a sign-off waiting (the owner's, or for
    /// sharing knowledge), a step waiting for a person, a check cancelled, conflicts and rounds
    /// run out, each told once as it says it; a step waiting for GitHub tells it nothing more.
    #[test]
    fn the_session_keeping_watch_hears_of_sign_offs_people_cancelled_checks_and_conflicts() {
        use crate::protocol::{Phase, Progress};

        let signoff = Signoff {
            owner: true,
            title: "Approve the release".to_owned(),
        };
        let asked = StepState::Running {
            peer: "me".to_owned(),
            progress: None,
        };
        let told = watch_events("run-1", 5, "ok", &asked, Some(&signoff));
        assert_eq!(
            (told[0].0, told[0].1.as_str()),
            (
                EventKind::SignoffWaits,
                "Plan 5, step ok waits for the owner's sign-off: Approve the release"
            )
        );
        assert!(
            told[0]
                .2
                .as_deref()
                .unwrap()
                .starts_with("signoff:run-1:ok:")
        );
        let pr = |waiting, retry, text: &str| StepState::Running {
            peer: "zed".to_owned(),
            progress: Some(Progress {
                waiting,
                retry,
                ..Progress::new(Phase::PullRequest, text)
            }),
        };
        let kind = |state: &StepState| {
            watch_events("run-1", 5, "pr", state, None)
                .first()
                .map(|event| event.0)
        };
        let person = Some(Waiting::Person);
        let rounds = "a person: its 3 rounds are used up (review rounds 2, CI fixes 1)";
        assert_eq!(
            kind(&pr(person, false, rounds)),
            Some(EventKind::RoundsRanOut)
        );
        let conflict = "merging main conflicts: resolve it";
        assert_eq!(
            kind(&pr(person, false, conflict)),
            Some(EventKind::Conflict)
        );
        let cancelled =
            "`windows / test-windows` was cancelled on `d38eed2` and no other run replaced it";
        assert_eq!(
            kind(&pr(Some(Waiting::Github), false, cancelled)),
            Some(EventKind::CiCancelled)
        );
        assert_eq!(
            kind(&pr(None, true, "the CI fix didn't pass")),
            Some(EventKind::PersonNeeded)
        );
        assert_eq!(
            kind(&pr(Some(Waiting::Github), false, "its checks run")),
            None
        );
        let sharing = StepState::WaitingForPeer {
            progress: Progress {
                waiting: Some(Waiting::Signoff),
                ..Progress::new(Phase::Queued, "waiting for you to approve sharing")
            },
        };
        assert_eq!(kind(&sharing), Some(EventKind::SignoffWaits));
        let key = |text: &str| {
            watch_events("run-1", 5, "pr", &pr(None, true, text), None)[0]
                .2
                .clone()
        };
        assert_eq!(key("a"), key("a"));
        assert_ne!(key("a"), key("b"));
    }
}
