//! Keeping watch (#1814): one lead session of a profile may watch everything the boss runs,
//! whoever started it, instead of only what it made (see [`develop::Watch`]). The agent's own
//! event flow tells it what happens to every run, pull request and issue (see [`follow`]).
//! Besides, every [`TICK`] this agent looks at its peers (one it saw that has been offline or
//! on standby for [`PEER_AWAY_MS`]), every [`MAIN_EVERY_MS`] at the workflows of its linked
//! repositories' default branches, and every [`develop::SWEEP_MS`] it sweeps for what makes no
//! event (see [`sweep`]). What it finds wakes the session as follow-through does, a finding
//! once until it changes.
//!
//! The watch runs until the owner stops it (`POST /api/develop/sessions/{id}/scope`, see
//! [`set_scope`]); Pause and resume are follow-through's. Only one session keeps watch. Its
//! turns run where the owner chose: by default on this agent with the profile's own sign-in
//! (#1813), so it takes no worker's slot. It goes on after a restart, its first sweep telling
//! it what happened meanwhile.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::Result;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::{after, executor_for, find, follow, here, not_found, now, routes};
use crate::agent::PeerInfo;
use crate::develop::{self, EventKind, Scope, Session, Sessions, WatchRunner, WatchTaken};
use crate::llm::Provider;
use crate::plan::{SquadStore, StepState};
use crate::protocol::Phase;
use crate::repo_account::RepoRef;
use crate::runs::RunRecord;
use crate::ui::{ApiError, AppState, Shared, TaskView, bad_request, internal};

/// How often the watch looks at the peers, and whether main's workflows or a sweep are due.
const TICK: Duration = Duration::from_secs(5 * 60);
/// How long after the agent starts it first looks: its peers connect again meanwhile.
const FIRST_LOOK: Duration = Duration::from_secs(60);
/// How often it looks at the workflows of the linked repositories' default branches.
const MAIN_EVERY_MS: u64 = 10 * 60 * 1000;
/// How often the watch notes that the boss still runs (see [`develop::Watch::seen_ms`]): the
/// session's file is written whole, so not at every look.
const SEEN_EVERY_MS: u64 = 15 * 60 * 1000;
/// How long a peer it saw is offline or on standby before it says so.
const PEER_AWAY_MS: u64 = 60 * 60 * 1000;
/// How long a step waits queued on its peer before a sweep proposes moving it.
const QUEUED_FOR_MS: u64 = 5 * 60 * 1000;
/// How many times its timeout a step runs before a sweep says it runs far past it.
const OVERDUE_TIMES: u64 = 2;
/// How long a plan waits on its `wait:` lines before a sweep says it waited long.
const LONG_WAIT_MS: u64 = 6 * 60 * 60 * 1000;
/// The saved runs a sweep looks at for step issues left open: the latest, of the last days.
const RECENT_RUNS: usize = 30;
const RECENT_RUN_SECS: u64 = 14 * 24 * 60 * 60;
/// The most step issues a sweep asks GitHub about.
const MAX_ASKS: usize = 40;
/// How much of a step's progress a finding quotes, in characters.
const MAX_SAID: usize = 160;

/// The kinds of findings, by how their keys start.
const QUEUED: &str = "queued:";
const OVERDUE: &str = "overdue:";
const WAITS: &str = "waits:";
const LEFT_OPEN: &str = "open-issue:";
const EPIC: &str = "epic:";

/// What the watch keeps on this agent besides the session's file: none of it outlives a
/// restart.
#[derive(Default)]
pub(in crate::ui) struct Watcher {
    /// Told to look now: a watch started or was resumed.
    soon: Arc<Notify>,
    /// The next look sweeps, whatever the time.
    sweep_now: AtomicBool,
    /// Held by the sweep running.
    sweeping: tokio::sync::Mutex<()>,
    /// What the first sweep after the agent started tells: the restart.
    restart: Mutex<Option<String>>,
    /// The peers it saw online, and those of them away now.
    peers: Mutex<Peers>,
    /// When it last looked at main's workflows.
    main_looked: Mutex<Option<u64>>,
    /// The step issues it found closed: it doesn't ask about them again.
    closed: Mutex<HashSet<(String, u64)>>,
    /// What its last looks couldn't read, by what they looked at.
    problems: Mutex<BTreeMap<&'static str, String>>,
}

#[derive(Default)]
struct Peers {
    seen: BTreeSet<String>,
    away: HashMap<String, Away>,
}

/// A peer it saw that is away: since when, whether on standby (else offline), and whether it
/// said so.
struct Away {
    since: u64,
    standby: bool,
    told: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a sweep found: its kind, the key it is told once by while it stays as it is (`seen`),
/// and what it says.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Finding {
    kind: EventKind,
    key: String,
    seen: String,
    text: String,
}

/// When the agent starts, after [`follow::resume`]: the session keeping watch goes on, and its
/// first sweep tells it of the restart (`stopped`: what the stop cancelled, as the feed said).
/// Then the watch looks every [`TICK`] (sooner when told, see [`soon`]) until the agent stops.
pub(in crate::ui) fn start(s: &AppState, stopped: Option<&str>) {
    if let Some(id) = follow::watching(s)
        && let Ok(Some(session)) = Sessions::of(&s.info.profile).get(&id)
        && let Some(watch) = &session.watch
    {
        *lock(&s.develop.watch.restart) = Some(restart_text(watch.seen_ms, now(), stopped));
    }
    let shared = Arc::downgrade(s);
    let (soon, agent) = (s.develop.watch.soon.clone(), s.agent.clone());
    tokio::spawn(async move {
        let mut wait = FIRST_LOOK;
        loop {
            tokio::select! {
                () = agent.wait_stopped() => return,
                () = tokio::time::sleep(wait) => {}
                () = soon.notified() => {}
            }
            wait = TICK;
            let Some(s) = shared.upgrade() else { return };
            look(&s).await;
        }
    });
}

/// What the session keeping watch is told after a restart: when the boss last noted it ran
/// (`seen_ms`) and when it came back (`at_ms`), and what the stop cancelled.
fn restart_text(seen_ms: u64, at_ms: u64, stopped: Option<&str>) -> String {
    let mut text = format!(
        "The boss restarted at {} UTC. It last noted that it ran at about {} UTC while you kept \
         watch, so nothing between woke you; the plans it stopped in the middle go on, and what \
         this sweep finds follows.",
        crate::runs::utc(at_ms / 1000),
        crate::runs::utc(seen_ms / 1000)
    );
    if let Some(note) = stopped {
        text.push(' ');
        text.push_str(&crate::runs::one_line(note));
    }
    text
}

/// The watch looks now, and sweeps whatever the time: one started or was resumed.
pub(super) fn soon(s: &Shared) {
    s.develop.watch.sweep_now.store(true, Ordering::SeqCst);
    s.develop.watch.soon.notify_one();
}

/// One look of the session keeping watch, unless none does or it is paused: the boss still
/// runs (see [`develop::Watch::seen_ms`]), the peers away for long, main's workflows when due,
/// and a sweep when due.
async fn look(s: &AppState) {
    let Some(id) = follow::watching(s) else {
        return;
    };
    let at = now();
    let Ok(Some(session)) = Sessions::of(&s.info.profile).get(&id) else {
        return;
    };
    let Some(watch) = session.watch.as_ref().filter(|_| session.keeps_watch()) else {
        return;
    };
    if at.saturating_sub(watch.seen_ms) >= SEEN_EVERY_MS {
        follow::update(s, &id, |session| {
            if let Some(watch) = session.watch.as_mut() {
                watch.seen_ms = at;
            }
        });
    }
    if session.follow.paused {
        return;
    }
    let swept = watch.swept_ms;
    let one = std::slice::from_ref(&id);
    for (key, text) in peers_away(s, at) {
        follow::happened(s, one, EventKind::PeerAway, &text, Some(key));
    }
    let main_due = {
        let mut looked = lock(&s.develop.watch.main_looked);
        let due = looked.is_none_or(|last| at >= last.saturating_add(MAIN_EVERY_MS));
        if due {
            *looked = Some(at);
        }
        due
    };
    if main_due {
        main_failures(s, one).await;
    }
    let forced = s.develop.watch.sweep_now.swap(false, Ordering::SeqCst);
    let restarted = lock(&s.develop.watch.restart).is_some();
    if forced || restarted || swept.is_none_or(|last| at >= last.saturating_add(develop::SWEEP_MS))
    {
        sweep(s).await;
    }
}

/// Notes what a look at `what` couldn't read (none: it read it), for the session's view.
fn problem(s: &Shared, what: &'static str, problem: Option<String>) {
    let mut problems = lock(&s.develop.watch.problems);
    match problem {
        Some(problem) => problems.insert(what, crate::redact::redact(&problem).0),
        None => problems.remove(what),
    };
}

/// The peers it saw that have been offline or on standby for [`PEER_AWAY_MS`] as of `at_ms`,
/// each said once while it is away: its key and what it says.
fn peers_away(s: &Shared, at_ms: u64) -> Vec<(String, String)> {
    let peers = s.agent.peers();
    let mut state = lock(&s.develop.watch.peers);
    for peer in peers.iter().filter(|p| !p.availability.standby) {
        state.seen.insert(peer.name.clone());
        state.away.remove(&peer.name);
    }
    let mut told = Vec::new();
    let seen: Vec<String> = state.seen.iter().cloned().collect();
    for name in seen {
        let standby = match peers.iter().find(|p| p.name == name) {
            Some(peer) if !peer.availability.standby => continue,
            Some(_) => true,
            None => false,
        };
        let away = state.away.entry(name.clone()).or_insert(Away {
            since: at_ms,
            standby,
            told: false,
        });
        if away.standby != standby {
            *away = Away {
                since: at_ms,
                standby,
                told: false,
            };
        }
        let gone = at_ms.saturating_sub(away.since);
        if away.told || gone < PEER_AWAY_MS {
            continue;
        }
        away.told = true;
        let how = if standby { "on standby" } else { "offline" };
        told.push((
            format!("away:{name}:{}", away.since),
            format!(
                "{name} has been {how} for {} (since about {} UTC): see what waits for it",
                duration(gone),
                crate::runs::utc(away.since / 1000)
            ),
        ));
    }
    told
}

/// Tells session `one` of each workflow whose latest run on a linked repository's default
/// branch failed, once a run.
async fn main_failures(s: &AppState, one: &[String]) {
    let profile = s.profile_now();
    let runs = match s.develop.github().main_runs(&profile).await {
        Ok(runs) => runs,
        Err(e) => {
            problem(s, "main", Some(format!("{e:#}")));
            return;
        }
    };
    problem(s, "main", None);
    for run in runs.iter().filter(|run| run.failed()) {
        let head: String = run.head.chars().take(12).collect();
        let text = format!(
            "{}'s {} workflow failed on {} at {head} ({}): {}",
            run.repo, run.workflow, run.branch, run.conclusion, run.url
        );
        let key = format!("main:{}:{}", run.repo.to_ascii_lowercase(), run.id);
        follow::happened(s, one, EventKind::MainFailed, &text, Some(key));
    }
}

/// Sweeps for what makes no event, for the session keeping watch: a step queued on a busy peer
/// while a member of its squad is idle (with the move to propose), a step far past its
/// timeout, a plan its `wait:` lines have held long, step issues left open after their pull
/// request merged, and an issue whose sub-issues are all closed. Each finding wakes the session
/// once, and again only once it changes or comes back (see [`develop::Watch::tell`]); the
/// first sweep after a restart tells it what happened meanwhile first. A paused watch doesn't
/// sweep.
pub(super) async fn sweep(s: &AppState) {
    let _one = s.develop.watch.sweeping.lock().await;
    let Some(id) = follow::watching(s) else {
        return;
    };
    let at = now();
    let squads = lock(&s.squads).clone();
    let peers = s.agent.peers();
    let mut found = {
        let tasks = lock(&s.tasks);
        let mut found = queued_moves(&tasks, &squads, &peers, at);
        found.extend(overdue(&tasks, at));
        found.extend(long_waits(&tasks, at));
        found
    };
    let mut checked = vec![QUEUED, OVERDUE, WAITS];
    match left_open(s, at).await {
        Ok((open, all)) => {
            found.extend(open);
            if all {
                checked.push(LEFT_OPEN);
            }
        }
        Err(e) => problem(s, "issues", Some(format!("{e:#}"))),
    }
    match epics_done(s).await {
        Ok(done) => {
            found.extend(done);
            checked.push(EPIC);
            problem(s, "epics", None);
        }
        Err(e) => problem(s, "epics", Some(format!("{e:#}"))),
    }
    let keys: BTreeSet<String> = found.iter().map(|f| f.key.clone()).collect();
    let told = follow::update(s, &id, |session| {
        if session.follow.paused {
            return None;
        }
        let watch = session.watch.as_mut()?;
        watch.swept_ms = Some(at);
        watch.forget_findings(&checked, &keys);
        Some(
            found
                .into_iter()
                .filter(|f| watch.tell(&f.key, &f.seen))
                .collect::<Vec<_>>(),
        )
    });
    let Some((_, Some(told))) = told else {
        return;
    };
    let one = std::slice::from_ref(&id);
    let restart = lock(&s.develop.watch.restart).take();
    if let Some(text) = restart {
        follow::happened(s, one, EventKind::Restarted, &text, None);
    }
    for finding in told {
        follow::happened(s, one, finding.kind, &finding.text, None);
    }
    s.send(json!({ "type": "develop", "session": id }));
}

/// When task `t` started (or, for a step, was sent to its peer), by this agent's clock.
fn started_ms(t: &TaskView) -> u64 {
    u64::try_from(t.started_ms).unwrap_or(u64::MAX)
}

/// `ms` in words: "45 min", "3 h", "2 h 5 min".
fn duration(ms: u64) -> String {
    let minutes = ms / 60_000;
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

/// Whether `peer` is idle and could take a step of `provider` in `folder` (none: a step with
/// no folder): connected, not paused nor on standby, running and queuing nothing of anyone's,
/// serving the provider and sharing the folder with this agent.
fn idle(peer: &PeerInfo, provider: Provider, folder: Option<&str>) -> bool {
    peer.pause().is_none()
        && peer
            .load
            .is_some_and(|load| load.slots > 0 && load.running == 0 && load.queued == 0)
        && peer.capabilities.contains(&provider)
        && folder.is_none_or(|folder| peer.shares.iter().any(|share| share.name == folder))
}

/// The plan steps queued for [`QUEUED_FOR_MS`] on a busy peer (`tasks` as of `now_ms`) while
/// a member of their squad is idle (see [`idle`]): a squad step's own squad, else the squads
/// its peer is a member of. Each proposes moving the step to the first idle member.
fn queued_moves(
    tasks: &[TaskView],
    squads: &SquadStore,
    peers: &[PeerInfo],
    now_ms: u64,
) -> Vec<Finding> {
    let mut found = Vec::new();
    for t in tasks {
        let (Some(plan), Some(step)) = (t.plan, t.step.as_deref()) else {
            continue;
        };
        let Some(progress) = t.progress.as_ref().filter(|p| p.phase == Phase::Queued) else {
            continue;
        };
        let queued = now_ms.saturating_sub(started_ms(t));
        if t.status != "running" || t.finished_ms.is_some() || queued < QUEUED_FOR_MS {
            continue;
        }
        let (holder, folder) = match t.target.split_once(':') {
            Some((peer, folder)) => (peer, Some(folder)),
            None => (t.target.as_str(), None),
        };
        let theirs: Vec<&str> = match &t.squad {
            Some(squad) => vec![squad.as_str()],
            None => squads
                .squads
                .iter()
                .filter(|squad| squad.members.iter().any(|m| m == holder))
                .map(|squad| squad.name.as_str())
                .collect(),
        };
        let idle_member = theirs.iter().find_map(|squad| {
            let to = squads
                .online(squad, peers)?
                .into_iter()
                .find(|peer| peer.name != holder && idle(peer, t.provider, folder))?;
            Some((*squad, to))
        });
        let Some((squad, to)) = idle_member else {
            continue;
        };
        let said = crate::team::clip(&crate::runs::one_line(&progress.text), MAX_SAID);
        found.push(Finding {
            kind: EventKind::StepQueued,
            key: format!("{QUEUED}{plan}:{step}"),
            seen: format!("{holder}>{}", to.name),
            text: format!(
                "Plan {plan}, step {step} (task {}) has waited {} queued on {holder}, which is \
                 busy ({said}), while {} of #{squad} is idle: propose moving it to {}.",
                t.id,
                duration(queued),
                to.name,
                to.name
            ),
        });
    }
    found
}

/// The plan steps running (as of `now_ms`) more than [`OVERDUE_TIMES`] their `timeout=` since
/// they started, whatever their clock says they used of it: what doesn't count toward it (a
/// wait at their peer, a pause) holds them.
fn overdue(tasks: &[TaskView], now_ms: u64) -> Vec<Finding> {
    tasks
        .iter()
        .filter(|t| t.status == "running" && t.finished_ms.is_none())
        .filter_map(|t| {
            let (plan, step) = (t.plan?, t.step.as_deref()?);
            let used = t.progress.as_ref()?.timeout.as_ref()?;
            let ran = now_ms.saturating_sub(started_ms(t));
            let limit = used.timeout_secs.saturating_mul(1000);
            (limit > 0 && ran >= limit.saturating_mul(OVERDUE_TIMES)).then(|| Finding {
                kind: EventKind::StepOverdue,
                key: format!("{OVERDUE}{plan}:{step}"),
                seen: "far past".to_owned(),
                text: format!(
                    "Plan {plan}, step {step} (task {}) on {} has run {} since it started, more \
                     than {OVERDUE_TIMES} times its timeout of {} ({}): see what holds it.",
                    t.id,
                    t.target,
                    duration(ran),
                    duration(limit),
                    used.text
                ),
            })
        })
        .collect()
}

/// The plans whose `wait:` lines have held them for [`LONG_WAIT_MS`] as of `now_ms`: none of
/// their steps has started, and what they wait for (as their cards say it) is what is found.
fn long_waits(tasks: &[TaskView], now_ms: u64) -> Vec<Finding> {
    let mut plans: BTreeMap<u64, Vec<&TaskView>> = BTreeMap::new();
    for t in tasks {
        if let Some(plan) = t.plan {
            plans.entry(plan).or_default().push(t);
        }
    }
    plans
        .into_iter()
        .filter_map(|(plan, steps)| {
            if steps
                .iter()
                .any(|t| t.status != "waiting" || t.approval_wait.is_some())
            {
                return None;
            }
            let waits = steps
                .iter()
                .map(|t| &t.paused.waits)
                .find(|waits| !waits.is_empty())?;
            let started = steps.iter().filter_map(|t| t.plan_run.started_ms).min()?;
            let waited = now_ms.saturating_sub(u64::try_from(started).unwrap_or(u64::MAX));
            if waited < LONG_WAIT_MS {
                return None;
            }
            let said: Vec<String> = waits
                .iter()
                .map(|wait| crate::runs::one_line(&wait.text))
                .collect();
            let title = steps
                .iter()
                .map(|t| t.plan_run.title.as_str())
                .find(|title| !title.is_empty())
                .map(|title| format!(" \"{title}\""))
                .unwrap_or_default();
            Some(Finding {
                kind: EventKind::PlanWaitsLong,
                key: format!("{WAITS}{plan}"),
                seen: said.join("; "),
                text: format!(
                    "Plan {plan}{title} has waited {} on its wait: lines: {}. See whether what \
                     it waits for still comes.",
                    duration(waited),
                    said.join("; ")
                ),
            })
        })
        .collect()
}

/// A step issue that should have closed with its run's pull request.
struct LeftOpen {
    repo: String,
    number: u64,
    url: String,
    step: String,
    plan: Option<u64>,
    run: String,
    /// The pull request that merged, when its step said which.
    pull: Option<MergedPull>,
}

/// A pull request a pull request step merged, as its output says: its number, and its
/// repository, on its host, when the output gives its address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MergedPull {
    pub(super) repo: Option<RepoRef>,
    pub(super) number: u64,
}

impl MergedPull {
    /// Whether it is pull request `number` of `repo`: `host/owner/name`, or `owner/name` on
    /// `own`, the profile's host.
    pub(super) fn is(&self, own: &str, repo: &str, number: u64) -> bool {
        let (host, slug) = crate::plan::split_tracker_host(repo);
        self.number == number
            && self.repo.as_ref().is_none_or(|merged| {
                merged.host.eq_ignore_ascii_case(host.unwrap_or(own))
                    && merged.slug.eq_ignore_ascii_case(slug)
            })
    }

    /// `owner/name#12`, with its host unless that is `own`, the profile's, or `#12` when its
    /// repository isn't known.
    pub(super) fn named(&self, own: &str) -> String {
        let repo = self.repo.as_ref();
        let repo = repo.map(|repo| crate::tracker::repo_on(own, &repo.host, &repo.slug));
        format!("{}#{}", repo.unwrap_or_default(), self.number)
    }
}

/// The pull request a pull request step that ended `state` merged, as its output's first line
/// says ("Pull request #12 was merged: https://github.com/acme/app/pull/12…").
fn merged_pull(state: &StepState) -> Option<MergedPull> {
    let StepState::Done { output, .. } = state else {
        return None;
    };
    let line = output.lines().next()?;
    let rest = line.strip_prefix("Pull request #")?;
    let number: u64 = rest
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()?;
    // Its address: https://host/owner/name/pull/12.
    let repo = line.split_once("https://").and_then(|(_, address)| {
        let path = address
            .split(|c: char| c.is_whitespace() || c == ')')
            .next()?;
        let (host, path) = path.split_once('/')?;
        let (slug, pulled) = path.rsplit_once("/pull/")?;
        let pulled: u64 = pulled.trim_end_matches(['/', '.', ',', ';']).parse().ok()?;
        (pulled == number && crate::github::valid_repo_slug(slug)).then(|| RepoRef {
            host: host.to_ascii_lowercase(),
            slug: slug.to_owned(),
        })
    });
    Some(MergedPull { repo, number })
}

/// The saved runs in `dir`, by id, the latest first: run ids start with when they started.
fn run_ids(dir: &std::path::Path) -> Result<Vec<String>> {
    let mut ids: Vec<String> = match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    ids.sort_unstable_by(|a, b| b.cmp(a));
    Ok(ids)
}

/// How many of the latest saved runs `close_issue` looks through for the issue it closes.
pub(super) const CLOSE_RUNS: usize = 200;

/// What the latest saved runs say of an issue (see [`of_runs`]).
#[derive(Debug, Default)]
pub(super) struct OfRuns {
    /// A run was tracked on it: it is a run's issue, or a step's.
    pub(super) tracked: bool,
    /// It is a step's issue, and a pull request step that carries the step's work merged.
    pub(super) merged: bool,
    /// The pull requests those steps merged, where they said which.
    pub(super) pulls: Vec<MergedPull>,
}

/// What the latest [`CLOSE_RUNS`] saved runs in `dir` say of issue `number` of `repo`
/// (`owner/name`, or `host/owner/name` for one on that host only, in any case): whether one was
/// tracked on it, and whether its step's work merged, in which pull requests (see [`carried`]).
/// Only the runs that name the issue are read whole.
pub(super) fn of_runs(dir: &std::path::Path, repo: &str, number: u64) -> Result<OfRuns> {
    let (host, repo) = crate::plan::split_tracker_host(repo);
    let on_host = |url: &str| {
        let own = url
            .split_once("://")
            .and_then(|(_, rest)| rest.split('/').next());
        host.is_none_or(|host| own.is_some_and(|own| own.eq_ignore_ascii_case(host)))
    };
    let mut found = OfRuns::default();
    let named = format!("/issues/{number}");
    for id in run_ids(dir)?.iter().take(CLOSE_RUNS) {
        let Ok(text) = std::fs::read_to_string(dir.join(id).join("run.json")) else {
            continue;
        };
        if !text.contains(&named) {
            continue;
        }
        let Ok(run) = serde_json::from_str::<RunRecord>(&text) else {
            continue;
        };
        let Some(tracked) = &run.tracked else {
            continue;
        };
        let is_it = |issue: &crate::tracker::IssueRef| {
            issue.number == number
                && on_host(&issue.url)
                && follow::repo_of(&issue.url)
                    .or_else(|| tracked.repo.clone())
                    .is_some_and(|own| own.eq_ignore_ascii_case(repo))
        };
        let steps: BTreeSet<&String> = tracked
            .steps
            .iter()
            .filter(|(_, issue)| is_it(issue))
            .map(|(step, _)| step)
            .collect();
        found.tracked |= !steps.is_empty() || tracked.issue.as_ref().is_some_and(is_it);
        let merged = run
            .steps
            .iter()
            .filter(|r| r.step.pr && matches!(r.state, StepState::Done { .. }));
        for record in merged {
            let carries = carried(&run, &record.step.id);
            if !steps.iter().any(|step| carries.contains(*step)) {
                continue;
            }
            found.merged = true;
            if let Some(pull) = merged_pull(&record.state)
                && !found.pulls.contains(&pull)
            {
                found.pulls.push(pull);
            }
        }
    }
    Ok(found)
}

/// The steps of `run` whose work pull request step `step` carries: those it waits for, and
/// theirs, and itself.
fn carried(run: &RunRecord, step: &str) -> BTreeSet<String> {
    let mut carried = BTreeSet::new();
    let mut next = vec![step.to_owned()];
    while let Some(id) = next.pop() {
        if !carried.insert(id.clone()) {
            continue;
        }
        if let Some(record) = run.steps.iter().find(|r| r.step.id == id) {
            next.extend(record.step.after.iter().cloned());
        }
    }
    carried
}

/// The step issues of the latest tracked runs (of the last [`RECENT_RUN_SECS`] as of `now_ms`)
/// still open though the pull request carrying their step's work merged, as GitHub says; and
/// whether every such issue was asked about (at most [`MAX_ASKS`] are; those found closed
/// aren't asked about again).
async fn left_open(s: &AppState, now_ms: u64) -> Result<(Vec<Finding>, bool)> {
    let profile = s.profile_now();
    let own = crate::tracker::own_host(&profile);
    let candidates = merged_step_issues(&profile.runs_dir(), &own, now_ms)?;
    let github = s.develop.github();
    let mut found = Vec::new();
    let mut asked = 0;
    let mut all = true;
    let mut failed = None;
    for (key, issue) in candidates {
        if lock(&s.develop.watch.closed).contains(&key) {
            continue;
        }
        if asked == MAX_ASKS {
            all = false;
            break;
        }
        asked += 1;
        let state = match github
            .item_state(
                &profile,
                "",
                after::ItemKind::Issue,
                Some(&issue.repo),
                issue.number,
            )
            .await
        {
            Ok((_, state)) => state,
            Err(e) => {
                // Asked again at the next sweep; the others are asked now.
                all = false;
                failed = Some(format!("{}#{}: {e:#}", issue.repo, issue.number));
                continue;
            }
        };
        if state != after::ItemState::Open {
            lock(&s.develop.watch.closed).insert(key);
            continue;
        }
        let plan = issue
            .plan
            .map(|plan| format!("plan {plan}, "))
            .unwrap_or_default();
        let pull = issue.pull.as_ref().map_or_else(
            || "its pull request".to_owned(),
            |pull| format!("pull request {}", pull.named(&own)),
        );
        found.push(Finding {
            kind: EventKind::IssueLeftOpen,
            key: format!("{LEFT_OPEN}{}#{}", key.0, issue.number),
            seen: "open".to_owned(),
            text: format!(
                "Step issue {}#{} (step {} of {plan}run {}) is still open, though {pull} that \
                 carries its work merged: close it once its work is done ({}).",
                issue.repo, issue.number, issue.step, issue.run, issue.url
            ),
        });
    }
    problem(s, "issues", failed);
    Ok((found, all))
}

/// The GitHub step issues of the latest tracked runs saved in `dir` (of the last
/// [`RECENT_RUN_SECS`] as of `now_ms`) whose step's work a pull request step of the run merged,
/// by repository (with its host unless that is `own`, the profile's) and number: those
/// [`left_open`] asks GitHub about. A run tracked in Azure Boards (#1891) has none: its Tasks
/// are work items there, which its tracking closes.
fn merged_step_issues(
    dir: &std::path::Path,
    own: &str,
    now_ms: u64,
) -> Result<BTreeMap<(String, u64), LeftOpen>> {
    let ids = run_ids(dir)?;
    let since = (now_ms / 1000).saturating_sub(RECENT_RUN_SECS);
    let mut candidates: BTreeMap<(String, u64), LeftOpen> = BTreeMap::new();
    for id in ids.iter().take(RECENT_RUNS) {
        let Ok(run) = RunRecord::load(dir, id) else {
            continue;
        };
        let Some(tracked) = run
            .tracked
            .as_ref()
            .filter(|t| !t.steps.is_empty() && !t.in_boards())
        else {
            continue;
        };
        if run.finished_unix < since {
            continue;
        }
        let merged = run
            .steps
            .iter()
            .filter(|r| r.step.pr && matches!(r.state, StepState::Done { .. }));
        for record in merged {
            for step in carried(&run, &record.step.id) {
                let Some(issue) = tracked.steps.get(&step) else {
                    continue;
                };
                let Some(repo) =
                    crate::tracker::repo_of_issue(own, issue).or_else(|| tracked.repo.clone())
                else {
                    continue;
                };
                candidates
                    .entry((repo.to_ascii_lowercase(), issue.number))
                    .or_insert(LeftOpen {
                        repo,
                        number: issue.number,
                        url: issue.url.clone(),
                        step,
                        plan: run.plan,
                        run: run.id.clone(),
                        pull: merged_pull(&record.state),
                    });
            }
        }
    }
    Ok(candidates)
}

/// The open issues on the tracker's board whose sub-issues are all closed: their Done when
/// may be met.
async fn epics_done(s: &AppState) -> Result<Vec<Finding>> {
    let profile = s.profile_now();
    let board = s.develop.github().board_items(&profile).await?;
    let tracker = board["repo"].as_str().unwrap_or_default();
    let items = board["items"].as_array().cloned().unwrap_or_default();
    Ok(items
        .iter()
        .filter_map(|item| {
            if item["kind"] != "issue" || item["open"] != true {
                return None;
            }
            let (closed, all) = (
                item["sub_issues"][0].as_u64()?,
                item["sub_issues"][1].as_u64()?,
            );
            if all == 0 || closed < all {
                return None;
            }
            let number = item["number"].as_u64()?;
            let repo = item["repo"].as_str().unwrap_or(tracker);
            let title = item["title"].as_str().unwrap_or_default();
            let url = item["url"].as_str().unwrap_or_default();
            Some(Finding {
                kind: EventKind::EpicDone,
                key: format!("{EPIC}{}#{number}", repo.to_ascii_lowercase()),
                seen: all.to_string(),
                text: format!(
                    "Issue {repo}#{number} \"{title}\" has all its {all} sub-issues closed: \
                     check its Done when, then close it naming the pull requests ({url})."
                ),
            })
        })
        .collect())
}

/// What runs a turn of `session` on this agent: for one keeping watch, an executor started
/// with the profile's own sign-in to its provider, which takes no worker's slot, unless the
/// owner chose this agent's executor; else as any session's (see [`executor_for`]).
pub(super) fn runner_for(s: &Shared, session: &Session) -> Result<here::Runner, ApiError> {
    let runner = session
        .watch
        .as_ref()
        .filter(|_| session.keeps_watch())
        .map(|watch| watch.runner);
    match runner {
        Some(WatchRunner::SignIn) => signed_in(s, session.provider),
        _ => executor_for(s, session.provider),
    }
}

/// An executor started with the profile's own sign-in to `provider`; refused, with the sign-in
/// command, when it isn't signed in to it.
fn signed_in(s: &Shared, provider: Provider) -> Result<here::Runner, ApiError> {
    routes::no_codex(provider)?;
    let profile = s.profile_now();
    if crate::plan_draft::signed_in(&profile).contains(&provider) {
        return Ok(here::Runner::Start(provider));
    }
    Err(bad_request(format!(
        "profile '{}' isn't signed in to {provider}, which a session keeping watch runs with on \
         this agent so that it takes no worker's slot: {}, or keep watch with this agent's \
         executor",
        profile.name,
        profile.login_hint(provider)
    )))
}

/// Where a change a session made can be seen, from what it returned (`result`): its GitHub
/// address, else its plan, run or task on the page, else what a kept plan waits for, else the
/// session.
pub(super) fn link(result: &Value, session: &str) -> String {
    if let Some(url) = result
        .get("url")
        .and_then(Value::as_str)
        .filter(|url| url.starts_with("https://"))
    {
        return url.to_owned();
    }
    if let Some(plan) = result.get("plan").and_then(Value::as_u64) {
        return format!("#plan-{plan}");
    }
    if let Some(run) = ["run", "cancelled_retry"]
        .iter()
        .find_map(|key| result.get(*key).and_then(Value::as_str))
    {
        return format!("#run-{run}");
    }
    if let Some(task) = result.get("cancelled").and_then(Value::as_u64) {
        return format!("#task-{task}");
    }
    let after = &result["after"];
    if let (Some(repo), Some(number)) = (after["repo"].as_str(), after["number"].as_u64()) {
        let kind = if after["kind"] == "pull_request" {
            "pull"
        } else {
            "issues"
        };
        let (host, repo) = crate::plan::split_tracker_host(repo);
        let host = host.unwrap_or(crate::github::default_host());
        return format!("https://{host}/{repo}/{kind}/{number}");
    }
    format!("#develop-{session}")
}

/// What the page shows of a session's watch: its `scope` and whether it keeps watch
/// (`keeping`, `paused`), where its turns run (`runs_on`: `sign_in`, `executor` or `peer`),
/// what keeping watch costs a day on Copilot at its turns a day (`estimate`, see
/// [`super::cost::watch_estimate`]: at those it would start with, while it never kept watch;
/// null on another provider), when it started and stopped, its turns a day and today (`budget`:
/// `spent` and when it `goes_on_ms`), its sweeps, what it did (newest first, each with its
/// link), what its last looks couldn't read, and the session keeping watch if it is another
/// (`watching`).
pub(super) fn view(s: &Shared, session: &Session) -> Value {
    let at = now();
    let keeping = session.keeps_watch();
    let watching = follow::watching(s).filter(|id| *id != session.id);
    let runs_on = match (&session.peer, &session.watch) {
        (Some(_), _) => json!("peer"),
        (None, Some(watch)) => json!(watch.runner),
        (None, None) => json!(WatchRunner::default()),
    };
    let mut view = json!({
        "scope": session.scope(),
        "keeping": keeping,
        "paused": keeping && session.follow.paused,
        "runs_on": runs_on,
        "peer": session.peer,
        "watching": watching,
        "did": [],
    });
    let store = Sessions::of(&s.info.profile);
    let lead = store.settings().unwrap_or_default().turns_per_day;
    let turns = session.watch.as_ref().map_or_else(
        || develop::WATCH_TURNS_PER_DAY.min(lead),
        |watch| watch.budget(lead),
    );
    view["estimate"] = json!(super::cost::watch_estimate(s, session, turns));
    let Some(watch) = &session.watch else {
        return view;
    };
    let lead_spent = store.turns_today(at).is_ok_and(|turns| turns >= lead);
    let goes_on = keeping
        .then(|| {
            watch
                .spent_until(lead, at)
                .or_else(|| lead_spent.then(|| develop::next_day_ms(at)))
        })
        .flatten();
    view["since_ms"] = json!(watch.since_ms);
    view["stopped_ms"] = json!(watch.stopped_ms);
    view["budget"] = json!({
        "turns_per_day": watch.turns_per_day,
        "lead_turns_per_day": lead,
        "most_today": watch.budget(lead),
        "turns_today": watch.turns_today(at),
        "spent": goes_on.is_some(),
        "lead_spent": lead_spent,
        "goes_on_ms": goes_on,
    });
    view["swept_ms"] = json!(watch.swept_ms);
    view["next_sweep_ms"] = json!(keeping.then(|| {
        watch
            .swept_ms
            .map_or(at, |last| last.saturating_add(develop::SWEEP_MS))
    }));
    view["did"] = json!(watch.did.iter().rev().collect::<Vec<_>>());
    if keeping {
        view["problems"] = json!(*lock(&s.develop.watch.problems));
    }
    view
}

/// Whether `peer` is another person's: not the owner's own (see
/// [`crate::plan::Recipients::others_at`]).
fn others_peer(s: &Shared, peer: &str) -> bool {
    let profile = s.profile_now();
    let squads = lock(&s.squads).clone();
    let target = crate::plan::Target::Peer(peer.to_owned());
    !crate::plan::Recipients::of(&s.agent, &profile)
        .others_at(std::slice::from_ref(&target), &squads)
        .is_empty()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::ui) struct ScopeBody {
    pub(super) scope: Scope,
    /// Where its turns run on this agent while it keeps watch (default: as before, else
    /// `sign_in`); a session on a peer runs them there.
    #[serde(default)]
    pub(super) runs_on: Option<WatchRunner>,
    /// Its own turns a day while it keeps watch (default: as before, else
    /// [`develop::WATCH_TURNS_PER_DAY`] within the lead's).
    #[serde(default)]
    pub(super) turns_per_day: Option<u32>,
}

/// `POST /api/develop/sessions/{id}/scope`: what the session wakes on. `everything` starts it
/// keeping watch over everything the boss runs (or changes where its turns run, `runs_on`, and
/// its own turns a day, `turns_per_day`, a share of the lead's): refused with a 409, naming it
/// (`watching`), while another session keeps watch. `made` is Stop: it follows what it made
/// again, and what it did stays listed.
pub(in crate::ui) async fn set_scope(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<ScopeBody>,
) -> Result<Json<Value>, ApiError> {
    let session = find(&s, &id)?;
    let store = Sessions::of(&s.info.profile);
    let at = now();
    let session = match body.scope {
        Scope::Made => {
            if body.runs_on.is_some() || body.turns_per_day.is_some() {
                return Err(bad_request(
                    "a session that follows what it made has no runner or turns of its own: \
                     give them with the scope everything",
                ));
            }
            store
                .stop_watch(&id, at)
                .map_err(internal)?
                .ok_or_else(not_found)?
        }
        Scope::Everything => {
            if session.archived_ms.is_some() {
                return Err(bad_request(
                    "this session is archived: restore it to keep watch with it",
                ));
            }
            // Its turns would run on that peer at every wake.
            if let Some(peer) = &session.peer
                && others_peer(&s, peer)
            {
                return Err(bad_request(format!(
                    "this session's lead runs on {peer}, another person's peer, and a session \
                     keeping watch never acts on a peer the owner doesn't own: keep watch with a \
                     session on this agent or on a peer of your own"
                )));
            }
            let kept = session.watch.as_ref().filter(|_| session.keeps_watch());
            let runner = match (&session.peer, body.runs_on) {
                (Some(peer), Some(_)) => {
                    return Err(bad_request(format!(
                        "this session's turns run on {peer}: it keeps watch there"
                    )));
                }
                (Some(_), None) => WatchRunner::default(),
                (None, runs_on) => runs_on
                    .or_else(|| kept.map(|watch| watch.runner))
                    .unwrap_or_default(),
            };
            if session.peer.is_none() {
                match runner {
                    WatchRunner::SignIn => signed_in(&s, session.provider).map(drop)?,
                    WatchRunner::Executor => executor_for(&s, session.provider).map(drop)?,
                }
            }
            let lead = store.settings().map_err(internal)?.turns_per_day;
            let turns = body
                .turns_per_day
                .or_else(|| kept.map(|watch| watch.turns_per_day))
                .unwrap_or(develop::WATCH_TURNS_PER_DAY.min(lead));
            if turns == 0 || turns > lead {
                return Err(bad_request(format!(
                    "a watch takes a share of the lead's {lead} turns a day: give from 1 to \
                     {lead}, not {turns}"
                )));
            }
            match store.keep_watch(&id, runner, turns, at) {
                Ok(Some(session)) => session,
                Ok(None) => return Err(not_found()),
                Err(e) => {
                    return Err(match e.downcast_ref::<WatchTaken>() {
                        Some(taken) => (
                            StatusCode::CONFLICT,
                            Json(json!({ "error": taken.to_string(), "watching": taken.id })),
                        ),
                        None => bad_request(format!("{e:#}")),
                    });
                }
            }
        }
    };
    follow::restored(&s, &session);
    if session.keeps_watch() {
        soon(&s);
    }
    s.send(json!({ "type": "develop", "session": id }));
    Ok(Json(super::view(&s, &session)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::PeerLoad;
    use crate::plan::Squad;
    use crate::protocol::Progress;

    /// A connected peer, `running` of its 2 slots in use, serving Copilot and sharing `app`.
    fn peer(name: &str, running: u32, queued: u32) -> PeerInfo {
        PeerInfo {
            name: name.to_owned(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: vec![Provider::Copilot],
            shares: vec![crate::shares::ShareInfo {
                name: "app".to_owned(),
                ..Default::default()
            }],
            owner: None,
            role: None,
            agent: None,
            load: Some(PeerLoad {
                running,
                queued,
                slots: 2,
                ..PeerLoad::default()
            }),
            paused: false,
            can_control: false,
            control_scope: Default::default(),
            availability: Default::default(),
            machine: None,
            models: Default::default(),
            offers: Default::default(),
            refusals: Vec::new(),
        }
    }

    /// Issue #1814: a sweep finds a squad step its member queued behind other work while
    /// another member of its squad is idle, and proposes moving it there; not one queued only
    /// a moment, nor when no other member could take it (busy, paused, or without its folder).
    #[test]
    fn a_sweep_proposes_moving_a_step_queued_on_a_busy_peer_to_an_idle_member_of_its_squad() {
        let now = 10 * 60 * 60 * 1000;
        let plan = crate::plan::Plan::parse("build #devs:app Build the page").unwrap();
        let mut step = crate::ui::plan_start::step_view(41, 5, &plan.steps[0], None);
        step.status = "running";
        step.target = "w1:app".to_owned();
        step.squad = Some("devs".to_owned());
        step.started_ms = u128::from(now - 12 * 60 * 1000);
        step.progress = Some(Progress::new(
            Phase::Queued,
            "waiting for a free slot on w1 (next in line)",
        ));
        let mut squads = SquadStore::default();
        squads.squads.push(Squad {
            name: "devs".to_owned(),
            members: vec!["w1".to_owned(), "w2".to_owned(), "w3".to_owned()],
        });
        let mut paused = peer("w2", 0, 0);
        paused.paused = true;
        let peers = vec![peer("w1", 2, 1), paused, peer("w3", 0, 0)];

        let found = queued_moves(std::slice::from_ref(&step), &squads, &peers, now);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].kind, EventKind::StepQueued);
        assert_eq!(found[0].key, "queued:5:build");
        assert_eq!(found[0].seen, "w1>w3");
        assert_eq!(
            found[0].text,
            "Plan 5, step build (task 41) has waited 12 min queued on w1, which is busy \
             (waiting for a free slot on w1 (next in line)), while w3 of #devs is idle: propose \
             moving it to w3."
        );

        // Queued only a moment: the boss may still move it itself.
        let mut fresh = step.clone();
        fresh.started_ms = u128::from(now - 60 * 1000);
        assert!(queued_moves(&[fresh], &squads, &peers, now).is_empty());
        // No other member can take it: busy, paused, or without its folder.
        let mut elsewhere = peer("w3", 0, 0);
        elsewhere.shares.clear();
        let busy = vec![peer("w1", 2, 1), peer("w2", 1, 0), elsewhere];
        assert!(queued_moves(std::slice::from_ref(&step), &squads, &busy, now).is_empty());
        // A step that runs isn't queued.
        let mut running = step.clone();
        running.progress = Some(Progress::new(Phase::Running, "working"));
        assert!(queued_moves(&[running], &squads, &peers, now).is_empty());
    }

    /// Issue #1891: a sweep asks GitHub about the step issues of a recent run whose pull
    /// request merged their work, but never about the Tasks of a run tracked in Azure Boards:
    /// they are work items there, not GitHub issues, and the run's tracking closes them.
    #[test]
    fn a_sweep_asks_github_about_merged_step_issues_but_not_about_tasks_in_azure_boards() {
        let dir = tempfile::tempdir().unwrap();
        let text = "make @w1:app Add the export\nship after make pr @w1:app";
        let plan = crate::plan::Plan::parse(text).unwrap();
        let done = |output: &str| StepState::Done {
            peer: "w1".into(),
            output: output.into(),
            evidence: None,
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let states = BTreeMap::from([
            ("make".to_owned(), done("Added it.")),
            (
                "ship".to_owned(),
                done("Pull request #7 was merged: https://github.com/acme/app/pull/7"),
            ),
        ]);
        let issue = |at: &str, number: u64| crate::tracker::IssueRef {
            number,
            url: format!("{at}{number}"),
        };
        for (id, repo, at) in [
            ("r1", "acme/app", "https://github.com/acme/app/issues/"),
            (
                "r2",
                "ado:acme/app",
                "https://dev.azure.com/acme/app/_workitems/edit/",
            ),
            // The same repository and numbers on another host than the profile's (#4430).
            ("r3", "acme/app", "https://corp.ghe.com/acme/app/issues/"),
        ] {
            let mut run = RunRecord::new("boss", "id", text, &plan, &states, 0);
            run.id = id.to_owned();
            run.tracked = Some(crate::tracker::TrackedRun {
                repo: Some(repo.to_owned()),
                issue: Some(issue(at, 10)),
                steps: BTreeMap::from([
                    ("make".to_owned(), issue(at, 11)),
                    ("ship".to_owned(), issue(at, 12)),
                ]),
                ..Default::default()
            });
            run.save(dir.path()).unwrap();
        }

        let asked: Vec<(String, u64)> = merged_step_issues(dir.path(), "github.com", now())
            .unwrap()
            .into_keys()
            .collect();
        assert_eq!(
            asked,
            [
                ("acme/app".to_owned(), 11),
                ("acme/app".to_owned(), 12),
                ("corp.ghe.com/acme/app".to_owned(), 11),
                ("corp.ghe.com/acme/app".to_owned(), 12),
            ]
        );
    }
}
