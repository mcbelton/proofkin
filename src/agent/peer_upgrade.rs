use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use iroh::{EndpointAddr, EndpointId};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio::sync::{
    Mutex as AsyncMutex, OwnedMutexGuard, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock,
    mpsc, watch,
};
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::upgrade_holds::{AskedBy, BranchHold, HeldAsk, UpgradeHolds};
use super::{Agent, Event, Inner, PeerHandle, PeerInfo, TaskStop};
use crate::Profile;
use crate::profile::UPGRADE_IDLE_WAIT;
use crate::protocol::{Message, UpgradeStatus};
use crate::trust::TrustStore;
use crate::upgrade::{Installed, PeerUpdater, Version};

const ANSWER_WAIT: Duration = Duration::from_secs(10);
/// How long a boss waits to ask a peer again after it refused an upgrade because another
/// proofkin process was upgrading its install ([`crate::upgrade::INSTALL_BUSY`]).
const UPGRADE_RETRY_WAIT: Duration = Duration::from_secs(30);
/// How many times a boss asks again after such refusals before it stops.
const UPGRADE_RETRIES: u32 = 3;
pub(super) const MAX_IDLE_WAIT: Duration = Duration::from_secs(6 * 3600);
const RELEASE_CHECK_INTERVAL: Duration = Duration::from_secs(4 * 3600);
const HISTORY_LIMIT: usize = 100;
const COMMAND_WAIT: Duration = Duration::from_secs(5);
pub(super) const UPGRADING: &str = "This agent is installing a Proofkin upgrade; try again shortly";
/// What new work is told while a restart its owner asked for waits (see [`Restarting`]).
pub const RESTARTING: &str =
    "This agent is restarting in a moment to finish its upgrade. Ask again once it's back.";
/// How long a section of a plan run that starts while a restart waits waits for it (see
/// [`Agent::run_section`]).
const SECTION_GATE: Duration = Duration::from_secs(30);

/// Why new work was refused: a restart its owner asked for (`proofkin --upgrade`) waits for
/// the work already running to end, and admits none (#1800). Not a failure: the work can be
/// asked for again once this agent is back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Restarting;

impl std::fmt::Display for Restarting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(RESTARTING)
    }
}

impl std::error::Error for Restarting {}

/// What holds this agent busy (see [`Agent::work_in_progress`]), as a restart its owner asked
/// for says it waits for it (#1800).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorkKind {
    /// A question asked through Chat: of this agent, a peer or one of its digital workers.
    ChatQuestion,
    /// A plan its own model drafts, or the changes it suggests to one.
    PlanDraft,
    /// A Develop session's turn.
    DevelopTurn,
    /// The change its owner approved for a Develop session's lead, made in the background.
    DevelopApproval,
    /// Checks its owner runs, here or on a peer.
    Check,
    /// A task its owner gave it.
    Task,
    /// A plan run that a restart would lose, held from start to end, or one that starts.
    PlanRun,
    /// A section of a plan run kept for a restart (see [`Agent::run_section`]).
    RunSection,
    /// A task it runs for a peer.
    PeerTask,
    /// A plan step it waits for on a peer.
    StepOnPeer,
}

impl WorkKind {
    /// `n` of this kind, in words: "1 chat question", "2 plan drafts".
    fn counted(self, n: usize) -> String {
        let (one, many) = match self {
            Self::ChatQuestion => ("chat question", "chat questions"),
            Self::PlanDraft => ("plan draft", "plan drafts"),
            Self::DevelopTurn => ("Develop turn", "Develop turns"),
            Self::DevelopApproval => ("approved Develop change", "approved Develop changes"),
            Self::Check => ("check run", "check runs"),
            Self::Task => ("task", "tasks"),
            Self::PlanRun => ("plan run", "plan runs"),
            Self::RunSection => ("plan run update", "plan run updates"),
            Self::PeerTask => ("task for a peer", "tasks for peers"),
            Self::StepOnPeer => ("step on a peer", "steps on peers"),
        };
        format!("{n} {}", if n == 1 { one } else { many })
    }
}

/// The work holding this agent busy, by kind.
#[derive(Default)]
struct Busy(Mutex<BTreeMap<WorkKind, usize>>);

impl Busy {
    fn has(&self, kind: WorkKind) -> bool {
        self.0.lock().unwrap().contains_key(&kind)
    }

    /// Each kind of work, counted in words.
    fn counted(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|(kind, n)| kind.counted(*n))
            .collect()
    }
}

/// Counts a piece of work in [`Busy`] until dropped.
struct Held {
    kind: WorkKind,
    busy: Arc<Busy>,
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut busy = self.busy.0.lock().unwrap();
        if let Some(n) = busy.get_mut(&self.kind) {
            *n -= 1;
            if *n == 0 {
                busy.remove(&self.kind);
            }
        }
    }
}

/// Holds this agent busy (see [`Agent::work_in_progress`]) until it is dropped: no upgrade
/// installs and no restart happens meanwhile. It is counted by its kind, as a restart that
/// waits says (none: work that other work it is part of counts).
#[must_use = "the work ends when it is dropped"]
pub struct Work {
    // The lock goes first: while it is held, the work is counted.
    _work: OwnedRwLockReadGuard<()>,
    _held: Option<Held>,
}

/// The work a peer's task holds this agent busy with, which a pull request step sets aside
/// while it waits between its looks at its pull request (#2782): an upgrade installs, and the
/// agent restarts, between its rounds, not only once its pull request is merged days later.
#[derive(Clone, Default)]
pub(super) struct WorkSlot(Arc<Mutex<Slot>>);

#[derive(Default)]
enum Slot {
    /// It holds no work: a task served without one, as in tests.
    #[default]
    Empty,
    Held {
        _work: Work,
    },
    /// Set aside: taken up again before its next look.
    Aside,
}

impl WorkSlot {
    pub(super) fn new(work: Work) -> Self {
        Self(Arc::new(Mutex::new(Slot::Held { _work: work })))
    }

    /// Stops holding this agent busy until [`Upgrades::take_up`].
    pub(super) fn set_aside(&self) {
        let mut slot = self.0.lock().unwrap();
        if matches!(*slot, Slot::Held { _work: _ }) {
            *slot = Slot::Aside;
        }
    }

    /// It set its work aside: it holds off no upgrade, but is still accepted work, which going
    /// offline when idle waits for (#2782).
    pub(super) fn is_aside(&self) -> bool {
        matches!(*self.0.lock().unwrap(), Slot::Aside)
    }

    /// It holds this agent busy.
    #[cfg(test)]
    pub(super) fn holds(&self) -> bool {
        matches!(*self.0.lock().unwrap(), Slot::Held { _work: _ })
    }
}

/// A restart its owner asked for (`proofkin --upgrade`, through the sign-in service) that
/// waits for this agent to be idle: the release it restarts to, and what it waits for, by
/// kind (#1800).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestartWait {
    pub version: String,
    /// The work it waits for, counted by kind ("1 chat question"); none once it restarts.
    pub waits_for: Vec<String>,
}

impl RestartWait {
    /// What it says: "Will restart to v1.2.3 when idle; waiting for 1 chat question".
    pub fn text(&self) -> String {
        match self.waits_for.as_slice() {
            [] => format!("Will restart to v{} in a moment", self.version),
            [only] => format!(
                "Will restart to v{} when idle; waiting for {only}",
                self.version
            ),
            [rest @ .., last] => format!(
                "Will restart to v{} when idle; waiting for {} and {last}",
                self.version,
                rest.join(", ")
            ),
        }
    }

    /// The restart that profile `profile`'s running agent waits for, as it saved it.
    pub fn read(profile: &Profile) -> Option<Self> {
        if !profile.is_running() {
            return None;
        }
        let bytes = fs::read(restart_wait_path(profile)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }
}

fn restart_wait_path(profile: &Profile) -> PathBuf {
    profile.dir.join("restart-wait.json")
}

pub(super) struct IdleDeadline {
    instant: Instant,
    wall: SystemTime,
}

impl IdleDeadline {
    pub(super) fn new() -> Self {
        Self {
            instant: Instant::now() + MAX_IDLE_WAIT,
            wall: SystemTime::now() + MAX_IDLE_WAIT,
        }
    }

    pub(super) fn expired(&self) -> bool {
        Instant::now() >= self.instant || SystemTime::now() >= self.wall
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradeActivity {
    pub sequence: u64,
    pub at: u128,
    pub warn: bool,
    pub text: String,
}

pub(super) struct Upgrades {
    pub(super) version: String,
    pub(super) profile: Option<Profile>,
    updater: Option<Arc<dyn PeerUpdater>>,
    pub(super) work: Arc<RwLock<()>>,
    active: Arc<AsyncMutex<()>>,
    /// The upgrade this agent waits to install; a request for a newer release changes it.
    pending: Arc<Mutex<Option<Pending>>>,
    /// How long a peer's upgrade request waits before this boss drains the peer.
    drain_after: Mutex<Option<Duration>>,
    /// How long a peer's upgrade request waits, from its first ask, before this boss hands the
    /// peer's pull request rounds to other members of their squads (#2898).
    round_drain_after: Mutex<Option<Duration>>,
    attempts: Mutex<Attempts>,
    runtime: Handle,
    pub(super) restarting: watch::Sender<bool>,
    /// The work holding this agent busy, by kind.
    busy: Arc<Busy>,
    /// A restart its owner asked for that waits for this agent to be idle (#1800).
    restart_wait: watch::Sender<Option<RestartWait>>,
    /// What holds its requests to upgrade back: the branches its running plans' pull request
    /// steps are about to take (#2111).
    pub(super) holds: UpgradeHolds,
}

/// Who an upgrade this agent waits to install is for: a peer's request, or the latest
/// release it found itself.
#[derive(Clone)]
enum Origin {
    Peer(Arc<Incoming>),
    Latest(Box<Profile>),
}

struct Pending {
    version: Version,
    origin: Origin,
    installing: bool,
    /// Upgrade now: the tasks running here stop, and no new ones start.
    now: bool,
}

/// A section of a plan run that a restart would cut short (#1800), such as saving its record,
/// posting to GitHub, merging or starting a step: this agent doesn't restart, nor install an
/// upgrade, until it is dropped (see [`Agent::run_section`]).
#[must_use = "the section ends when it is dropped"]
pub struct RunSection {
    _work: Work,
}

/// Holds the upgrade lock for the pending upgrade, and forgets it before releasing the lock.
pub(super) struct Reservation {
    pending: Arc<Mutex<Option<Pending>>>,
    _active: OwnedMutexGuard<()>,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        *self.pending.lock().unwrap() = None;
    }
}

/// A connected peer's upgrade request that it accepted and has not finished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeWait {
    /// The release it was asked to install.
    pub version: String,
    /// When it was first asked (Unix seconds); a newer request that replaced that one keeps it.
    pub since: u64,
    /// It waited past the drain time: no new squad, `#any` or fallback step goes to it.
    pub draining: bool,
    /// It waited past the round drain time (#2898): its pull request rounds go to other
    /// members of their squads that can push with their repositories' own accounts.
    pub rounds: bool,
    /// It stops its tasks to upgrade now.
    pub now: bool,
    /// It is idle and installing the release.
    pub installing: bool,
    /// Steps still running or queued, including other agents' running work the peer reports.
    pub running: usize,
    /// What holds it off, as this boss sees it (#2898): its steps on the peer, and its pull
    /// request steps' rounds in progress there. Kept with the wait across this boss's
    /// restart.
    pub holds: Vec<HeldBy>,
}

/// A connected peer that drains to upgrade: no new squad, `#any` or fallback step goes to it,
/// and a model step pinned to it that becomes ready waits for the upgrade (#4163).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpgradeDrain {
    /// The release it upgrades to.
    pub version: String,
    /// How many steps still run there: this boss's, and other agents' as far as it says.
    pub running: usize,
    /// When its last running step ended (Unix seconds); none while one runs.
    pub idle_since: Option<u64>,
    /// No upgrade came within [`UPGRADE_IDLE_WAIT`] of `idle_since`: steps pinned to it wait
    /// no more, though the first of them to start there runs again.
    pub overdue: bool,
    /// Its upgrade failed: it goes on with the old version, and nothing waits for it.
    pub failed: bool,
}

impl UpgradeDrain {
    /// Why no new squad, `#any` or fallback step goes to it.
    pub fn why(&self) -> String {
        format!("draining to upgrade to v{}", self.version)
    }

    /// What the card of a step pinned to it, `name`, says while it waits for the upgrade; none
    /// once the step no longer waits.
    pub fn pinned_wait(&self, name: &str) -> Option<String> {
        if self.failed || self.overdue {
            return None;
        }
        let state = match self.running {
            0 => format!(
                "no step runs there now; this one starts there anyway if no upgrade comes \
                 within {} minutes",
                UPGRADE_IDLE_WAIT.as_secs() / 60
            ),
            1 => "1 step still runs there".to_owned(),
            steps => format!("{steps} steps still run there"),
        };
        Some(format!(
            "waits for {name} to upgrade to v{} ({state})",
            self.version
        ))
    }
}

/// What holds a peer's upgrade off, as the boss that asked for it sees it (#2898).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HeldBy {
    /// A plan step of this boss's that runs on the peer.
    Step {
        /// Its run's plan ID (none: a run without one).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plan: Option<u64>,
        step: String,
    },
    /// A maintenance round in progress of a pull request step of this boss's: between its
    /// looks at its pull request, the step holds nothing (#2782).
    Round {
        pull_request: u64,
        url: String,
        /// The round, as the peer names it ("review round 1 of 3").
        round: String,
    },
}

impl HeldBy {
    /// What it holds by, whatever its round: its step, or its pull request.
    fn of(&self) -> String {
        match self {
            Self::Step { plan, step } => step_key(*plan, step),
            Self::Round { url, .. } => format!("pull:{url}"),
        }
    }
}

fn step_key(plan: Option<u64>, step: &str) -> String {
    format!("step:{plan:?}:{step}")
}

/// What holds a peer's upgrade off now, as this boss sees it (#2898): `live`, and what it
/// knows of the steps and pull requests it sees the peer run, holding or not (`known`, see
/// [`HeldBy::of`]).
#[derive(Debug, Default)]
struct PeerHolds {
    live: Vec<HeldBy>,
    /// Those of `live` that wait in the peer's queue: they hold its upgrade off, but don't run.
    queued: HashSet<HeldBy>,
    known: HashSet<String>,
}

#[derive(Default, Deserialize, Serialize)]
struct Attempts {
    asked: HashMap<String, Asked>,
    // A changed announcement can replace `asked` while an earlier request is still in flight.
    #[serde(skip)]
    unanswered: HashMap<(EndpointId, u64), Instant>,
    /// The requests that ended while their peers drained, or that this boss makes again shortly
    /// (#4163), as long as they stand (see [`Ended::stands_on`]). It goes on with the latter
    /// after a restart.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    ended: HashMap<EndpointId, Ended>,
    automatic: HashSet<(EndpointId, Version, Version)>,
    history: VecDeque<UpgradeActivity>,
    // Keep reports through a disconnect and through the restart they announce.
    reports: VecDeque<Report>,
    // The allowlist can contain only the boss's ID, with no route to dial.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restart_peer: Option<RestartPeer>,
}

/// A peer's request that ended without its upgrade being seen yet (#4163): the peer is asked
/// again after a "try again" refusal, or, draining, restarts onto it or failed to upgrade.
#[derive(Deserialize, Serialize)]
struct Ended {
    /// The connection it ended on: with that connection, this ends too, unless it `retries`.
    /// None: kept from before this boss restarted, with no retry under way yet.
    #[serde(skip)]
    conn: Option<u64>,
    asked: Asked,
    /// This boss asks again shortly, also when the peer connected again meanwhile.
    retries: bool,
    failed: bool,
}

impl Ended {
    /// Whether it still counts for its peer, on connection `conn` and release `observed` (none:
    /// away).
    fn stands_on(&self, peer: Option<(u64, Option<Version>)>) -> bool {
        let retries = self.retries && !self.failed;
        peer.map_or(retries, |(conn, observed)| {
            self.conn == Some(conn) || (retries && observed == Some(self.asked.observed))
        })
    }
}

#[derive(Deserialize, Serialize)]
struct RestartPeer {
    version: Version,
    addr: EndpointAddr,
}

#[derive(Deserialize, Serialize)]
struct Report {
    peer: EndpointId,
    request_id: u64,
    status: UpgradeStatus,
}

impl Report {
    fn message(&self) -> Message {
        Message::UpgradeStatus {
            request_id: self.request_id,
            status: self.status.clone(),
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Asked {
    request_id: u64,
    observed: Version,
    requested: Version,
    at: u64,
    phase: Option<UpgradeStatus>,
    /// Until a replacement answers, the earlier wait goes on, and drains its peer once it is
    /// long enough. Keep its phase separate so the first answer to the replacement isn't
    /// mistaken for a replay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_phase: Option<UpgradeStatus>,
    /// When the peer was first asked, for a request that replaced one it was waiting on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since: Option<u64>,
    /// Upgrade now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    now: bool,
    /// The feed said the peer drains.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    drain_noted: bool,
    /// The feed said its pull request rounds go to other members (#2898).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    round_drain_noted: bool,
    /// What holds it off (#2898), kept across this boss's restart: one held before it stays
    /// until this boss sees it end.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    holds: Vec<HeldBy>,
    /// When the last step running on the peer ended (Unix seconds); none while one runs
    /// (#4163).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    idle_since: Option<u64>,
    /// No upgrade came within [`UPGRADE_IDLE_WAIT`] of that, as it drained (#4163).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    overdue: bool,
    /// The holds this boss saw itself since it started: once one of them ends, it is let go.
    #[serde(skip)]
    seen: HashSet<HeldBy>,
    /// Which time this boss asks again after "try again" refusals (none: the first ask).
    #[serde(default)]
    retry: u32,
    /// An automatic release asked, and only it asks again (see [`AskedBy::Release`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    release: bool,
}

impl Asked {
    /// Takes in what holds the peer's upgrade off now, `now`, as this boss sees it: the holds
    /// it saw end are let go, and those kept from before its restart stay until it sees them
    /// end, or what they hold by say more now (its step or pull request, rejoined, runs
    /// another round or none), or until the peer says it runs none of this boss's tasks
    /// (`idle`) (#2898). Whether the holds changed.
    fn hold(&mut self, now: &PeerHolds, idle: bool) -> bool {
        let live = now.live.as_slice();
        let before = self.holds.len();
        let seen = &self.seen;
        self.holds.retain(|held| {
            live.contains(held) || !(idle || seen.contains(held) || now.known.contains(&held.of()))
        });
        let mut changed = self.holds.len() != before;
        for held in live {
            if !self.holds.contains(held) {
                self.holds.push(held.clone());
                changed = true;
            }
            self.seen.insert(held.clone());
        }
        // In one order, whichever of them the peer reported first.
        self.holds.sort();
        changed
    }

    /// Whether the peer, having waited `after` at `now`, drains.
    fn drains(&self, after: Option<Duration>, now: u64) -> bool {
        let waited = now.saturating_sub(self.since.unwrap_or(self.at));
        after.is_some_and(|after| waited >= after.as_secs())
    }

    /// Takes in how many steps run on the peer at `now`, `running`: since when none does, and,
    /// as it `drains`, whether that is too long to wait for its upgrade (#4163). Once it is, it
    /// stays so: the first pinned step to start there would else hold the next ones off
    /// again. Whether either changed.
    fn track_idle(&mut self, running: usize, drains: bool, now: u64) -> bool {
        let before = (self.idle_since, self.overdue);
        // Its idle time may have run out since the last look, though a step runs there now.
        let idle_since = self.idle_since.or((running == 0).then_some(now));
        self.overdue |= drains
            && idle_since
                .is_some_and(|since| now.saturating_sub(since) >= UPGRADE_IDLE_WAIT.as_secs());
        self.idle_since = idle_since.filter(|_| running == 0);
        before != (self.idle_since, self.overdue)
    }

    fn drain(&self, running: usize, failed: bool) -> UpgradeDrain {
        UpgradeDrain {
            version: self.requested.to_string(),
            running,
            idle_since: self.idle_since,
            overdue: self.overdue,
            failed,
        }
    }
}

/// Whether `peer` says it runs none of this boss's tasks.
fn runs_none(peer: &PeerHandle) -> bool {
    peer.load.is_some_and(|load| load.yours == 0)
}

/// How many steps run on `peer`, asked to upgrade as `asked`: at least those this boss sees
/// hold it, but for those `now` has in its queue, and, with other agents', as many as it says.
/// A team step that waits for its members gave its slot back, but still runs there.
fn steps_on(peer: &PeerHandle, asked: &Asked, now: &PeerHolds) -> usize {
    let says = peer
        .load
        .map_or(0, |load| load.running as usize + load.waiting.team as usize);
    let running = asked.holds.iter().filter(|held| !now.queued.contains(held));
    running.count().max(says)
}

impl Attempts {
    /// `peer` answered its request on connection `conn`: how long it has been idle, as counted
    /// on the request that ended before it, goes on in it (#4163).
    fn take_over_ended(&mut self, peer: EndpointId, conn: u64) {
        if let Some(ended) = self.ended.remove(&peer)
            && !ended.failed
            && let Some(asked) = self.asked.get_mut(&peer.to_string())
            && ended.stands_on(Some((conn, Some(asked.observed))))
        {
            asked.idle_since = ended.asked.idle_since;
            asked.overdue |= ended.asked.overdue;
        }
    }

    /// `peer`'s upgrade failed for good: no step waits for it any more (#4163). A peer that
    /// hadn't waited `after` yet never drained.
    fn drain_failed(&mut self, peer: EndpointId, after: Option<Duration>) {
        if let Some(mut ended) = self.ended.remove(&peer)
            && ended.asked.drains(after, crate::runs::unix_now())
        {
            ended.failed = true;
            self.ended.insert(peer, ended);
        }
    }

    fn pending(&self, peer: EndpointId, asked: &Asked) -> bool {
        if let Some(deadline) = self.unanswered.get(&(peer, asked.request_id)) {
            return Instant::now() < *deadline;
        }
        let limit = if asked.phase.is_some() {
            MAX_IDLE_WAIT + Duration::from_secs(1800)
        } else {
            ANSWER_WAIT
        };
        crate::runs::unix_now().saturating_sub(asked.at) < limit.as_secs()
    }
}

struct Incoming {
    addr: EndpointAddr,
    name: String,
    request_id: u64,
    version: Option<Version>,
    /// Upgrade now, from a peer this agent lets control it.
    now: bool,
}

impl Incoming {
    fn release(&self) -> String {
        self.version
            .map_or_else(|| "an invalid release version".into(), |v| format!("v{v}"))
    }
}

impl Upgrades {
    pub(super) fn new(
        version: String,
        profile: Option<Profile>,
        updater: Option<Arc<dyn PeerUpdater>>,
    ) -> Self {
        let attempts =
            profile.as_ref().map_or_else(Attempts::default, |profile| {
                match load_attempts(profile) {
                    Ok(attempts) => attempts,
                    Err(error) => {
                        eprintln!("could not read peer upgrade history: {error:#}");
                        Attempts::default()
                    }
                }
            });
        let drain_after = profile
            .as_ref()
            .map_or(Some(crate::profile::DEFAULT_UPGRADE_DRAIN), |profile| {
                profile.config.upgrade_drain()
            });
        let round_drain_after = profile.as_ref().map_or(
            Some(crate::profile::DEFAULT_UPGRADE_ROUND_DRAIN),
            |profile| profile.config.upgrade_round_drain(),
        );
        Self {
            version,
            profile,
            updater,
            work: Arc::default(),
            active: Arc::default(),
            pending: Arc::default(),
            drain_after: Mutex::new(drain_after),
            round_drain_after: Mutex::new(round_drain_after),
            attempts: Mutex::new(attempts),
            runtime: Handle::current(),
            restarting: watch::Sender::new(false),
            busy: Arc::default(),
            restart_wait: watch::Sender::new(None),
            holds: UpgradeHolds::default(),
        }
    }

    /// `work`, counted as `kind` (none: not counted).
    fn hold(&self, kind: Option<WorkKind>, work: OwnedRwLockReadGuard<()>) -> Work {
        let held = kind.map(|kind| {
            *self.busy.0.lock().unwrap().entry(kind).or_default() += 1;
            Held {
                kind,
                busy: self.busy.clone(),
            }
        });
        Work {
            _work: work,
            _held: held,
        }
    }

    /// Holds this agent busy with work of `kind`, unless an upgrade or a restart holds it
    /// idle.
    pub(super) fn try_work(&self, kind: Option<WorkKind>) -> Option<Work> {
        let work = self.work.clone().try_read_owned().ok()?;
        Some(self.hold(kind, work))
    }

    /// Holds this agent busy again with the peer's task whose work `slot` set aside, once no
    /// upgrade or restart holds it idle. Once this agent restarts it never returns: the task
    /// stops with the agent, and its requester sends it again to the new release (#2782).
    pub(super) async fn take_up(&self, slot: &WorkSlot) {
        if !matches!(*slot.0.lock().unwrap(), Slot::Aside) {
            return;
        }
        let work = self.work.clone().read_owned().await;
        if *self.restarting.borrow() {
            drop(work);
            return std::future::pending().await;
        }
        *slot.0.lock().unwrap() = Slot::Held {
            _work: self.hold(Some(WorkKind::PeerTask), work),
        };
    }

    /// [`Self::take_up`], at once if it can, or not at all: an upgrade or a restart that holds
    /// this agent idle isn't waited for (#3219). A pull request step stopped between its looks
    /// takes up its work this way while it answers its requester.
    pub(super) fn try_take_up(&self, slot: &WorkSlot) {
        if !slot.is_aside() || *self.restarting.borrow() {
            return;
        }
        let Ok(work) = self.work.clone().try_read_owned() else {
            return;
        };
        let work = self.hold(Some(WorkKind::PeerTask), work);
        let mut slot = slot.0.lock().unwrap();
        if matches!(*slot, Slot::Aside) {
            *slot = Slot::Held { _work: work };
        }
    }

    /// A restart its owner asked for waits for this agent to be idle.
    pub(super) fn restart_waits(&self) -> bool {
        self.restart_wait.borrow().is_some()
    }

    /// While a restart waits, the plan runs' sections and the peers' tasks that would start
    /// now wait for it, or are refused, so those that keep starting don't hold it off for good
    /// (#1800); unless a plan run that a restart would lose holds it off anyway, which needs
    /// them to go on.
    pub(super) fn holds_new_work_off(&self) -> bool {
        self.restart_waits() && !self.busy.has(WorkKind::PlanRun)
    }

    fn reserve_installation(
        &self,
        origin: Origin,
        version: Version,
        now: bool,
    ) -> Result<Reservation> {
        let active = self
            .active
            .clone()
            .try_lock_owned()
            .map_err(|_| anyhow::anyhow!("this agent already has an upgrade request"))?;
        *self.pending.lock().unwrap() = Some(Pending {
            version,
            origin,
            installing: false,
            now,
        });
        Ok(Reservation {
            pending: self.pending.clone(),
            _active: active,
        })
    }

    /// Upgrade now: no new task starts here.
    fn installing_now(&self) -> bool {
        self.pending
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|pending| pending.now)
    }

    /// An upgrade is being installed: once it is, this agent restarts.
    pub(super) fn installing(&self) -> bool {
        self.pending
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|pending| pending.installing)
    }

    /// Do not queue a writer: accepted work can still need to take another read lock. A peer's
    /// task holds its read lock until its result has been written and flushed to its
    /// requester's connection, or that connection has closed, so an upgrade or a restart that
    /// takes this lock doesn't lose the result (#3219).
    pub(super) fn try_idle(&self) -> Option<OwnedRwLockWriteGuard<()>> {
        self.work.clone().try_write_owned().ok()
    }

    pub(super) fn managed(&self) -> bool {
        self.profile.is_some()
    }

    pub(super) fn boss_to_reconnect(&self) -> Option<EndpointAddr> {
        self.attempts
            .lock()
            .unwrap()
            .restart_peer
            .as_ref()
            .filter(|boss| Some(boss.version) == version(&self.version))
            .map(|boss| boss.addr.clone())
    }
}

fn attempts_path(profile: &Profile) -> PathBuf {
    profile.dir.join("peer-upgrades.json")
}

fn load_attempts(profile: &Profile) -> Result<Attempts> {
    match fs::read(attempts_path(profile)) {
        Ok(bytes) => {
            let mut attempts: Attempts = serde_json::from_slice(&bytes)?;
            // The others ended with their connections.
            attempts
                .ended
                .retain(|_, ended| ended.retries && !ended.failed);
            Ok(attempts)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Attempts::default()),
        Err(error) => Err(error.into()),
    }
}

fn inbox(profile: &Profile) -> PathBuf {
    profile.dir.join("peer-upgrade-requests")
}

#[derive(Deserialize, Serialize)]
struct Command {
    peer: String,
    expires: u64,
}

impl Agent {
    /// Ask an older connected peer once, with this agent's own release version.
    pub fn request_peer_upgrade(&self, name_or_id: &str) -> Result<()> {
        self.inner.request_peer_upgrade(name_or_id, false)
    }

    /// The connection peer `id` is on now.
    pub(crate) fn connection_to(&self, id: &EndpointId) -> Option<u64> {
        let peers = self.inner.peers.lock().unwrap();
        peers.get(id).map(|peer| peer.conn_id)
    }

    /// Asks `id` for an automatic release (#4742), only while it is still on `connection`: what
    /// the release checked of the peer may not hold on a later one. The request is sent now or
    /// fails, and this agent never sends it again by itself (see [`AskedBy::Release`]).
    pub(crate) fn request_release_upgrade(&self, id: &EndpointId, connection: u64) -> Result<()> {
        let peers = self.inner.peers.lock().unwrap();
        let peer = peers.get(id).context("it is not connected")?;
        ensure!(
            peer.conn_id == connection,
            "{} connected again just now",
            peer.name
        );
        self.inner
            .ask_upgrade(*id, peer, AskedBy::Release, false, 0)
    }

    /// What a request to upgrade peer `name` when idle waits for, if it waits (#2111).
    pub(crate) fn upgrade_waits_for(&self, name: &str) -> Option<String> {
        self.inner.upgrades.holds.waits_for(name)
    }

    /// Upgrade now: ask an older connected peer that lets this agent control it to stop the
    /// tasks it runs and install this agent's release without waiting for an idle moment.
    pub fn request_peer_upgrade_now(&self, name_or_id: &str) -> Result<()> {
        self.inner.request_peer_upgrade(name_or_id, true)
    }

    /// The upgrade requests connected peers accepted and haven't finished, by peer. The
    /// feed says once when one starts draining.
    pub fn upgrade_waits(&self) -> HashMap<EndpointId, UpgradeWait> {
        self.inner.upgrade_waits().0
    }

    /// The connected peers whose upgrade request waited past the drain time, by name: no new
    /// squad, `#any` or fallback step goes to them, and the steps pinned to them wait for
    /// their upgrade, until it comes, fails or is overdue (#4163).
    pub fn upgrade_drains(&self) -> HashMap<String, UpgradeDrain> {
        let (_, drains) = self.inner.upgrade_waits();
        let peers = self.inner.peers.lock().unwrap();
        drains
            .into_iter()
            .filter_map(|(id, drain)| Some((peers.get(&id)?.name.clone(), drain)))
            .collect()
    }

    /// Drains a peer whose upgrade request waited `after` (never with `None`), until its
    /// profile's setting says otherwise.
    pub fn set_upgrade_drain(&self, after: Option<Duration>) {
        *self.inner.upgrades.drain_after.lock().unwrap() = after;
    }

    /// [`Agent::upgrade_waits`], by peer name (#2898): those whose wait is past the round drain
    /// time ([`UpgradeWait::rounds`]) hand their pull request rounds to other members of their
    /// squads, and no round goes to one that waits.
    pub fn upgrade_waits_by_name(&self) -> HashMap<String, UpgradeWait> {
        let (waits, _) = self.inner.upgrade_waits();
        let peers = self.inner.peers.lock().unwrap();
        waits
            .into_iter()
            .filter_map(|(id, wait)| Some((peers.get(&id)?.name.clone(), wait)))
            .collect()
    }

    /// Hands the pull request rounds of a peer whose upgrade request waited `after` to other
    /// members of their squads (never with `None`), until its profile's setting says otherwise
    /// (#2898).
    pub fn set_upgrade_round_drain(&self, after: Option<Duration>) {
        *self.inner.upgrades.round_drain_after.lock().unwrap() = after;
    }

    /// Ask through the running profile's connections, including without a web UI.
    pub async fn request_running_peer_upgrade(profile: &Profile, peer: &str) -> Result<()> {
        ensure!(
            profile.is_running(),
            "profile '{}' is not running",
            profile.name
        );
        let file = inbox(profile).join(uuid::Uuid::new_v4().to_string());
        let request = file.with_extension("request");
        let reply = file.with_extension("reply");
        let command = Command {
            peer: peer.to_owned(),
            expires: crate::runs::unix_now() + COMMAND_WAIT.as_secs(),
        };
        crate::store::write_atomic_private(&request, &serde_json::to_vec(&command)?)?;
        let result = tokio::time::timeout(COMMAND_WAIT, async {
            loop {
                match fs::read(&reply) {
                    Ok(bytes) => {
                        break serde_json::from_slice::<Option<String>>(&bytes)
                            .context("reading the agent's upgrade reply");
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error).context("reading the agent's upgrade reply"),
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await;
        let _ = fs::remove_file(request);
        let _ = fs::remove_file(reply);
        if let Some(error) =
            result.context("the running agent did not answer the upgrade command")??
        {
            bail!("{error}");
        }
        Ok(())
    }

    pub fn version(&self) -> &str {
        &self.inner.upgrades.version
    }

    /// A release the boss itself just published. Don't queue a replaceable peer request:
    /// try again next tick if busy and checkpoint the exact version before installing.
    /// `manifest`: the SHA-256 of the SHA256SUMS it was verified with.
    pub(crate) async fn deploy_release(
        &self,
        version: Version,
        manifest: &str,
        reserve: &mut (dyn FnMut() -> Result<()> + Send),
    ) -> Result<()> {
        let upgrades = &self.inner.upgrades;
        let updater = upgrades
            .updater
            .as_deref()
            .context("this build has no release updater")?;
        let Ok(_active) = upgrades.active.clone().try_lock_owned() else {
            return Ok(());
        };
        let Some(_exclusive) = upgrades.try_idle() else {
            return Ok(());
        };
        if self.restarting() || self.restart_waits() || *self.inner.shutdown.borrow() {
            return Ok(());
        }
        self.inner.check_pin(version)?;
        ensure!(version > self.version().parse()?, "not a newer release");
        let latest = updater.latest_release().await?;
        ensure!(
            latest == version,
            "the boss's --upgrade source offers v{latest}, not v{version}"
        );
        // It can be a mirror that is still copying the release. After the checkpoint, a
        // failed install needs the owner.
        updater.check(version, manifest).await?;
        self.inner.check_pin(version)?;
        reserve()?;
        self.inner
            .release_status(version, UpgradeStatus::Installing);
        let Installed { restart, note } = updater.install(version).await?;
        self.inner
            .release_status(version, UpgradeStatus::Installed { note });
        restart().context("restarting the boss after installation")?;
        self.inner
            .release_status(version, UpgradeStatus::Restarting);
        upgrades.restarting.send_replace(true);
        self.wait_stopped().await;
        Ok(())
    }

    /// Installs `to` again in place of `from`, which a release just deployed here and which
    /// failed its check, and restarts onto it. When this agent is busy it does nothing: ask
    /// again.
    pub(crate) async fn go_back(&self, from: Version, to: Version) -> Result<()> {
        let upgrades = &self.inner.upgrades;
        let updater = upgrades
            .updater
            .as_deref()
            .context("this build has no release updater")?;
        let Ok(_active) = upgrades.active.clone().try_lock_owned() else {
            return Ok(());
        };
        let Some(_exclusive) = upgrades.try_idle() else {
            return Ok(());
        };
        if self.restarting() || self.restart_waits() || *self.inner.shutdown.borrow() {
            return Ok(());
        }
        let Installed { restart, .. } = updater.go_back(from, to).await?;
        restart().context("restarting the boss after going back")?;
        upgrades.restarting.send_replace(true);
        self.wait_stopped().await;
        Ok(())
    }

    /// Whether this peer has told us it allows upgrade requests from this agent.
    pub fn peer_can_upgrade(&self, peer: EndpointId) -> bool {
        self.inner
            .peers
            .lock()
            .unwrap()
            .get(&peer)
            .is_some_and(|handle| handle.can_upgrade)
    }

    pub fn peer_upgrade_status(&self, peer: EndpointId) -> Option<&'static str> {
        let (observed, conn) = {
            let peers = self.inner.peers.lock().unwrap();
            let handle = peers.get(&peer)?;
            (handle.version.clone()?, handle.conn_id)
        };
        let holds = &self.inner.upgrades.holds;
        // It said it restarts onto an upgrade on this connection, which ends as it does.
        if holds.restarts_on(peer, conn) {
            return Some("restarting");
        }
        let attempts = self.inner.upgrades.attempts.lock().unwrap();
        let asked = attempts
            .asked
            .get(&peer.to_string())
            .filter(|a| attempts.pending(peer, a) && Some(a.observed) == version(&observed));
        let Some(asked) = asked else {
            // Asked to upgrade when idle, it is asked once the branches it holds are taken.
            return holds.holds(peer).then_some("waiting");
        };
        match asked.phase.as_ref().or(asked.previous_phase.as_ref())? {
            UpgradeStatus::Waiting { now: true, .. } => Some("stopping"),
            UpgradeStatus::Waiting { .. } => Some("waiting"),
            UpgradeStatus::Installing | UpgradeStatus::Installed { .. } => Some("installing"),
            _ => None,
        }
    }

    pub fn upgrade_activity(&self) -> Vec<UpgradeActivity> {
        self.inner
            .upgrades
            .attempts
            .lock()
            .unwrap()
            .history
            .iter()
            .cloned()
            .collect()
    }

    pub fn restarting(&self) -> bool {
        *self.inner.upgrades.restarting.borrow()
    }

    pub async fn wait_restarting(&self) {
        let mut restarting = self.inner.upgrades.restarting.subscribe();
        let _ = restarting.wait_for(|restarting| *restarting).await;
    }

    /// Held through local task execution and plan bookkeeping, not just model calls; counted
    /// as `kind`.
    pub async fn work_in_progress(&self, kind: WorkKind) -> Work {
        loop {
            self.wait_online().await;
            let work = self.inner.upgrades.work.clone().read_owned().await;
            if !self.standby() {
                return self.inner.upgrades.hold(Some(kind), work);
            }
        }
    }

    /// Holds this agent busy, as [`Agent::work_in_progress`] does, for a section of a plan run
    /// that a restart would cut short (#1800), until the [`RunSection`] is dropped. The run's
    /// work is already admitted, so it doesn't wait for standby: a run that stops for it still
    /// saves its record. It waits while an upgrade or a restart holds this agent idle, and
    /// once this agent restarts it never returns: nothing starts that the restart would cut
    /// short. While a restart its owner asked for waits, it waits for that too, for a while
    /// (it may start while another section holds this agent busy), so sections that keep
    /// starting don't hold the restart off for good. What the run already received is taken
    /// in with [`Agent::take_in`], which doesn't wait for the restart.
    pub async fn run_section(&self) -> RunSection {
        let deadline = Instant::now() + SECTION_GATE;
        while self.inner.upgrades.holds_new_work_off() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.section(WorkKind::RunSection).await
    }

    /// Holds this agent busy, as [`Agent::run_section`] does, while a plan run takes in what
    /// came to it, such as a step's result, a sign-off or its own end, until it is saved
    /// (#1800). It doesn't wait for a restart its owner asked for: that would lose what came.
    /// It waits only while an upgrade or a restart holds this agent idle, and once this agent
    /// restarts it never returns.
    pub async fn take_in(&self) -> RunSection {
        self.section(WorkKind::RunSection).await
    }

    /// Holds this agent busy for a plan run that a restart would lose (it isn't kept for one),
    /// from start to end, as [`Agent::run_section`] does for a section, but without waiting
    /// for a restart: the run's own sections go on meanwhile.
    pub async fn whole_run(&self) -> RunSection {
        self.section(WorkKind::PlanRun).await
    }

    async fn section(&self, kind: WorkKind) -> RunSection {
        let work = self.inner.upgrades.work.clone().read_owned().await;
        if self.restarting() {
            drop(work);
            return std::future::pending().await;
        }
        RunSection {
            _work: self.inner.upgrades.hold(Some(kind), work),
        }
    }

    /// [`Agent::run_section`] without waiting, for a section that starts while the run holds
    /// one already, such as a job it hands its work to: none only while an upgrade or a
    /// restart holds this agent idle.
    pub fn try_run_section(&self) -> Option<RunSection> {
        if self.restarting() {
            return None;
        }
        let work = self.inner.upgrades.try_work(Some(WorkKind::RunSection))?;
        Some(RunSection { _work: work })
    }

    /// Keep a starting task from racing the swap, without waiting behind it.
    pub fn try_work_in_progress(&self) -> Result<Work> {
        self.try_work(WorkKind::Task)
    }

    /// [`Agent::try_work_in_progress`], counted as `kind`.
    pub fn try_work(&self, kind: WorkKind) -> Result<Work> {
        self.admit_work(Some(kind))
    }

    pub(super) fn admit_work(&self, kind: Option<WorkKind>) -> Result<Work> {
        ensure!(!self.inner.upgrades.installing_now(), "{UPGRADING}");
        let work = self
            .inner
            .upgrades
            .try_work(kind)
            .ok_or_else(|| anyhow::anyhow!("{UPGRADING}"))?;
        self.inner.controls.admit_new_work()?;
        Ok(work)
    }

    /// New work its owner asks for, such as a chat question, a plan draft or a Develop turn,
    /// as [`Agent::try_work`] admits it; while a restart its owner asked for waits, it is
    /// refused at once with [`Restarting`], and the work already running finishes first
    /// (#1800).
    pub fn try_new_work(&self, kind: WorkKind) -> Result<Work> {
        let restarting = || self.inner.upgrades.restart_waits();
        if restarting() {
            return Err(Restarting.into());
        }
        // The restart may have just taken this agent idle.
        self.try_work(kind).map_err(|error| {
            if restarting() {
                Restarting.into()
            } else {
                error
            }
        })
    }

    /// The restart its owner asked for that waits for this agent to be idle, if one does,
    /// with what it waits for (#1800).
    pub fn restart_wait(&self) -> Option<RestartWait> {
        self.inner.upgrades.restart_wait.borrow().clone()
    }

    /// Whether a restart its owner asked for waits for this agent to be idle.
    pub fn restart_waits(&self) -> bool {
        self.inner.upgrades.restart_waits()
    }
}

impl PeerInfo {
    pub(crate) fn takes_upgrade_requests(&self) -> bool {
        self.version
            .as_deref()
            .and_then(version)
            .is_some_and(takes_upgrade_requests)
    }
}

pub(super) fn version(text: &str) -> Option<Version> {
    (text.len() <= 64).then(|| text.parse().ok()).flatten()
}

fn takes_upgrade_requests(release: Version) -> bool {
    release >= "0.39.0".parse().expect("valid release version")
}

impl Inner {
    fn note_upgrade(&self, attempts: &mut Attempts, warn: bool, text: String) {
        let activity = UpgradeActivity {
            sequence: attempts.history.back().map_or(1, |a| a.sequence + 1),
            at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis(),
            warn,
            text,
        };
        attempts.history.push_back(activity.clone());
        if attempts.history.len() > HISTORY_LIMIT {
            attempts.history.pop_front();
        }
        self.save_attempts(attempts);
        let _ = self.events.send(Event::PeerUpgrade(activity));
    }

    /// Keeps `attempts` in the profile, for this agent's restart.
    fn save_attempts(&self, attempts: &Attempts) {
        if let Some(profile) = &self.upgrades.profile {
            let saved = serde_json::to_vec(attempts)
                .map_err(anyhow::Error::from)
                .and_then(|bytes| {
                    crate::store::write_atomic_private(&attempts_path(profile), &bytes)
                });
            if let Err(error) = saved {
                eprintln!("could not keep the peer upgrade feed: {error:#}");
            }
        }
    }

    pub(super) fn allows_peer_upgrade(&self, id: &EndpointId) -> bool {
        let trust = self.trust.lock().unwrap();
        let allows = |trust: &TrustStore| trust.get(id).is_some_and(|p| p.can_upgrade);
        trust.get(id).is_some()
            && match &self.upgrades.profile {
                Some(profile) => profile.trust().is_ok_and(|saved| allows(&saved)),
                None => allows(&trust),
            }
    }

    /// Fails, saying why, when this agent's owner pinned it to an older release than `version`
    /// (`proofkin plans upgrade-pin`), or `version` failed here after a release deployed it.
    fn check_pin(&self, version: Version) -> Result<()> {
        let Some(profile) = &self.upgrades.profile else {
            return Ok(());
        };
        if let Some(pin) = profile.reload()?.config.upgrade_pin {
            ensure!(
                version <= pin,
                "this agent's owner pinned it to v{pin} or older, so it doesn't install v{version}"
            );
        }
        crate::upgrade::deploys::refuse(profile, version)
    }

    fn request_peer_upgrade(self: &Arc<Self>, name_or_id: &str, now: bool) -> Result<()> {
        let peers = self.peers.lock().unwrap();
        let (&id, peer) = peers
            .iter()
            .find(|(id, peer)| peer.name == name_or_id || id.to_string() == name_or_id)
            .with_context(|| format!("{name_or_id} is not connected"))?;
        self.ask_upgrade(id, peer, AskedBy::Owner, now, 0)
    }

    fn ask_upgrade(
        self: &Arc<Self>,
        id: EndpointId,
        peer: &PeerHandle,
        by: AskedBy,
        now: bool,
        retry: u32,
    ) -> Result<()> {
        let automatic = by == AskedBy::Setting;
        if peer.standby() {
            if automatic {
                return Ok(());
            }
            bail!("{} is offline (standby)", peer.name);
        }
        let requested = version(&self.upgrades.version).context("not running a release version")?;
        let observed = peer
            .version
            .as_deref()
            .and_then(version)
            .with_context(|| format!("{} has not announced a release version", peer.name))?;
        ensure!(
            observed < requested,
            "{} is not older than v{requested}",
            peer.name
        );
        if !automatic {
            ensure!(
                takes_upgrade_requests(observed),
                "Run `proofkin --upgrade` on this peer, then restart its agent."
            );
            if now {
                ensure!(
                    peer.can_control,
                    "{} does not let this boss control it, so it can't be upgraded now",
                    peer.name
                );
            } else {
                ensure!(
                    peer.can_upgrade,
                    "To let this boss upgrade it, run `proofkin peers upgrades {} on` on it.",
                    self.name
                );
            }
        }
        let mut attempts = self.upgrades.attempts.lock().unwrap();
        let key = (id, observed, requested);
        if automatic && (!peer.can_upgrade || attempts.automatic.contains(&key)) {
            return Ok(());
        }
        let endpoint = id.to_string();
        let earlier = attempts
            .asked
            .get(&endpoint)
            .filter(|a| a.observed == observed && attempts.pending(id, a));
        ensure!(
            !earlier.is_some_and(|a| a.requested == requested && (!now || a.now)),
            "{} already has a request to upgrade to v{requested}",
            peer.name
        );
        // A pull request step of a running plan is about to take a branch it holds: idle, it
        // would restart before the step took it, so it is asked once the step has (#2111).
        // Upgrade now goes at once, in place of a request held back.
        if now {
            self.upgrades.holds.forget(id);
        } else if let Some(waits_for) = self.upgrades.holds.waits_for(&peer.name) {
            ensure!(by != AskedBy::Release, "the boss asks it once {waits_for}");
            let ask = HeldAsk {
                name: peer.name.clone(),
                requested,
                by,
                retry,
            };
            if self.upgrades.holds.hold(id, ask) {
                let text = format!(
                    "Will ask {} to upgrade to v{requested} once {waits_for}",
                    peer.name
                );
                self.note_upgrade(&mut attempts, false, text);
            } else {
                ensure!(
                    automatic,
                    "{} already has a request to upgrade to v{requested}",
                    peer.name
                );
            }
            return Ok(());
        }
        // A request the peer is waiting on: a newer one replaces it there and keeps its wait,
        // and what holds it (#2898).
        let waiting = earlier.filter(|a| a.phase.is_some() || a.previous_phase.is_some());
        let at = crate::runs::unix_now();
        let previous_phase =
            waiting.and_then(|a| a.phase.clone().or_else(|| a.previous_phase.clone()));
        let replaced = waiting.map(|a| (a.requested, a.since.unwrap_or(a.at)));
        // Asked again as its last request ended, but not failed, it goes on draining (#4163).
        let drained = attempts
            .ended
            .get(&id)
            .filter(|ended| !ended.failed && ended.stands_on(Some((peer.conn_id, Some(observed)))))
            .map(|ended| &ended.asked);
        let request_id = uuid::Uuid::new_v4().as_u64_pair().0;
        let message = if now {
            Message::UpgradeNow {
                request_id,
                version: requested.to_string(),
            }
        } else {
            Message::UpgradeRequest {
                request_id,
                version: requested.to_string(),
            }
        };
        peer.tx
            .send(message)
            .with_context(|| format!("connection to {} closed", peer.name))?;
        let deadline = Instant::now() + ANSWER_WAIT;
        let prior = waiting.or(drained);
        let asked = Asked {
            request_id,
            observed,
            requested,
            at,
            phase: None,
            previous_phase,
            since: Some(prior.map_or(at, |a| a.since.unwrap_or(a.at))),
            now,
            drain_noted: prior.is_some_and(|a| a.drain_noted),
            round_drain_noted: prior.is_some_and(|a| a.round_drain_noted),
            holds: prior.map(|a| a.holds.clone()).unwrap_or_default(),
            idle_since: prior.and_then(|a| a.idle_since),
            overdue: prior.is_some_and(|a| a.overdue),
            seen: prior.map(|a| a.seen.clone()).unwrap_or_default(),
            retry,
            release: by == AskedBy::Release,
        };
        attempts.unanswered.insert((id, request_id), deadline);
        attempts.asked.insert(endpoint, asked);
        if automatic {
            attempts.automatic.insert(key);
        }
        let mut text = if now {
            format!(
                "Asked {} to stop its tasks and upgrade to v{requested} now",
                peer.name
            )
        } else {
            format!("Asked {} to upgrade to v{requested}", peer.name)
        };
        if retry > 0 {
            text.push_str(&format!(" (retry {retry} of {UPGRADE_RETRIES})"));
        }
        if let Some((earlier, since)) = replaced {
            text.push_str(&format!(
                "; its request for v{earlier} has waited {}",
                waited_text(at.saturating_sub(since))
            ));
        }
        self.note_upgrade(&mut attempts, false, text);
        self.watch_upgrade_answer(id, request_id, peer.name.clone(), deadline);
        Ok(())
    }

    /// What holds each peer's upgrade off, as this boss sees it (#2898): its plan steps the
    /// peer runs, but of a pull request step only its round in progress, as between its
    /// looks it holds no work there (#2782); and what it knows of each step and pull request
    /// it sees there, holding or not.
    fn upgrade_holds(&self) -> HashMap<EndpointId, PeerHolds> {
        let mut holds: HashMap<EndpointId, PeerHolds> = HashMap::new();
        for task in self.pending.lock().unwrap().values() {
            let Some(Message::TaskRequest {
                origin: Some(origin),
                ..
            }) = &task.request
            else {
                continue;
            };
            let Some(step) = &origin.step else {
                continue;
            };
            let peer = holds.entry(task.peer).or_default();
            peer.known.insert(step_key(origin.plan, step));
            if let Some(pull) = &task.pull.pull {
                peer.known.insert(format!("pull:{}", pull.url));
            }
            // A round handed on to another member holds it off no more (#2898).
            if task.pull.handed {
                continue;
            }
            let held = match (&task.pull.pull, &task.pull.round) {
                (Some(pull), Some(round)) => HeldBy::Round {
                    pull_request: pull.number,
                    url: pull.url.clone(),
                    round: round.clone(),
                },
                (Some(_), None) => continue,
                (None, _) => HeldBy::Step {
                    plan: origin.plan,
                    step: step.clone(),
                },
            };
            if task.queued {
                peer.queued.insert(held.clone());
            }
            if !peer.live.contains(&held) {
                peer.live.push(held);
            }
        }
        for peer in holds.values_mut() {
            peer.live.sort();
        }
        holds
    }

    /// What `peer` runs may have changed: once it is asked to upgrade, its idle time counts
    /// from now, not from when its upgrade is next looked at (#4163).
    pub(super) fn upgrade_steps_changed(&self, peer: EndpointId) {
        let asked = {
            let attempts = self.upgrades.attempts.lock().unwrap();
            attempts.asked.contains_key(&peer.to_string()) || attempts.ended.contains_key(&peer)
        };
        if asked {
            self.upgrade_waits();
        }
    }

    /// The upgrade requests connected peers accepted and haven't finished, and the peers that
    /// drain (see [`Agent::upgrade_drains`]).
    fn upgrade_waits(
        &self,
    ) -> (
        HashMap<EndpointId, UpgradeWait>,
        HashMap<EndpointId, UpgradeDrain>,
    ) {
        self.upgrade_waits_at(crate::runs::unix_now())
    }

    fn upgrade_waits_at(
        &self,
        now: u64,
    ) -> (
        HashMap<EndpointId, UpgradeWait>,
        HashMap<EndpointId, UpgradeDrain>,
    ) {
        let drain = *self.upgrades.drain_after.lock().unwrap();
        let round_drain = *self.upgrades.round_drain_after.lock().unwrap();
        let live = self.upgrade_holds();
        let none = PeerHolds::default();
        let peers = self.peers.lock().unwrap();
        let mut attempts = self.upgrades.attempts.lock().unwrap();
        let mut waits = HashMap::new();
        let mut drains_now = HashMap::new();
        let ended = attempts.ended.len();
        attempts.ended.retain(|id, ended| {
            let peer = peers.get(id);
            ended.stands_on(peer.map(|p| (p.conn_id, p.version.as_deref().and_then(version))))
        });
        let mut held = attempts.ended.len() != ended;
        for (id, ended) in &mut attempts.ended {
            let Some(peer) = peers.get(id) else {
                continue;
            };
            let asked = &mut ended.asked;
            let holds = live.get(id).unwrap_or(&none);
            held |= asked.hold(holds, runs_none(peer));
            let running = steps_on(peer, asked, holds);
            let drains = asked.drains(drain, now);
            held |= asked.track_idle(running, drains, now);
            if drains {
                drains_now.insert(*id, asked.drain(running, ended.failed));
            }
        }
        let mut draining = Vec::new();
        let mut round_draining = Vec::new();
        for (id, peer) in peers.iter() {
            let Some(observed) = peer.version.as_deref().and_then(version) else {
                continue;
            };
            let endpoint = id.to_string();
            let Some(asked) = attempts.asked.get(&endpoint) else {
                continue;
            };
            let Some(phase) = asked
                .phase
                .clone()
                .or_else(|| asked.previous_phase.clone())
                .filter(|_| asked.observed == observed && attempts.pending(*id, asked))
            else {
                continue;
            };
            let asked = attempts.asked.get_mut(&endpoint).expect("asked");
            let holds = live.get(id).unwrap_or(&none);
            held |= asked.hold(holds, runs_none(peer));
            let since = asked.since.unwrap_or(asked.at);
            let waited = now.saturating_sub(since);
            let drains = asked.drains(drain, now);
            let running = steps_on(peer, asked, holds);
            held |= asked.track_idle(running, drains, now);
            if drains {
                drains_now.insert(*id, asked.drain(running, false));
            }
            if drains && !asked.drain_noted {
                draining.push((endpoint.clone(), peer.name.clone(), asked.requested, waited));
            }
            let rounds = round_drain.is_some_and(|after| waited >= after.as_secs());
            if rounds && !asked.round_drain_noted {
                round_draining.push((endpoint, peer.name.clone(), asked.requested, waited));
            }
            waits.insert(
                *id,
                UpgradeWait {
                    version: asked.requested.to_string(),
                    since,
                    draining: drains,
                    rounds,
                    now: matches!(phase, UpgradeStatus::Waiting { now: true, .. }),
                    installing: !matches!(phase, UpgradeStatus::Waiting { .. }),
                    running: running.max(asked.holds.len()),
                    holds: asked.holds.clone(),
                },
            );
        }
        if held && draining.is_empty() && round_draining.is_empty() {
            self.save_attempts(&attempts);
        }
        for (endpoint, name, requested, waited) in draining {
            if let Some(asked) = attempts.asked.get_mut(&endpoint) {
                asked.drain_noted = true;
            }
            self.note_upgrade(
                &mut attempts,
                false,
                format!(
                    "{name} has waited {} to upgrade to v{requested} when idle, so it drains: no new squad, #any or fallback steps go to it until it upgrades, and steps pinned to it wait for the upgrade",
                    waited_text(waited)
                ),
            );
        }
        for (endpoint, name, requested, waited) in round_draining {
            if let Some(asked) = attempts.asked.get_mut(&endpoint) {
                asked.round_drain_noted = true;
            }
            self.note_upgrade(
                &mut attempts,
                false,
                format!(
                    "{name} has waited {} to upgrade to v{requested}, so its pull request rounds \
                     go to other members of their squads that can push with the repository's \
                     own account",
                    waited_text(waited)
                ),
            );
        }
        (waits, drains_now)
    }

    fn watch_upgrade_answer(
        self: &Arc<Self>,
        peer: EndpointId,
        request_id: u64,
        name: String,
        deadline: Instant,
    ) {
        let inner = Arc::downgrade(self);
        self.upgrades.runtime.spawn(async move {
            tokio::time::sleep_until(deadline).await;
            let Some(inner) = inner.upgrade() else {
                return;
            };
            let mut attempts = inner.upgrades.attempts.lock().unwrap();
            if attempts.unanswered.remove(&(peer, request_id)).is_none() {
                return;
            }
            let endpoint = peer.to_string();
            if attempts
                .asked
                .get(&endpoint)
                .is_some_and(|a| a.request_id == request_id)
            {
                attempts.asked.remove(&endpoint);
                attempts.drain_failed(peer, *inner.upgrades.drain_after.lock().unwrap());
            }
            inner.note_upgrade(
                &mut attempts,
                true,
                format!("{name} didn't answer the upgrade request: run `proofkin --upgrade` on it"),
            );
        });
    }

    pub(super) fn upgrade_permission(&self, peer: EndpointId, conn_id: u64, allowed: bool) {
        if let Some(handle) = self.peers.lock().unwrap().get_mut(&peer)
            && handle.conn_id == conn_id
            && handle.can_upgrade != allowed
        {
            handle.can_upgrade = allowed;
            let _ = self.events.send(Event::PeerBusy { id: peer });
        }
    }

    pub(super) fn upgrade_status(
        self: &Arc<Self>,
        peer: EndpointId,
        request_id: u64,
        status: UpgradeStatus,
    ) {
        let Some((name, conn, running)) = self.peers.lock().unwrap().get(&peer).map(|p| {
            (
                p.name.clone(),
                p.conn_id,
                p.version.as_deref().and_then(version),
            )
        }) else {
            return;
        };
        let mut attempts = self.upgrades.attempts.lock().unwrap();
        let key = (peer, request_id);
        if let Some(deadline) = attempts.unanswered.get(&key) {
            if Instant::now() >= *deadline {
                return; // The answer deadline passed; the timer reports it once.
            }
            attempts.unanswered.remove(&key);
        }
        let endpoint = peer.to_string();
        let Some(asked) = attempts
            .asked
            .get_mut(&endpoint)
            .filter(|a| a.request_id == request_id)
        else {
            return;
        };
        if asked
            .phase
            .as_ref()
            .is_some_and(|seen| order(seen) >= order(&status))
        {
            return; // A report replayed on reconnect.
        }
        let (warn, text) = describe_status(&name, &format!("v{}", asked.requested), &status);
        let requested = asked.requested;
        // Another proofkin process was upgrading the peer's install, such as another agent
        // of it: once it is done, the peer can take the upgrade. A release asks again itself.
        let release = asked.release;
        let retry = matches!(&status, UpgradeStatus::Refused { reason }
            if !release && reason.trim_end().ends_with(crate::upgrade::INSTALL_BUSY))
        .then_some((asked.retry + 1, asked.now));
        let drain_after = *self.upgrades.drain_after.lock().unwrap();
        let drains = asked.drains(drain_after, crate::runs::unix_now());
        match status {
            UpgradeStatus::Waiting { .. }
            | UpgradeStatus::Installing
            | UpgradeStatus::Installed { .. } => {
                asked.phase = Some(status);
                asked.previous_phase = None;
                attempts.take_over_ended(peer, conn);
            }
            _ => {
                // It restarts onto the upgrade: a pull request step whose branch it holds waits
                // for it until it connects again (#2111). Not when it already runs that release:
                // it reports again, as it connects, what it said before its restart (#3219).
                let restarted = running.is_some_and(|running| running >= requested);
                let restarts = matches!(status, UpgradeStatus::Restarting);
                if restarts && !restarted {
                    self.upgrades.holds.restarting(peer, &name, conn);
                }
                attempts.take_over_ended(peer, conn);
                // The steps pinned to it go on waiting until it is gone to restart, or is asked
                // again; with its upgrade failed, they start (#4163).
                let retries = retry.is_some_and(|(retry, _)| retry <= UPGRADE_RETRIES);
                if let Some(asked) = attempts.asked.remove(&endpoint)
                    && (drains || retries)
                    && !restarted
                {
                    let ended = Ended {
                        conn: Some(conn),
                        asked,
                        retries,
                        failed: !restarts && !retries,
                    };
                    attempts.ended.insert(peer, ended);
                }
            }
        }
        self.note_upgrade(&mut attempts, warn, text);
        let Some((retry, now)) = retry else {
            // Idle already, it may report nothing more: its idle time counts from now (#4163).
            drop(attempts);
            self.upgrade_steps_changed(peer);
            return;
        };
        if retry > UPGRADE_RETRIES {
            self.note_upgrade(
                &mut attempts,
                true,
                format!(
                    "Stopped asking {name} to upgrade to v{requested}: another proofkin process was still upgrading its install after {UPGRADE_RETRIES} retries"
                ),
            );
            return;
        }
        self.note_upgrade(
            &mut attempts,
            false,
            format!(
                "Will ask {name} again to upgrade to v{requested} in {} s (retry {retry} of {UPGRADE_RETRIES}): another proofkin process was upgrading its install",
                UPGRADE_RETRY_WAIT.as_secs()
            ),
        );
        drop(attempts);
        self.upgrade_steps_changed(peer);
        self.retry_upgrade(peer, name, requested, now, retry);
    }

    /// Whether `peer` has a request to upgrade from this boss that it still answers.
    fn upgrade_pending(&self, peer: EndpointId) -> bool {
        let attempts = self.upgrades.attempts.lock().unwrap();
        attempts
            .asked
            .get(&peer.to_string())
            .is_some_and(|asked| attempts.pending(peer, asked))
    }

    /// Goes on with the retries this boss was about to make when it restarted, each once its
    /// peer is connected again (#4163).
    fn resume_upgrade_retries(self: &Arc<Self>) {
        let mut resumed = Vec::new();
        {
            let peers = self.peers.lock().unwrap();
            let mut attempts = self.upgrades.attempts.lock().unwrap();
            let Attempts {
                ended, unanswered, ..
            } = &mut *attempts;
            for (id, ended) in ended.iter_mut().filter(|(_, ended)| ended.conn.is_none()) {
                let Some(peer) = peers.get(id) else {
                    continue;
                };
                ended.conn = Some(peer.conn_id);
                // Asked since the restart, as by a boss back on a newer release, it answers that.
                if !unanswered.keys().any(|(asked, _)| asked == id) {
                    let asked = &ended.asked;
                    let retry = asked.retry + 1;
                    resumed.push((*id, peer.name.clone(), asked.requested, asked.now, retry));
                }
            }
        }
        for (peer, name, requested, now, retry) in resumed {
            self.retry_upgrade(peer, name, requested, now, retry);
        }
    }

    /// Asks `peer` again, after [`UPGRADE_RETRY_WAIT`], to upgrade to `requested`: it refused
    /// because another proofkin process was upgrading its install.
    fn retry_upgrade(
        self: &Arc<Self>,
        peer: EndpointId,
        name: String,
        requested: Version,
        now: bool,
        retry: u32,
    ) {
        let inner = Arc::downgrade(self);
        self.upgrades.runtime.spawn(async move {
            tokio::time::sleep(UPGRADE_RETRY_WAIT).await;
            let Some(inner) = inner.upgrade() else {
                return;
            };
            let asked = {
                let peers = inner.peers.lock().unwrap();
                match peers.get(&peer) {
                    // It upgraded meanwhile, as when someone asked it again.
                    Some(handle)
                        if handle
                            .version
                            .as_deref()
                            .and_then(version)
                            .is_some_and(|running| running >= requested) =>
                    {
                        return;
                    }
                    // Someone asked it again meanwhile: that request stands.
                    Some(_) if inner.upgrade_pending(peer) => return,
                    Some(handle) => inner.ask_upgrade(peer, handle, AskedBy::Owner, now, retry),
                    None => Err(anyhow::anyhow!("{name} is not connected")),
                }
            };
            if let Err(error) = asked {
                let mut attempts = inner.upgrades.attempts.lock().unwrap();
                attempts.drain_failed(peer, *inner.upgrades.drain_after.lock().unwrap());
                inner.note_upgrade(
                    &mut attempts,
                    true,
                    format!("Could not ask {name} again to upgrade to v{requested}: {error:#}"),
                );
            }
        });
    }

    /// Sets run `run`'s branch holds (see [`super::BranchHolds::set`]), and asks the peers
    /// whose requests to upgrade when idle no longer wait for a branch they hold to be taken
    /// (#2111).
    pub(super) fn set_branch_holds(
        self: &Arc<Self>,
        run: u64,
        plan: Option<u64>,
        holds: Vec<BranchHold>,
    ) {
        if !self.upgrades.holds.set(run, plan, holds) {
            return;
        }
        let released = self.upgrades.holds.released();
        if released.is_empty() {
            return;
        }
        let failed: Vec<_> = {
            let peers = self.peers.lock().unwrap();
            released
                .into_iter()
                .filter_map(|(peer, ask)| {
                    let asked = match peers.get(&peer) {
                        // It runs that release, or a newer one, by now.
                        Some(handle)
                            if handle
                                .version
                                .as_deref()
                                .and_then(version)
                                .is_some_and(|running| running >= ask.requested) =>
                        {
                            return None;
                        }
                        Some(handle) => self.ask_upgrade(peer, handle, ask.by, false, ask.retry),
                        None => Err(anyhow::anyhow!("{} is not connected", ask.name)),
                    };
                    // An automatic request is asked again as the peer connects.
                    let error = asked.err().filter(|_| ask.by != AskedBy::Setting)?;
                    Some((peer, ask, error))
                })
                .collect()
        };
        for (peer, ask, error) in failed {
            let mut attempts = self.upgrades.attempts.lock().unwrap();
            if ask.retry > 0 {
                attempts.drain_failed(peer, *self.upgrades.drain_after.lock().unwrap());
            }
            self.note_upgrade(
                &mut attempts,
                true,
                format!(
                    "Could not ask {} to upgrade to v{}: {error:#}",
                    ask.name, ask.requested
                ),
            );
        }
    }

    pub(super) fn replay_upgrade_reports(
        &self,
        id: EndpointId,
        tx: &mpsc::UnboundedSender<Message>,
    ) {
        let attempts = self.upgrades.attempts.lock().unwrap();
        for report in &attempts.reports {
            if report.peer == id {
                let _ = tx.send(report.message());
            }
        }
    }

    pub(super) fn receive_upgrade(
        self: &Arc<Self>,
        peer: EndpointId,
        conn_id: u64,
        request_id: u64,
        requested: &str,
        now: bool,
    ) {
        let Some((name, addr)) = self
            .peers
            .lock()
            .unwrap()
            .get(&peer)
            .filter(|handle| handle.conn_id == conn_id)
            .map(|p| (p.name.clone(), p.addr.clone()))
        else {
            return;
        };
        let request = Arc::new(Incoming {
            addr,
            name,
            request_id,
            version: version(requested),
            now,
        });
        self.note_upgrade(
            &mut self.upgrades.attempts.lock().unwrap(),
            false,
            format!(
                "{} asked this agent to upgrade to {}{}",
                request.name,
                request.release(),
                if now { " now" } else { "" }
            ),
        );
        let accepted = (|| {
            if now {
                ensure!(
                    self.allows_peer_control(&peer),
                    "this agent does not let {} control it, so it doesn't upgrade now at its request",
                    request.name
                );
            } else {
                ensure!(
                    self.allows_peer_upgrade(&peer),
                    "this agent does not allow upgrade requests from {}",
                    request.name
                );
            }
            let version = request
                .version
                .context("invalid release version; expected X.Y.Z")?;
            let current = self.upgrades.version.parse::<Version>()?;
            ensure!(version > current, "v{version} is not newer than v{current}");
            self.check_pin(version)?;
            let updater = self
                .upgrades
                .updater
                .clone()
                .context("this build has no release updater (built from source)")?;
            let error = match self.upgrades.reserve_installation(
                Origin::Peer(request.clone()),
                version,
                now,
            ) {
                Ok(reservation) => return Ok(Some((updater, reservation))),
                Err(error) => error,
            };
            if self.retarget(&request, version) {
                return Ok(None);
            }
            Err(error)
        })();
        let inner = self.clone();
        tokio::spawn(async move {
            match accepted {
                Ok(Some((updater, reservation))) => {
                    inner.upgrade_when_idle(&*updater, reservation).await;
                }
                Ok(None) => {}
                Err(error) => inner.refuse_upgrade(&request, error),
            }
        });
    }

    /// Lets `request` replace the upgrade waiting for an idle moment, if it is for a newer
    /// release, or for the same one now. The requester of the one it replaces hears so.
    fn retarget(&self, request: &Arc<Incoming>, version: Version) -> bool {
        let mut pending = self.upgrades.pending.lock().unwrap();
        let Some(waiting) = pending.as_mut().filter(|p| !p.installing) else {
            return false;
        };
        let newer = version > waiting.version;
        if !newer && !(version == waiting.version && request.now && !waiting.now) {
            return false;
        }
        let instead_of = newer.then_some(waiting.version);
        let replaced = std::mem::replace(&mut waiting.origin, Origin::Peer(request.clone()));
        waiting.version = version;
        waiting.now |= request.now;
        let now = waiting.now;
        drop(pending);
        if let Origin::Peer(replaced) = &replaced
            && replaced.addr.id != request.addr.id
        {
            self.report_upgrade(
                replaced,
                UpgradeStatus::Refused {
                    reason: format!(
                        "{} asked for v{version}, which replaced this request",
                        request.name
                    ),
                },
            );
        }
        self.report_upgrade(
            request,
            UpgradeStatus::Waiting {
                instead_of: instead_of.map(|v| v.to_string()),
                now,
            },
        );
        true
    }

    fn allows_request(&self, request: &Incoming) -> bool {
        if request.now {
            self.allows_peer_control(&request.addr.id)
        } else {
            self.allows_peer_upgrade(&request.addr.id)
        }
    }

    /// Reports `status` to whoever the pending upgrade is for now.
    fn report_pending(&self, status: UpgradeStatus) {
        let Some((origin, version)) = self
            .upgrades
            .pending
            .lock()
            .unwrap()
            .as_ref()
            .map(|p| (p.origin.clone(), p.version))
        else {
            return;
        };
        match origin {
            Origin::Peer(request) => self.report_upgrade(&request, status),
            Origin::Latest(_) => self.release_status(version, status),
        }
    }

    /// Stops the tasks this agent runs for peers, for Upgrade now.
    fn stop_tasks_to_upgrade(&self) {
        for task in self.served.lock().unwrap().running.values_mut() {
            task.stop(TaskStop::Upgrade);
        }
    }

    /// Marks the pending upgrade as installing, so no request replaces it any more.
    fn begin_install(&self) -> Result<Version> {
        let mut pending = self.upgrades.pending.lock().unwrap();
        let pending = pending.as_mut().context("the upgrade was withdrawn")?;
        pending.installing = true;
        Ok(pending.version)
    }

    fn report_upgrade(&self, request: &Incoming, status: UpgradeStatus) {
        let (warn, text) = describe_status("This agent", &request.release(), &status);
        let text = if warn {
            format!("{text} (request from {})", request.name)
        } else {
            text
        };
        let report = Report {
            peer: request.addr.id,
            request_id: request.request_id,
            status,
        };
        let peers = self.peers.lock().unwrap();
        let mut attempts = self.upgrades.attempts.lock().unwrap();
        let boss = peers.get(&request.addr.id);
        if matches!(report.status, UpgradeStatus::Restarting)
            && let Some(version) = request.version
        {
            attempts.restart_peer = Some(RestartPeer {
                version,
                addr: boss.map_or_else(|| request.addr.clone(), |peer| peer.addr.clone()),
            });
        }
        let message = report.message();
        attempts.reports.push_back(report);
        if attempts.reports.len() > HISTORY_LIMIT {
            attempts.reports.pop_front();
        }
        self.note_upgrade(&mut attempts, warn, text);
        if let Some(peer) = boss {
            let _ = peer.tx.send(message);
        }
    }

    fn refuse_upgrade(&self, request: &Incoming, error: anyhow::Error) {
        let reason = crate::redact::redact(&format!("{error:#}")).0;
        self.report_upgrade(request, UpgradeStatus::Refused { reason });
    }

    fn note_release(&self, warn: bool, text: String) {
        self.note_upgrade(&mut self.upgrades.attempts.lock().unwrap(), warn, text);
    }

    fn release_status(&self, version: Version, status: UpgradeStatus) {
        let (warn, text) = describe_status("This agent", &format!("v{version}"), &status);
        self.note_release(warn, text);
    }

    async fn check_latest_release(&self, profile: &Profile) -> Result<()> {
        if !profile.reload()?.config.install_releases {
            return Ok(());
        }
        let Some(updater) = self.upgrades.updater.as_deref() else {
            self.note_release(
                true,
                "This agent was built from source, so it can't replace itself".into(),
            );
            return Ok(());
        };
        let current: Version = self.upgrades.version.parse()?;
        let version = updater.latest_release().await?;
        if version <= current || !profile.reload()?.config.install_releases {
            return Ok(());
        }
        // The tag workflow itself can make a release Latest before all its jobs and
        // the boss's asset checks pass. Don't let the four-hour poll bypass that hold.
        if let Some(source) = option_env!("PROOFKIN_RELEASE_REPO")
            && crate::repo_lessons::release_flow::manages(profile, source, version)?
        {
            return Ok(());
        }
        if let Err(pinned) = self.check_pin(version) {
            self.note_release(
                false,
                format!("Proofkin v{version} is available, but {pinned:#}"),
            );
            return Ok(());
        }

        self.note_release(
            false,
            format!("Proofkin v{version} is available (running v{current})"),
        );
        let result = self.upgrades.reserve_installation(
            Origin::Latest(Box::new(profile.clone())),
            version,
            false,
        );
        match result {
            Ok(reservation) => self.upgrade_when_idle(updater, reservation).await,
            Err(error) => {
                let reason = crate::redact::redact(&format!("{error:#}")).0;
                self.release_status(version, UpgradeStatus::Refused { reason });
            }
        }
        Ok(())
    }

    /// Installs the reserved upgrade at the agent's next idle moment, whatever release it
    /// is for by then, and reports why if it can't.
    async fn upgrade_when_idle(&self, updater: &dyn PeerUpdater, reservation: Reservation) {
        if let Err(error) = self.perform_upgrade(updater).await {
            let reason = crate::redact::redact(&format!("{error:#}")).0;
            self.report_pending(UpgradeStatus::Refused { reason });
        }
        drop(reservation);
    }

    async fn perform_upgrade(&self, updater: &dyn PeerUpdater) -> Result<()> {
        let deadline = IdleDeadline::new();
        let now = self.upgrades.installing_now();
        self.report_pending(UpgradeStatus::Waiting {
            instead_of: None,
            now,
        });
        let mut shutdown = self.shutdown.subscribe();
        let mut poll = tokio::time::interval(Duration::from_millis(200));
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut stopped_tasks = false;
        let _exclusive = loop {
            tokio::select! {
                biased;
                _ = shutdown.wait_for(|stopped| *stopped) => bail!("this agent stopped"),
                _ = tokio::time::sleep_until(deadline.instant) => bail!("this agent did not become idle within 6 hours"),
                _ = poll.tick() => {}
            }
            ensure!(
                !deadline.expired(),
                "this agent did not become idle within 6 hours"
            );
            let (origin, now, version) = self
                .upgrades
                .pending
                .lock()
                .unwrap()
                .as_ref()
                .map(|p| (p.origin.clone(), p.now, p.version))
                .context("the upgrade was withdrawn")?;
            self.check_pin(version)?;
            match origin {
                Origin::Peer(request) => ensure!(
                    self.allows_request(&request),
                    "upgrade permission was withdrawn"
                ),
                Origin::Latest(profile) => ensure!(
                    profile.reload()?.config.install_releases,
                    "installing new releases was turned off"
                ),
            }
            if now && !stopped_tasks {
                stopped_tasks = true;
                self.stop_tasks_to_upgrade();
            }
            if let Some(exclusive) = self.upgrades.try_idle() {
                break exclusive;
            }
        };
        let version = self.begin_install()?;
        self.report_pending(UpgradeStatus::Installing);
        // Stuck in it, this agent would refuse the steps that no longer wait for it (#4163).
        let limit = updater.install_limit();
        let Installed { restart, note } = tokio::time::timeout(limit, updater.install(version))
            .await
            .with_context(|| {
                format!(
                    "the installation didn't finish within {}; nothing was changed",
                    waited_text(limit.as_secs())
                )
            })??;
        self.report_pending(UpgradeStatus::Installed { note });
        if let Err(error) = restart() {
            let reason = crate::redact::redact(&format!("{error:#}")).0;
            self.report_pending(UpgradeStatus::RestartFailed { reason });
            return Ok(());
        }
        self.report_pending(UpgradeStatus::Restarting);
        self.upgrades.restarting.send_replace(true);
        // Keep task admission closed until the old agent stops.
        let _ = shutdown.wait_for(|stopped| *stopped).await;
        Ok(())
    }

    /// Takes a restart its owner asked for (`proofkin --upgrade`, through the sign-in service)
    /// once this agent is idle. Until then it waits, and says for what (#1800).
    fn service_restart_when_idle(
        &self,
        profile: &Profile,
    ) -> Result<Option<OwnedRwLockWriteGuard<()>>> {
        if !crate::service::restart_requested(profile, self.service)? {
            self.set_restart_wait(profile, None);
            return Ok(None);
        }
        let requested = crate::service::requested_restart(profile)?;
        let release = match requested.as_deref().map(str::trim).map(version) {
            None => {
                self.set_restart_wait(profile, None);
                return Ok(None);
            }
            Some(Some(release)) if release.to_string() != self.upgrades.version => release,
            // One for the release it runs, or one it can't read, waits for nothing: it is
            // taken, and dropped, at once.
            Some(_) => {
                self.set_restart_wait(profile, None);
                crate::service::take_restart_request(profile, &self.upgrades.version)?;
                return Ok(None);
            }
        };
        let wait = |waits_for| RestartWait {
            version: release.to_string(),
            waits_for,
        };
        let Some(exclusive) = self.upgrades.try_idle() else {
            let mut waits_for = self.upgrades.busy.counted();
            if waits_for.is_empty() {
                waits_for.push("other work".to_owned());
            }
            self.set_restart_wait(profile, Some(wait(waits_for)));
            return Ok(None);
        };
        if crate::service::take_restart_request(profile, &self.upgrades.version)? {
            self.set_restart_wait(profile, Some(wait(Vec::new())));
            Ok(Some(exclusive))
        } else {
            self.set_restart_wait(profile, None);
            Ok(None)
        }
    }

    /// Says, to the page, the terminal and `proofkin peers list`, what a restart its owner
    /// asked for waits for, if one does (#1800).
    fn set_restart_wait(&self, profile: &Profile, wait: Option<RestartWait>) {
        let begun = wait.is_some() && !self.upgrades.restart_waits();
        let changed = self.upgrades.restart_wait.send_if_modified(|now| {
            if *now == wait {
                return false;
            }
            now.clone_from(&wait);
            true
        });
        if !changed {
            return;
        }
        let path = restart_wait_path(profile);
        let kept = match &wait {
            Some(wait) => serde_json::to_vec(wait)
                .map_err(anyhow::Error::from)
                .and_then(|bytes| crate::store::write_atomic_private(&path, &bytes)),
            None => match fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
                _ => Ok(()),
            },
        };
        if let Err(error) = kept {
            eprintln!("could not keep what the restart waits for: {error:#}");
        }
        let _ = self.events.send(Event::RestartWait { wait, begun });
    }

    pub(super) async fn watch_peer_upgrades(self: Arc<Self>) {
        let Some(profile) = self.upgrades.profile.as_ref() else {
            return;
        };
        // What a restart waited for before this agent started is over.
        let _ = fs::remove_file(restart_wait_path(profile));
        let mut shutdown = self.shutdown.subscribe();
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        let mut next_release_check = None;
        let mut release_checks = JoinSet::new();
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = shutdown.wait_for(|stopped| *stopped) => return,
                _ = tick.tick() => {}
            }
            match self.service_restart_when_idle(profile) {
                Ok(Some(_exclusive)) => {
                    println!(
                        "Restarting profile '{}' through its sign-in service",
                        profile.name
                    );
                    self.upgrades.restarting.send_replace(true);
                    // Keep task admission closed until the old agent stops.
                    let _ = shutdown.wait_for(|stopped| *stopped).await;
                    return;
                }
                Ok(None) => {}
                Err(error) => eprintln!("could not handle the service restart request: {error:#}"),
            }
            let saved = profile.trust().unwrap_or_default();
            let config = profile.reload();
            let automatic = config.as_ref().is_ok_and(|p| p.config.upgrade_peers);
            // No agent follows a version that may still go back.
            let offers = version(&self.upgrades.version).is_none_or(|running| {
                matches!(
                    crate::upgrade::deploys::holds_requests(profile, running),
                    Ok(false)
                )
            });
            if let Ok(saved) = &config {
                *self.upgrades.drain_after.lock().unwrap() = saved.config.upgrade_drain();
                *self.upgrades.round_drain_after.lock().unwrap() =
                    saved.config.upgrade_round_drain();
                if saved.config.plan_model_refusal_minutes.is_some() {
                    *self.model_refusal_wait.lock().unwrap() = saved.config.model_refusal_wait();
                }
            }
            let install_releases = config.is_ok_and(|p| p.config.install_releases);
            if let Some(Err(error)) = release_checks.try_join_next() {
                eprintln!("automatic release check stopped unexpectedly: {error}");
            }
            if !install_releases {
                next_release_check = None;
            } else if release_checks.is_empty()
                && next_release_check.is_none_or(|next| Instant::now() >= next)
            {
                next_release_check = Some(Instant::now() + RELEASE_CHECK_INTERVAL);
                // A slow release lookup must not hold up peer commands or service restarts.
                let inner = self.clone();
                let profile = profile.clone();
                release_checks.spawn(async move {
                    if let Err(error) = inner.check_latest_release(&profile).await {
                        let reason = crate::redact::redact(&format!("{error:#}")).0;
                        inner.note_release(
                            true,
                            format!("Could not check for new Proofkin releases: {reason}"),
                        );
                    }
                });
            }
            {
                let live = self.trust.lock().unwrap();
                for (id, peer) in self.peers.lock().unwrap().iter_mut() {
                    let allowed =
                        live.get(id).is_some() && saved.get(id).is_some_and(|p| p.can_upgrade);
                    if peer.advertised_upgrade != allowed
                        && peer.tx.send(Message::UpgradePermission { allowed }).is_ok()
                    {
                        peer.advertised_upgrade = allowed;
                    }
                    if automatic
                        && offers
                        && live.get(id).is_some()
                        && saved.get(id).is_some()
                        && peer.can_upgrade
                    {
                        let _ = self.ask_upgrade(*id, peer, AskedBy::Setting, false, 0);
                    }
                }
            }
            self.read_upgrade_commands(profile);
            // Notes a drain in the feed as soon as a request has waited long enough.
            self.upgrade_waits();
            if offers {
                self.resume_upgrade_retries();
            }
        }
    }

    fn read_upgrade_commands(self: &Arc<Self>, profile: &Profile) {
        let Ok(entries) = fs::read_dir(inbox(profile)) else {
            return;
        };
        for entry in entries.flatten() {
            let file = entry.path();
            if file.extension().is_none_or(|ext| ext != "request") {
                continue;
            }
            let command = fs::read(&file)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Command>(&bytes).ok());
            if fs::remove_file(&file).is_err() {
                continue;
            }
            let Some(command) = command.filter(|c| crate::runs::unix_now() <= c.expires) else {
                continue;
            };
            let error = self
                .request_peer_upgrade(&command.peer, false)
                .err()
                .map(|error| format!("{error:#}"));
            let saved = serde_json::to_vec(&error)
                .map_err(anyhow::Error::from)
                .and_then(|bytes| {
                    crate::store::write_atomic_private(&file.with_extension("reply"), &bytes)
                });
            if let Err(error) = saved {
                eprintln!("could not answer the peer upgrade command: {error:#}");
            }
        }
    }
}

fn order(status: &UpgradeStatus) -> u8 {
    match status {
        UpgradeStatus::Waiting { .. } => 1,
        UpgradeStatus::Installing => 2,
        UpgradeStatus::Installed { .. } => 3,
        _ => 4,
    }
}

/// How long an upgrade request has waited, in the feed's words.
/// How long something waited, as the feed and a step's card say it: "less than a minute",
/// "25 min", "3 h", "3 h 10 min".
pub(crate) fn waited_text(secs: u64) -> String {
    let minutes = secs / 60;
    match (minutes / 60, minutes % 60) {
        (0, 0) => "less than a minute".into(),
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

fn describe_status(name: &str, version: &str, status: &UpgradeStatus) -> (bool, String) {
    let clean = |why: &str| {
        why.chars()
            .filter(|c| !c.is_control())
            .take(1000)
            .collect::<String>()
    };
    let (warn, action) = match status {
        UpgradeStatus::Waiting { now: true, .. } => (
            false,
            format!("is stopping its tasks to upgrade to {version} now"),
        ),
        UpgradeStatus::Waiting {
            instead_of: Some(earlier),
            ..
        } => (
            false,
            format!(
                "will upgrade to {version} when idle (instead of v{})",
                clean(earlier)
            ),
        ),
        UpgradeStatus::Waiting { .. } => (false, format!("will upgrade to {version} when idle")),
        UpgradeStatus::Installing => (false, format!("is installing {version}")),
        UpgradeStatus::Refused { reason } => (
            true,
            format!("refused the upgrade to {version}: {}", clean(reason)),
        ),
        UpgradeStatus::Installed { note: Some(note) } if !note.trim().is_empty() => {
            (false, format!("upgraded to {version}; {}", clean(note)))
        }
        UpgradeStatus::Installed { .. } => (false, format!("upgraded to {version}")),
        UpgradeStatus::Restarting => (false, format!("is restarting on {version}")),
        UpgradeStatus::RestartFailed { reason } => (
            true,
            format!(
                "upgraded to {version} but could not restart: {}",
                clean(reason)
            ),
        ),
    };
    (warn, format!("{name} {action}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentConfig, Network, SecretKey};

    struct NoInstall;

    #[async_trait::async_trait]
    impl PeerUpdater for NoInstall {
        async fn install(&self, _: Version) -> Result<Installed> {
            panic!("the agent never became idle")
        }
    }

    #[tokio::test]
    async fn deploying_a_release_waits_for_idle_and_reserves_before_the_fake_install() {
        struct Recorder(mpsc::UnboundedSender<String>);

        #[async_trait::async_trait]
        impl PeerUpdater for Recorder {
            async fn latest_release(&self) -> Result<Version> {
                "1.2.4".parse()
            }

            async fn check(&self, version: Version, manifest: &str) -> Result<()> {
                assert_eq!(version.to_string(), "1.2.4");
                ensure!(manifest == "sums", "another SHA256SUMS");
                Ok(())
            }

            async fn install(&self, version: Version) -> Result<Installed> {
                self.0.send(format!("install {version}"))?;
                let log = self.0.clone();
                Ok(Installed {
                    note: None,
                    restart: Box::new(move || {
                        log.send("restart".into())?;
                        Ok(())
                    }),
                })
            }
        }

        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        profile.save().unwrap();
        let (log, mut events) = mpsc::unbounded_channel();
        let mut config = AgentConfig::new("boss", SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.upgrade_profile = Some(profile.clone());
        config.version = "1.2.3".into();
        config.updater = Some(Arc::new(Recorder(log.clone())));
        let (boss, _events) = Agent::bind(config).await.unwrap();
        let version = "1.2.4".parse().unwrap();
        let busy = boss.try_work_in_progress().unwrap();
        let mut reserve = || {
            log.send("checkpoint".into())?;
            Ok(())
        };
        boss.deploy_release(version, "sums", &mut reserve)
            .await
            .unwrap();
        drop(busy);
        profile
            .set_upgrade_pin(Some("1.2.3".parse().unwrap()))
            .unwrap();
        assert!(
            boss.deploy_release(version, "sums", &mut reserve)
                .await
                .is_err()
        );
        profile.set_upgrade_pin(None).unwrap();
        assert!(
            boss.deploy_release("1.2.5".parse().unwrap(), "sums", &mut reserve)
                .await
                .is_err()
        );
        // The upgrade source is a mirror with other files: hold before the checkpoint.
        assert!(
            boss.deploy_release(version, "other", &mut reserve)
                .await
                .is_err()
        );
        assert!(events.is_empty());
        let deploy = boss.deploy_release(version, "sums", &mut reserve);
        tokio::pin!(deploy);
        assert!(futures_util::poll!(&mut deploy).is_pending());
        assert!(boss.restarting());
        assert_eq!(events.try_recv().unwrap(), "checkpoint");
        assert_eq!(events.try_recv().unwrap(), "install 1.2.4");
        assert_eq!(events.try_recv().unwrap(), "restart");
        assert!(boss.try_work_in_progress().is_err());
        boss.shutdown().await;
        deploy.await.unwrap();
    }

    /// Release `latest`, whose binary runs.
    struct Latest {
        latest: Mutex<&'static str>,
        log: mpsc::UnboundedSender<String>,
    }

    impl Latest {
        fn installed(&self, what: String) -> Result<Installed> {
            self.log.send(what)?;
            let log = self.log.clone();
            Ok(Installed {
                note: None,
                restart: Box::new(move || Ok(log.send("restart".into())?)),
            })
        }
    }

    #[async_trait::async_trait]
    impl PeerUpdater for Latest {
        async fn latest_release(&self) -> Result<Version> {
            self.latest.lock().unwrap().parse()
        }

        async fn install(&self, version: Version) -> Result<Installed> {
            self.installed(format!("install {version}"))
        }

        async fn go_back(&self, from: Version, to: Version) -> Result<Installed> {
            self.installed(format!("go back {from} to {to}"))
        }
    }

    /// A boss on `version`, whose latest release is v1.2.4, with what its updater does.
    async fn boss_on(
        version: &str,
        profile: &Profile,
    ) -> (Agent, Arc<Latest>, mpsc::UnboundedReceiver<String>) {
        let (log, events) = mpsc::unbounded_channel();
        let updater = Arc::new(Latest {
            latest: Mutex::new("1.2.4"),
            log,
        });
        let mut config = AgentConfig::new("boss", SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.upgrade_profile = Some(profile.clone());
        config.version = version.into();
        config.updater = Some(updater.clone());
        let (boss, _events) = Agent::bind(config).await.unwrap();
        (boss, updater, events)
    }

    #[tokio::test]
    async fn an_automatic_upgrade_passes_over_a_failed_version_and_installs_a_later_one() {
        use crate::upgrade::deploys;

        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        profile.save().unwrap();
        let failed = "1.2.4".parse().unwrap();
        deploys::fail(&profile, failed, deploys::Kind::Start, "exit code: 1").unwrap();
        let (boss, updater, mut events) = boss_on("1.2.3", &profile).await;
        let said = |boss: &Agent| {
            let notes = boss.upgrade_activity().into_iter();
            notes.map(|note| note.text).collect::<Vec<_>>().join("\n")
        };

        tokio::time::pause();
        profile.set_install_releases(true).unwrap();
        let passed_over = async {
            while !said(&boss).contains("v1.2.4 isn't installed again") {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(60), passed_over)
            .await
            .expect("it says why it passes over the version");
        assert!(
            said(&boss).contains("v1.2.4 didn't start: exit code: 1"),
            "{}",
            said(&boss)
        );
        let four_hours = Duration::from_secs(4 * 3600);
        let again = tokio::time::timeout(four_hours * 2, events.recv()).await;
        assert!(again.is_err(), "it installed {again:?}");

        *updater.latest.lock().unwrap() = "1.2.5";
        let later = tokio::time::timeout(four_hours * 2, events.recv()).await;
        assert_eq!(later.unwrap().unwrap(), "install 1.2.5");
        tokio::time::resume();
        boss.shutdown().await;
    }

    #[tokio::test]
    async fn a_boss_asks_older_peers_by_itself_only_once_its_new_version_passed_its_check() {
        use crate::upgrade::deploys;

        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        profile.save().unwrap();
        profile.set_upgrade_peers(true).unwrap();
        let worker = SecretKey::generate().public();
        let trusted = crate::TrustedPeer {
            name: "worker".into(),
            id: worker,
            addrs: Default::default(),
            can_delegate: false,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: 0,
            access: crate::Access::ReadOnly,
            shares: Vec::new(),
            m365: None,
            own: false,
            github: None,
            agents: Vec::new(),
        };
        profile
            .update_trust(|trust| {
                trust.allow(trusted.clone());
                Ok(())
            })
            .unwrap();
        let [old, new] = ["1.2.3", "1.2.4"].map(|text| version(text).unwrap());
        deploys::try_version(&profile, new, old).unwrap();
        let (boss, _, _events) = boss_on("1.2.4", &profile).await;
        boss.inner.trust.lock().unwrap().allow(trusted);
        let mut sent = crate::agent::connections::tests::connected_peer(&boss, worker, 1);
        {
            let mut peers = boss.inner.peers.lock().unwrap();
            let handle = peers.get_mut(&worker).unwrap();
            handle.version = Some("1.2.3".into());
            handle.can_upgrade = true;
        }
        tokio::time::pause();
        let minute = Duration::from_secs(60);
        let early = tokio::time::timeout(minute, next_ask(&mut sent)).await;
        assert!(early.is_err(), "it may still go back to v1.2.3");
        deploys::confirmed(&profile, new).unwrap();
        let asked = tokio::time::timeout(minute, next_ask(&mut sent)).await;
        assert!(asked.is_ok());
        tokio::time::resume();
        boss.shutdown().await;
    }

    #[tokio::test]
    async fn going_back_waits_for_idle_and_restarts_onto_the_version_before() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        profile.save().unwrap();
        let (boss, _, mut events) = boss_on("1.2.4", &profile).await;
        let (from, to) = ("1.2.4".parse().unwrap(), "1.2.3".parse().unwrap());
        let busy = boss.try_work_in_progress().unwrap();
        boss.go_back(from, to).await.unwrap();
        assert!(events.is_empty(), "a task still runs");
        drop(busy);
        let back = boss.go_back(from, to);
        tokio::pin!(back);
        assert!(futures_util::poll!(&mut back).is_pending());
        assert!(boss.restarting());
        assert_eq!(events.try_recv().unwrap(), "go back 1.2.4 to 1.2.3");
        assert_eq!(events.try_recv().unwrap(), "restart");
        assert!(boss.try_work_in_progress().is_err());
        boss.shutdown().await;
        back.await.unwrap();
    }

    struct ReleaseChecks(mpsc::UnboundedSender<Instant>);

    #[async_trait::async_trait]
    impl PeerUpdater for ReleaseChecks {
        async fn latest_release(&self) -> Result<Version> {
            self.0.send(Instant::now()).unwrap();
            Ok(env!("CARGO_PKG_VERSION").parse().unwrap())
        }

        async fn install(&self, _: Version) -> Result<Installed> {
            panic!("the latest release is already installed")
        }
    }

    #[tokio::test]
    async fn idle_release_checks_wait_for_opt_in_and_repeat_every_four_hours() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "worker").unwrap();
        let (checked, mut checks) = mpsc::unbounded_channel();
        let mut config = AgentConfig::new("worker", SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.upgrade_profile = Some(profile.clone());
        config.updater = Some(Arc::new(ReleaseChecks(checked)));
        let (worker, _events) = Agent::bind(config).await.unwrap();

        tokio::time::pause();
        let second = Duration::from_secs(1);
        let four_hours = Duration::from_secs(4 * 3600);
        assert!(tokio::time::timeout(second, checks.recv()).await.is_err());
        profile.set_install_releases(true).unwrap();
        let first = tokio::time::timeout(second, checks.recv())
            .await
            .unwrap()
            .unwrap();

        tokio::time::advance(four_hours - second).await;
        assert!(
            tokio::time::timeout(second / 2, checks.recv())
                .await
                .is_err()
        );
        let next = tokio::time::timeout(2 * second, checks.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(next - first >= four_hours);

        profile.set_install_releases(false).unwrap();
        tokio::time::advance(four_hours).await;
        assert!(tokio::time::timeout(second, checks.recv()).await.is_err());
        tokio::time::resume();
        worker.shutdown().await;
    }

    /// A peer refuses an upgrade because another proofkin process upgrades its install, as
    /// another agent of it does: the boss asks again after a short wait, a few times, and
    /// the feed says each retry and that it stopped. Other refusals aren't asked again.
    #[tokio::test]
    async fn the_boss_asks_again_after_a_try_again_refusal_and_stops_after_the_last_try() {
        let mut config = crate::agent::tests::local_peer("boss");
        config.version = "0.40.0".into();
        let (boss, _events) = Agent::bind(config).await.unwrap();
        let worker = SecretKey::generate().public();
        let mut sent = crate::agent::connections::tests::connected_peer(&boss, worker, 1);
        {
            let mut peers = boss.inner.peers.lock().unwrap();
            let handle = peers.get_mut(&worker).unwrap();
            handle.name = "worker".into();
            handle.version = Some("0.39.0".into());
            handle.can_upgrade = true;
        }
        async fn next_request(sent: &mut mpsc::UnboundedReceiver<Message>) -> u64 {
            loop {
                if let Message::UpgradeRequest { request_id, .. } = sent.recv().await.unwrap() {
                    return request_id;
                }
            }
        }
        let refuse = |request_id, reason: &str| {
            boss.inner.upgrade_status(
                worker,
                request_id,
                UpgradeStatus::Refused {
                    reason: reason.into(),
                },
            );
        };
        let busy = format!(
            r"C:\agents\bin\proofkin.exe {}",
            crate::upgrade::INSTALL_BUSY
        );

        tokio::time::pause();
        boss.request_peer_upgrade("worker").unwrap();
        refuse(next_request(&mut sent).await, &busy);
        for _ in 0..UPGRADE_RETRIES {
            let refused = Instant::now();
            let request_id = next_request(&mut sent).await;
            assert!(refused.elapsed() >= UPGRADE_RETRY_WAIT);
            refuse(request_id, &busy);
        }
        let wait = UPGRADE_RETRY_WAIT * 2;
        let asked_again = tokio::time::timeout(wait, next_request(&mut sent)).await;
        assert!(asked_again.is_err(), "it stopped asking");

        boss.request_peer_upgrade("worker").unwrap();
        let limited = "GitHub's limit on requests without a token from this network is used up for now; sign in the GitHub CLI (gh auth login) or set GH_TOKEN to use your account's limit, or try again then; nothing was changed";
        refuse(next_request(&mut sent).await, limited);
        let asked_again = tokio::time::timeout(wait, next_request(&mut sent)).await;
        assert!(asked_again.is_err(), "only 'try again' is retried");
        tokio::time::resume();

        let feed: Vec<_> = boss
            .upgrade_activity()
            .into_iter()
            .map(|note| (note.warn, note.text))
            .collect();
        let refused = format!("worker refused the upgrade to v0.40.0: {busy}");
        let mut expected = vec![
            (false, "Asked worker to upgrade to v0.40.0".to_owned()),
            (true, refused.clone()),
        ];
        for retry in 1..=UPGRADE_RETRIES {
            expected.extend([
                (
                    false,
                    format!(
                        "Will ask worker again to upgrade to v0.40.0 in 30 s (retry {retry} of 3): another proofkin process was upgrading its install"
                    ),
                ),
                (
                    false,
                    format!("Asked worker to upgrade to v0.40.0 (retry {retry} of 3)"),
                ),
                (true, refused.clone()),
            ]);
        }
        expected.extend([
            (
                true,
                "Stopped asking worker to upgrade to v0.40.0: another proofkin process was still upgrading its install after 3 retries".to_owned(),
            ),
            (false, "Asked worker to upgrade to v0.40.0".to_owned()),
            (
                true,
                format!("worker refused the upgrade to v0.40.0: {limited}"),
            ),
        ]);
        assert_eq!(feed, expected);
        boss.shutdown().await;
    }

    /// Issue #4742: a peer refuses a release's request as another proofkin process upgrades its
    /// install. The boss doesn't ask again by itself, also after its restart: the release does,
    /// once it has checked its permission.
    #[tokio::test]
    async fn a_releases_request_is_not_retried_without_the_release() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let config = || {
            let mut config = crate::agent::tests::local_peer("boss");
            config.version = "0.40.0".into();
            config.upgrade_profile = Some(profile.clone());
            config
        };
        let worker = SecretKey::generate().public();
        let connect = |boss: &Agent| {
            let sent = crate::agent::connections::tests::connected_peer(boss, worker, 1);
            let mut peers = boss.inner.peers.lock().unwrap();
            let handle = peers.get_mut(&worker).unwrap();
            handle.name = "worker".into();
            handle.version = Some("0.39.0".into());
            handle.can_upgrade = true;
            sent
        };
        let (boss, _events) = Agent::bind(config()).await.unwrap();
        let mut sent = connect(&boss);
        boss.request_release_upgrade(&worker, 1).unwrap();
        let request = next_ask(&mut sent).await;
        let reason = format!("/agents/bin/proofkin {}", crate::upgrade::INSTALL_BUSY);
        boss.inner
            .upgrade_status(worker, request, UpgradeStatus::Refused { reason });
        let last = boss.upgrade_activity().pop().unwrap();
        assert!(last.warn && last.text.ends_with(crate::upgrade::INSTALL_BUSY));
        let wait = UPGRADE_RETRY_WAIT * 2;
        tokio::time::pause();
        let again = tokio::time::timeout(wait, next_ask(&mut sent)).await;
        assert!(again.is_err(), "the boss asked again by itself");
        tokio::time::resume();
        boss.shutdown().await;
        drop(boss);

        let (boss, _events) = Agent::bind(config()).await.unwrap();
        let mut sent = connect(&boss);
        tokio::time::pause();
        let again = tokio::time::timeout(wait, next_ask(&mut sent)).await;
        assert!(again.is_err(), "the restarted boss asked again by itself");
        tokio::time::resume();
        boss.request_release_upgrade(&worker, 1).unwrap();
        next_ask(&mut sent).await;
        boss.shutdown().await;
    }

    /// A boss whose peer "worker", on the release before, waits to upgrade and drains, running
    /// `running` steps, with what the boss sends it.
    async fn boss_of_draining(
        running: u32,
    ) -> (Agent, EndpointId, mpsc::UnboundedReceiver<Message>) {
        let mut config = crate::agent::tests::local_peer("boss");
        config.version = "0.40.0".into();
        let (boss, _events) = Agent::bind(config).await.unwrap();
        let worker = SecretKey::generate().public();
        let mut sent = crate::agent::connections::tests::connected_peer(&boss, worker, 1);
        {
            let mut peers = boss.inner.peers.lock().unwrap();
            let handle = peers.get_mut(&worker).unwrap();
            handle.name = "worker".into();
            handle.version = Some("0.39.0".into());
            handle.can_upgrade = true;
            handle.can_control = true;
        }
        runs_steps(&boss, worker, running);
        boss.set_upgrade_drain(Some(Duration::ZERO));
        boss.request_peer_upgrade("worker").unwrap();
        let request = next_ask(&mut sent).await;
        boss.inner.upgrade_status(worker, request, WAITS);
        (boss, worker, sent)
    }

    const WAITS: UpgradeStatus = UpgradeStatus::Waiting {
        instead_of: None,
        now: false,
    };

    /// The id of the next upgrade request among what the boss sends.
    async fn next_ask(sent: &mut mpsc::UnboundedReceiver<Message>) -> u64 {
        loop {
            if let Message::UpgradeRequest { request_id, .. } = sent.recv().await.unwrap() {
                return request_id;
            }
        }
    }

    /// `worker` says it runs `running` steps.
    fn runs_steps(boss: &Agent, worker: EndpointId, running: u32) {
        let mut peers = boss.inner.peers.lock().unwrap();
        peers.get_mut(&worker).unwrap().load = Some(crate::agent::PeerLoad {
            running,
            slots: 2,
            ..Default::default()
        });
    }

    /// What the card of a step pinned to the worker says while it waits for its upgrade.
    fn pinned_card(boss: &Agent) -> Option<String> {
        boss.upgrade_drains()["worker"].pinned_wait("worker")
    }

    /// Issue #4163: the steps pinned to a draining peer wait while steps run there, and for 30
    /// minutes after the last one ended; with no upgrade by then they start there, all of them:
    /// the first one to start doesn't make the next ones wait again.
    #[tokio::test]
    async fn the_steps_pinned_to_a_draining_peer_wait_until_30_minutes_after_its_last_step() {
        let (boss, worker, _sent) = boss_of_draining(2).await;
        let start = crate::runs::unix_now();
        let drain_at = |secs: u64| boss.inner.upgrade_waits_at(start + secs).1[&worker].clone();
        let card_at = |secs| drain_at(secs).pinned_wait("worker");
        let running = "waits for worker to upgrade to v0.40.0 (2 steps still run there)";
        assert_eq!(card_at(0).as_deref(), Some(running));
        assert_eq!(drain_at(3600).idle_since, None);

        runs_steps(&boss, worker, 0);
        let idle = "waits for worker to upgrade to v0.40.0 (no step runs there now; this one \
                    starts there anyway if no upgrade comes within 30 minutes)";
        assert_eq!(card_at(3600).as_deref(), Some(idle));
        assert_eq!(card_at(3600 + 1799).as_deref(), Some(idle));
        // A step the peer takes meanwhile starts its idle time again.
        runs_steps(&boss, worker, 1);
        assert_eq!(drain_at(3600 + 1799).idle_since, None);
        runs_steps(&boss, worker, 0);
        assert_eq!(card_at(5400).as_deref(), Some(idle));
        assert_eq!(card_at(5400 + 1799).as_deref(), Some(idle));

        assert_eq!(card_at(5400 + 1800), None, "they start there");
        runs_steps(&boss, worker, 1);
        assert_eq!(card_at(7201), None, "the next ones start too");
        let drain = drain_at(7201);
        assert!(drain.overdue && !drain.failed, "it still drains: {drain:?}");
        boss.shutdown().await;
    }

    /// Issue #4163: the steps pinned to a draining peer wait on while it is asked again after a
    /// "try again" refusal, and start once the last retry was refused, or once it refused for
    /// another reason; a peer that says it restarts keeps them waiting until it is gone.
    #[tokio::test]
    async fn the_steps_pinned_to_a_draining_peer_start_once_its_upgrade_failed_for_good() {
        let (boss, worker, mut sent) = boss_of_draining(0).await;
        let refused = |reason: &str| UpgradeStatus::Refused {
            reason: reason.into(),
        };
        let asked = |boss: &Agent| {
            let attempts = boss.inner.upgrades.attempts.lock().unwrap();
            attempts.asked[&worker.to_string()].request_id
        };
        let busy = format!("/agents/bin/proofkin {}", crate::upgrade::INSTALL_BUSY);
        tokio::time::pause();
        boss.inner
            .upgrade_status(worker, asked(&boss), refused(&busy));
        for _ in 0..UPGRADE_RETRIES {
            assert!(pinned_card(&boss).is_some(), "it is asked again");
            let request = next_ask(&mut sent).await;
            assert!(pinned_card(&boss).is_some(), "asked, it hasn't answered");
            boss.inner.upgrade_status(worker, request, refused(&busy));
        }
        assert!(boss.upgrade_drains()["worker"].failed, "no retry is left");
        assert_eq!(pinned_card(&boss), None);

        // A retry held back for a branch can fail to send when that branch is taken.
        boss.request_peer_upgrade("worker").unwrap();
        let request = next_ask(&mut sent).await;
        boss.inner.upgrade_status(worker, request, WAITS);
        let branches = boss.branch_holds(None);
        branches.set(vec![BranchHold {
            peer: "worker".into(),
            step: "ship".into(),
            source: "build".into(),
        }]);
        boss.inner.upgrade_status(worker, request, refused(&busy));
        tokio::time::sleep(UPGRADE_RETRY_WAIT * 2).await;
        assert!(boss.inner.upgrades.holds.holds(worker));
        assert!(pinned_card(&boss).is_some());
        boss.inner.upgrade_permission(worker, 1, false);
        drop(branches);
        assert_eq!(pinned_card(&boss), None);
        boss.inner.upgrade_permission(worker, 1, true);
        tokio::time::resume();

        // Asked anew, it waits to upgrade again, and refuses for another reason.
        boss.request_peer_upgrade("worker").unwrap();
        let request = next_ask(&mut sent).await;
        boss.inner.upgrade_status(worker, request, WAITS);
        assert!(pinned_card(&boss).is_some());
        let idle = "this agent did not become idle within 6 hours";
        boss.inner.upgrade_status(worker, request, refused(idle));
        assert!(boss.upgrade_drains()["worker"].failed);

        boss.request_peer_upgrade("worker").unwrap();
        let request = next_ask(&mut sent).await;
        boss.inner.upgrade_status(worker, request, WAITS);
        // Upgrade now replaces the waiting request. No task slips in before its answer.
        boss.set_upgrade_round_drain(Some(Duration::ZERO));
        boss.request_peer_upgrade_now("worker").unwrap();
        let replacement = asked(&boss);
        assert_ne!(replacement, request);
        assert!(pinned_card(&boss).is_some());
        assert!(boss.upgrade_waits()[&worker].rounds);
        boss.inner.upgrade_status(
            worker,
            replacement,
            UpgradeStatus::Waiting {
                instead_of: None,
                now: true,
            },
        );
        assert!(boss.upgrade_waits()[&worker].now);
        boss.inner
            .upgrade_status(worker, replacement, UpgradeStatus::Installing);
        boss.inner.upgrade_status(
            worker,
            replacement,
            UpgradeStatus::RestartFailed {
                reason: "could not restart".into(),
            },
        );
        assert_eq!(pinned_card(&boss), None);

        boss.request_peer_upgrade("worker").unwrap();
        let request = next_ask(&mut sent).await;
        boss.inner.upgrade_status(worker, request, WAITS);
        boss.inner
            .upgrade_status(worker, request, UpgradeStatus::Restarting);
        assert!(pinned_card(&boss).is_some(), "it is about to restart");
        boss.inner.peers.lock().unwrap().remove(&worker);
        assert!(boss.upgrade_drains().is_empty(), "gone, it drains no more");
        boss.shutdown().await;
    }

    /// Issue #4163: a step queued on a draining peer, such as one waiting for memory there, holds
    /// its upgrade off but doesn't run: the 30 minutes the steps pinned to the peer wait go on.
    /// Once it runs, they start again.
    #[tokio::test]
    async fn a_step_queued_on_a_draining_peer_doesnt_keep_its_pinned_steps_waiting() {
        use crate::llm::{LlmTask, Provider};
        use crate::protocol::{Origin, Phase, Progress};

        let (boss, worker, _sent) = boss_of_draining(0).await;
        let start = crate::runs::unix_now();
        let origin = Origin {
            run: Some("run".into()),
            plan: Some(7),
            step: Some("first".into()),
            task: None,
            repair: None,
        };
        let first = boss
            .send_task(
                worker,
                LlmTask::new(Provider::Copilot, "first"),
                Some(origin),
            )
            .unwrap();
        let says = |phase| {
            let progress = Progress::new(phase, "first");
            boss.inner.progress_from(worker, first.task_id(), progress);
        };
        let drain_at = |secs: u64| boss.inner.upgrade_waits_at(start + secs).1[&worker].clone();
        says(Phase::Running);
        assert_eq!((drain_at(0).running, drain_at(0).idle_since), (1, None));

        says(Phase::Queued);
        let drain = drain_at(60);
        assert_eq!(drain.running, 0);
        assert!(drain.idle_since.is_some(), "{drain:?}");
        let wait = boss.inner.upgrade_waits_at(start + 60).0[&worker].clone();
        assert_eq!((wait.running, wait.holds.len()), (1, 1), "it holds it off");
        says(Phase::Running);
        assert_eq!(drain_at(120).idle_since, None);
        says(Phase::Queued);
        assert!(drain_at(180).pinned_wait("worker").is_some());
        assert!(drain_at(180 + 1800).overdue);
        boss.shutdown().await;
    }

    /// Issue #4163: a peer asked again after a "try again" refusal answers once the steps pinned
    /// to it stopped waiting: the first of them, running there by then, doesn't make the next
    /// ones wait again.
    #[tokio::test]
    async fn a_retry_answered_after_the_idle_wait_keeps_the_pinned_steps_going() {
        let (boss, worker, mut sent) = boss_of_draining(0).await;
        let start = crate::runs::unix_now();
        let drain_at = |secs: u64| boss.inner.upgrade_waits_at(start + secs).1[&worker].clone();
        assert!(drain_at(0).pinned_wait("worker").is_some());
        let request = {
            let attempts = boss.inner.upgrades.attempts.lock().unwrap();
            attempts.asked[&worker.to_string()].request_id
        };
        tokio::time::pause();
        let busy = format!("/agents/bin/proofkin {}", crate::upgrade::INSTALL_BUSY);
        let refused = UpgradeStatus::Refused { reason: busy };
        boss.inner.upgrade_status(worker, request, refused);
        let retry = next_ask(&mut sent).await;
        assert!(drain_at(1799).pinned_wait("worker").is_some());
        assert!(drain_at(1800).overdue, "the first pinned step starts");
        runs_steps(&boss, worker, 1);
        boss.inner.upgrade_status(worker, retry, WAITS);
        let drain = drain_at(1801);
        assert!(drain.overdue && !drain.failed, "{drain:?}");
        assert_eq!(drain.pinned_wait("worker"), None);
        tokio::time::resume();
        boss.shutdown().await;
    }

    /// Issue #4163: a team step that waits for its members gave its slot back, so its peer counts
    /// it apart from its running tasks: another boss's keeps the pinned steps waiting too, and
    /// this boss's own counts once.
    #[tokio::test]
    async fn a_team_step_waiting_for_its_members_keeps_the_steps_pinned_to_its_peer_waiting() {
        use crate::protocol::{Origin, Phase, Progress};

        let (boss, worker, _sent) = boss_of_draining(0).await;
        let start = crate::runs::unix_now();
        let drain_at = |secs: u64| boss.inner.upgrade_waits_at(start + secs).1[&worker].clone();
        let team_waits = |team: u32| {
            let mut peers = boss.inner.peers.lock().unwrap();
            let load = peers.get_mut(&worker).unwrap().load.as_mut().unwrap();
            load.waiting.team = team;
        };
        team_waits(1);
        // The boss looks as the peer reports it, so the idle time ends then.
        assert_eq!((drain_at(0).running, drain_at(0).idle_since), (1, None));
        let drain = drain_at(3600);
        assert_eq!((drain.running, drain.idle_since), (1, None));
        assert!(drain.pinned_wait("worker").is_some());

        let origin = Origin {
            run: Some("run".into()),
            plan: Some(7),
            step: Some("first".into()),
            task: None,
            repair: None,
        };
        let task = crate::llm::LlmTask::new(crate::llm::Provider::Copilot, "first");
        let own = boss.send_task(worker, task, Some(origin)).unwrap();
        let progress = Progress::new(Phase::Running, "first");
        boss.inner.progress_from(worker, own.task_id(), progress);
        assert_eq!(drain_at(3600).running, 1, "its own team step counts once");
        team_waits(2);
        assert_eq!(drain_at(3600).running, 2);
        boss.shutdown().await;
    }

    /// Issue #4163: a peer whose connection drops while this boss waits to ask it again after a
    /// "try again" refusal goes on draining once it is back, with the times counted before; back
    /// on the upgrade, or with the retry not sent, it doesn't.
    #[tokio::test]
    async fn a_peer_that_reconnects_before_its_retry_goes_on_draining() {
        use crate::agent::connections::tests::connected_peer;

        let (boss, worker, _sent) = boss_of_draining(0).await;
        let hour = Duration::from_secs(3600);
        let since = crate::runs::unix_now() - hour.as_secs();
        let idle = since + 60;
        let request = {
            let mut attempts = boss.inner.upgrades.attempts.lock().unwrap();
            let asked = attempts.asked.get_mut(&worker.to_string()).unwrap();
            (asked.since, asked.idle_since) = (Some(since), Some(idle));
            asked.request_id
        };
        // Asked now, it would drain only an hour from now.
        boss.set_upgrade_drain(Some(hour));
        tokio::time::pause();
        let busy = format!("/agents/bin/proofkin {}", crate::upgrade::INSTALL_BUSY);
        let refused = || UpgradeStatus::Refused {
            reason: busy.clone(),
        };
        let leave = || {
            boss.inner.peers.lock().unwrap().remove(&worker);
            assert!(boss.upgrade_drains().is_empty(), "it is away");
        };
        let back = |conn: u64, release: &str| {
            let sent = connected_peer(&boss, worker, conn);
            let mut peers = boss.inner.peers.lock().unwrap();
            let handle = peers.get_mut(&worker).unwrap();
            handle.name = "worker".into();
            handle.version = Some(release.into());
            handle.can_upgrade = true;
            sent
        };
        boss.inner.upgrade_status(worker, request, refused());
        leave();
        let mut sent = back(2, "0.39.0");
        assert_eq!(boss.upgrade_drains()["worker"].idle_since, Some(idle));
        let retry = next_ask(&mut sent).await;
        assert_eq!(boss.upgrade_drains()["worker"].idle_since, Some(idle));
        boss.inner.upgrade_status(worker, retry, WAITS);
        assert_eq!(boss.upgrade_waits()[&worker].since, since);
        assert_eq!(boss.upgrade_drains()["worker"].idle_since, Some(idle));

        // Away when the retry is due, it isn't asked: its upgrade failed.
        boss.inner.upgrade_status(worker, retry, refused());
        leave();
        tokio::time::sleep(UPGRADE_RETRY_WAIT * 2).await;
        let _sent = back(3, "0.39.0");
        assert!(boss.upgrade_drains().is_empty());

        // Upgraded meanwhile, it has nothing to wait for.
        boss.set_upgrade_drain(Some(Duration::ZERO));
        boss.request_peer_upgrade("worker").unwrap();
        let request = {
            let attempts = boss.inner.upgrades.attempts.lock().unwrap();
            attempts.asked[&worker.to_string()].request_id
        };
        boss.inner.upgrade_status(worker, request, refused());
        leave();
        let _sent = back(4, "0.40.0");
        assert!(boss.upgrade_drains().is_empty());
        tokio::time::resume();
        boss.shutdown().await;
    }

    /// Issue #4163: the boss restarts while it waits to ask a peer again after a "try again"
    /// refusal: once the peer is back, still on its old release, the boss asks it again, going
    /// on with its count of retries. A peer that drained goes on draining meanwhile, with the
    /// times counted before; one that hadn't waited long enough doesn't.
    #[tokio::test]
    async fn a_retry_and_its_drain_go_on_after_the_boss_restarts() {
        use crate::agent::connections::tests::connected_peer;

        let worker = SecretKey::generate().public();
        let busy = format!("/agents/bin/proofkin {}", crate::upgrade::INSTALL_BUSY);
        let refused = || UpgradeStatus::Refused {
            reason: busy.clone(),
        };
        let connect = |boss: &Agent| {
            let sent = connected_peer(boss, worker, 1);
            let mut peers = boss.inner.peers.lock().unwrap();
            let handle = peers.get_mut(&worker).unwrap();
            handle.name = "worker".into();
            handle.version = Some("0.39.0".into());
            handle.can_upgrade = true;
            sent
        };
        for drains in [true, false] {
            let home = tempfile::tempdir().unwrap();
            let profile = Profile::open_in(home.path(), "boss").unwrap();
            let boss_config = || {
                let mut config = crate::agent::tests::local_peer("boss");
                config.version = "0.40.0".into();
                config.upgrade_profile = Some(profile.clone());
                config
            };
            let (boss, _events) = Agent::bind(boss_config()).await.unwrap();
            let mut sent = connect(&boss);
            boss.request_peer_upgrade("worker").unwrap();
            let request = next_ask(&mut sent).await;
            let now = crate::runs::unix_now();
            let (since, idle) = (now - if drains { 3 * 3600 } else { 60 }, now - 30);
            {
                let mut attempts = boss.inner.upgrades.attempts.lock().unwrap();
                let asked = attempts.asked.get_mut(&worker.to_string()).unwrap();
                (asked.since, asked.idle_since) = (Some(since), Some(idle));
            }
            boss.inner.upgrade_status(worker, request, refused());
            tokio::time::pause();
            let retry = next_ask(&mut sent).await;
            tokio::time::resume();
            boss.inner.upgrade_status(worker, retry, refused());
            boss.shutdown().await;
            drop(boss);

            let (boss, _events) = Agent::bind(boss_config()).await.unwrap();
            let mut sent = connect(&boss);
            let idle_since = || {
                let drain = boss.upgrade_drains().remove("worker");
                drain.map(|drain| drain.idle_since)
            };
            let kept = drains.then_some(Some(idle));
            assert_eq!(idle_since(), kept);
            tokio::time::pause();
            let back = Instant::now();
            let retry = next_ask(&mut sent).await;
            assert!(back.elapsed() >= UPGRADE_RETRY_WAIT);
            assert_eq!(idle_since(), kept, "asked, it hasn't answered");
            let feed = boss.upgrade_activity();
            assert_eq!(
                feed.last().unwrap().text,
                "Asked worker to upgrade to v0.40.0 (retry 2 of 3)"
            );
            boss.inner.upgrade_status(worker, retry, WAITS);
            assert_eq!(boss.upgrade_waits()[&worker].since, since);
            assert_eq!(idle_since(), kept);
            let again = tokio::time::timeout(UPGRADE_RETRY_WAIT * 2, next_ask(&mut sent)).await;
            assert!(again.is_err(), "it is asked once");
            tokio::time::resume();
            boss.shutdown().await;
        }
    }

    /// Issue #4163: a peer idle for 30 minutes with no look at its upgrade meanwhile, then said
    /// to run a step: the idle time ran out before that step, so the next pinned steps start too.
    #[tokio::test]
    async fn an_idle_wait_that_ran_out_unseen_counts_though_a_step_runs_by_the_next_look() {
        let (boss, worker, _sent) = boss_of_draining(0).await;
        let idle_since = boss.upgrade_drains()["worker"].idle_since.unwrap();
        runs_steps(&boss, worker, 1);
        let drain = boss.inner.upgrade_waits_at(idle_since + 1800).1[&worker].clone();
        assert!(drain.overdue, "{drain:?}");
        assert_eq!((drain.running, drain.idle_since), (1, None));
        assert_eq!(drain.pinned_wait("worker"), None);
        boss.shutdown().await;
    }

    /// Issue #4163: a request the peer, still running a step, waits on is replaced just before it
    /// has waited long enough to drain the peer. The drain starts on time, though the replacement
    /// isn't answered yet, and not before.
    #[tokio::test]
    async fn a_request_replaced_just_before_the_drain_time_still_drains_on_time() {
        let (boss, worker, _sent) = boss_of_draining(1).await;
        boss.set_upgrade_drain(Some(Duration::from_secs(3600)));
        let since = boss.upgrade_waits()[&worker].since;
        boss.request_peer_upgrade_now("worker").unwrap();
        let drain_at = |at| boss.inner.upgrade_waits_at(at).1.remove(&worker);
        assert_eq!(drain_at(since + 3599), None);
        let drain = drain_at(since + 3600).expect("it drains");
        assert!(drain.pinned_wait("worker").is_some());
        boss.shutdown().await;
    }

    /// Issue #4163: a peer idle as it accepts its upgrade request may report nothing more. The 30
    /// minutes its pinned steps wait count from then, though nothing looked at its upgrade since.
    #[tokio::test]
    async fn the_idle_wait_of_a_peer_idle_already_counts_from_its_answer() {
        let (boss, worker, _sent) = boss_of_draining(0).await;
        // Read as kept, without looking at the peer's upgrade.
        let idle_since = {
            let attempts = boss.inner.upgrades.attempts.lock().unwrap();
            attempts.asked[&worker.to_string()].idle_since
        };
        let answered = idle_since.expect("its idle time counts");
        let drain_at = |at| boss.inner.upgrade_waits_at(at).1[&worker].clone();
        assert!(drain_at(answered + 1800).overdue);
        boss.shutdown().await;
    }

    /// Issue #4163: an agent without an upgrade profile looks at a peer's upgrade only when it
    /// places a step or shows a card. The 30 minutes its pinned steps wait still count from when
    /// the peer said its last step ended, though nothing looked since.
    #[tokio::test]
    async fn the_idle_wait_counts_from_the_peers_report_not_from_the_next_look() {
        use crate::agent::tests::{grant, local_peer};

        let (mut boss, mut worker) = (local_peer("boss"), local_peer("worker"));
        boss.version = "0.40.0".into();
        worker.version = "0.39.0".into();
        worker.updater = Some(Arc::new(NoInstall));
        let share = crate::shares::DATA_SHARE;
        boss.trust
            .allow(grant("worker", worker.secret_key.public(), share));
        let mut allowed = grant("boss", boss.secret_key.public(), share);
        allowed.can_upgrade = true;
        worker.trust.allow(allowed);
        let (worker, _we) = Agent::bind(worker).await.unwrap();
        let (boss, _be) = Agent::bind(boss).await.unwrap();
        let _busy = worker.try_work_in_progress().unwrap();
        boss.connect(worker.addr()).await.unwrap();
        boss.set_upgrade_drain(Some(Duration::ZERO));

        async fn until(what: &str, done: impl Fn() -> bool) {
            tokio::time::timeout(Duration::from_secs(20), async {
                while !done() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{what}"));
        }
        until("it may be upgraded", || boss.peer_can_upgrade(worker.id())).await;
        boss.request_peer_upgrade("worker").unwrap();
        // Read as kept, without looking at the peer's upgrade.
        let idle_since = || {
            let attempts = boss.inner.upgrades.attempts.lock().unwrap();
            let asked = attempts.asked.get(&worker.id().to_string())?;
            asked.phase.as_ref().map(|_| asked.idle_since)
        };
        until("it waits to upgrade", || idle_since().is_some()).await;
        let report = |running: u32| {
            let load = serde_json::json!(
                {"type": "load", "running": running, "queued": 0, "slots": 2});
            let peers = worker.inner.peers.lock().unwrap();
            let tx = &peers[&boss.id()].tx;
            tx.send(serde_json::from_value(load).unwrap()).unwrap();
        };
        let runs = |running: u32| {
            let peers = boss.inner.peers.lock().unwrap();
            let load = peers[&worker.id()].load;
            load.is_some_and(|load| load.running == running)
        };
        report(1);
        until("its step runs", || runs(1) && idle_since() == Some(None)).await;
        report(0);
        until("its last step ended", || idle_since().flatten().is_some()).await;
        let ended = idle_since().flatten().unwrap();
        let drain_at = |at| boss.inner.upgrade_waits_at(at).1[&worker.id()].clone();
        assert!(drain_at(ended + 1799).pinned_wait("worker").is_some());
        assert_eq!(drain_at(ended + 1800).pinned_wait("worker"), None);
        boss.shutdown().await;
        worker.shutdown().await;
    }

    /// Someone asks a peer again while the boss waits to retry its "try again" refusal: the
    /// boss doesn't ask on top of that request, and the feed doesn't warn that it couldn't.
    #[tokio::test]
    async fn a_retry_waits_on_a_request_someone_made_meanwhile() {
        let mut config = crate::agent::tests::local_peer("boss");
        config.version = "0.40.0".into();
        let (boss, _events) = Agent::bind(config).await.unwrap();
        let worker = SecretKey::generate().public();
        let mut sent = crate::agent::connections::tests::connected_peer(&boss, worker, 1);
        {
            let mut peers = boss.inner.peers.lock().unwrap();
            let handle = peers.get_mut(&worker).unwrap();
            handle.name = "worker".into();
            handle.version = Some("0.39.0".into());
            handle.can_upgrade = true;
        }
        async fn next_request(sent: &mut mpsc::UnboundedReceiver<Message>) -> u64 {
            loop {
                if let Message::UpgradeRequest { request_id, .. } = sent.recv().await.unwrap() {
                    return request_id;
                }
            }
        }

        tokio::time::pause();
        boss.request_peer_upgrade("worker").unwrap();
        let busy = format!("/agents/bin/proofkin {}", crate::upgrade::INSTALL_BUSY);
        boss.inner.upgrade_status(
            worker,
            next_request(&mut sent).await,
            UpgradeStatus::Refused { reason: busy },
        );
        boss.request_peer_upgrade("worker").unwrap();
        boss.inner.upgrade_status(
            worker,
            next_request(&mut sent).await,
            UpgradeStatus::Waiting {
                instead_of: None,
                now: false,
            },
        );
        let asked_again =
            tokio::time::timeout(UPGRADE_RETRY_WAIT * 2, next_request(&mut sent)).await;
        assert!(asked_again.is_err(), "the retry wasn't sent");
        tokio::time::resume();

        let feed = boss.upgrade_activity();
        assert!(
            feed.iter()
                .all(|note| !note.text.starts_with("Could not ask")),
            "{feed:?}"
        );
        assert_eq!(
            feed.last().map(|note| note.text.as_str()),
            Some("worker will upgrade to v0.40.0 when idle"),
        );
        boss.shutdown().await;
    }

    /// Issue #2898: a peer waits to upgrade, held by the boss's plan step on it and by a pull
    /// request step's review round in progress there. The boss restarts: the wait keeps its
    /// start and both holds, though the new boss has rejoined none of its tasks yet. A round
    /// the boss sees end is let go; holds from before the restart go once the peer says it
    /// runs none of the boss's tasks.
    #[tokio::test]
    async fn an_upgrade_wait_keeps_its_start_and_what_holds_it_across_the_boss_restart() {
        use crate::llm::{LlmTask, Provider};
        use crate::protocol::{Origin, Phase, Progress, Waiting};
        use crate::pulls::retry::PullRef;
        use crate::step_activity::RoundLog;

        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let boss_config = || {
            let mut config = crate::agent::tests::local_peer("boss");
            config.version = "0.40.0".into();
            config.upgrade_profile = Some(profile.clone());
            config
        };
        let worker = SecretKey::generate().public();
        let connect = |boss: &Agent| {
            let sent = crate::agent::connections::tests::connected_peer(boss, worker, 1);
            let mut peers = boss.inner.peers.lock().unwrap();
            let handle = peers.get_mut(&worker).unwrap();
            handle.name = "worker".into();
            handle.version = Some("0.39.0".into());
            handle.can_upgrade = true;
            sent
        };
        let origin = |step: &str| Origin {
            run: Some("20261209-run".into()),
            plan: Some(2558),
            step: Some(step.into()),
            task: None,
            repair: None,
        };
        let pull = PullRef {
            number: 42,
            url: "https://github.com/o/r/pull/42".into(),
        };
        let round = |name: Option<&str>, waiting: Option<Waiting>| {
            let mut progress = Progress::new(Phase::PullRequest, "following its pull request");
            progress.pull = Some(pull.clone());
            progress.waiting = waiting;
            progress.log = Some(Box::new(RoundLog {
                round: name.map(Into::into),
                ..Default::default()
            }));
            progress
        };
        let step = HeldBy::Step {
            plan: Some(2558),
            step: "review".into(),
        };
        let held_round = |name: &str| HeldBy::Round {
            pull_request: 42,
            url: pull.url.clone(),
            round: name.into(),
        };

        let (boss, _events) = Agent::bind(boss_config()).await.unwrap();
        let mut sent = connect(&boss);
        let task = |step: &str| LlmTask::new(Provider::Copilot, step);
        let _review = boss
            .send_task(worker, task("review"), Some(origin("review")))
            .unwrap();
        let ship = boss
            .send_task(worker, task("ship"), Some(origin("ship")))
            .unwrap();
        boss.request_peer_upgrade("worker").unwrap();
        let request_id = loop {
            if let Message::UpgradeRequest { request_id, .. } = sent.recv().await.unwrap() {
                break request_id;
            }
        };
        boss.inner.upgrade_status(
            worker,
            request_id,
            UpgradeStatus::Waiting {
                instead_of: None,
                now: false,
            },
        );
        let since = crate::runs::unix_now() - 3 * 3600;
        boss.inner
            .upgrades
            .attempts
            .lock()
            .unwrap()
            .asked
            .get_mut(&worker.to_string())
            .unwrap()
            .since = Some(since);
        let holds = |boss: &Agent| {
            let wait = boss.upgrade_waits().remove(&worker).unwrap();
            (wait.since, wait.holds)
        };
        // Between its looks, the pull request step holds nothing.
        let between = round(Some("review round 1 of 3"), Some(Waiting::Github));
        boss.inner.progress_from(worker, ship.task_id(), between);
        assert_eq!(holds(&boss), (since, vec![step.clone()]));
        let working = round(Some("review round 1 of 3"), None);
        boss.inner.progress_from(worker, ship.task_id(), working);
        let both = vec![step.clone(), held_round("review round 1 of 3")];
        assert_eq!(holds(&boss), (since, both));
        boss.inner
            .progress_from(worker, ship.task_id(), round(None, Some(Waiting::Github)));
        assert_eq!(holds(&boss), (since, vec![step.clone()]), "the round ended");
        let working = round(Some("CI fix 1 of 2"), None);
        boss.inner.progress_from(worker, ship.task_id(), working);
        let both = vec![step.clone(), held_round("CI fix 1 of 2")];
        assert_eq!(holds(&boss), (since, both.clone()));
        boss.shutdown().await;
        drop(boss);

        let (boss, _events) = Agent::bind(boss_config()).await.unwrap();
        let _sent = connect(&boss);
        assert!(boss.inner.pending.lock().unwrap().is_empty());
        assert_eq!(holds(&boss), (since, both), "kept across the restart");
        boss.inner
            .peers
            .lock()
            .unwrap()
            .get_mut(&worker)
            .unwrap()
            .load = Some(crate::agent::PeerLoad {
            running: 1,
            yours: 0,
            ..Default::default()
        });
        assert_eq!(
            holds(&boss),
            (since, Vec::new()),
            "it runs none of the boss's"
        );
        boss.shutdown().await;
    }

    /// Issue #2898: after the boss restarts, a hold kept from before goes once the step or
    /// pull request it holds by is seen again and doesn't hold by it: its pull request runs
    /// another round, or waits between rounds, though another task of the boss's keeps the
    /// peer busy.
    #[test]
    fn a_kept_hold_goes_once_its_rejoined_step_says_it_ended() {
        let url = "https://github.com/o/r/pull/42".to_string();
        let round = |name: &str| HeldBy::Round {
            pull_request: 42,
            url: url.clone(),
            round: name.into(),
        };
        let other = HeldBy::Step {
            plan: Some(2558),
            step: "other".into(),
        };
        let mut asked = Asked {
            request_id: 1,
            observed: "0.39.0".parse().unwrap(),
            requested: "0.40.0".parse().unwrap(),
            at: 0,
            phase: None,
            previous_phase: None,
            since: None,
            now: false,
            drain_noted: false,
            round_drain_noted: false,
            holds: vec![other.clone(), round("review round 1 of 3")],
            idle_since: None,
            overdue: false,
            seen: HashSet::new(),
            retry: 0,
            release: false,
        };
        let known = |pull: bool| {
            let mut known = HashSet::from([step_key(Some(2558), "other")]);
            known.insert(step_key(Some(2558), "ship"));
            if pull {
                known.insert(format!("pull:{url}"));
            }
            known
        };
        // Rejoined, but its peer hasn't named its pull request yet: the kept round stays.
        let now = PeerHolds {
            live: vec![
                other.clone(),
                HeldBy::Step {
                    plan: Some(2558),
                    step: "ship".into(),
                },
            ],
            known: known(false),
            ..Default::default()
        };
        asked.hold(&now, false);
        assert!(asked.holds.contains(&round("review round 1 of 3")));
        // It runs round 2: round 1 goes.
        let now = PeerHolds {
            live: vec![other.clone(), round("review round 2 of 3")],
            known: known(true),
            ..Default::default()
        };
        assert!(asked.hold(&now, false));
        assert_eq!(asked.holds, [other.clone(), round("review round 2 of 3")]);
        // A fresh boss sees it wait between rounds: the kept round goes.
        asked.holds = vec![other.clone(), round("review round 1 of 3")];
        asked.seen.clear();
        let now = PeerHolds {
            live: vec![other.clone()],
            known: known(true),
            ..Default::default()
        };
        assert!(asked.hold(&now, false));
        assert_eq!(asked.holds, [other]);
    }

    /// Issue #2898: a pull request step's round starting or ending on a peer tells the boss's
    /// pages at once, so the peer's card and Settings say what holds its upgrade off without
    /// waiting for another change to the peer; the same report again tells them nothing.
    #[tokio::test]
    async fn a_round_starting_or_ending_on_a_peer_refreshes_what_holds_its_upgrade() {
        use crate::llm::{LlmTask, Provider};
        use crate::protocol::{Origin, Phase, Progress, Waiting};
        use crate::pulls::retry::PullRef;
        use crate::step_activity::RoundLog;

        let (boss, mut events) = Agent::bind(crate::agent::tests::local_peer("boss"))
            .await
            .unwrap();
        let worker = SecretKey::generate().public();
        let _sent = crate::agent::connections::tests::connected_peer(&boss, worker, 1);
        let origin = Origin {
            run: Some("20261209-run".into()),
            plan: Some(2558),
            step: Some("ship".into()),
            task: None,
            repair: None,
        };
        let ship = boss
            .send_task(
                worker,
                LlmTask::new(Provider::Copilot, "ship"),
                Some(origin),
            )
            .unwrap();
        let round = |name: Option<&str>, waiting: Option<Waiting>| {
            let mut progress = Progress::new(Phase::PullRequest, "following its pull request");
            progress.pull = Some(PullRef {
                number: 42,
                url: "https://github.com/o/r/pull/42".into(),
            });
            progress.waiting = waiting;
            progress.log = Some(Box::new(RoundLog {
                round: name.map(Into::into),
                ..Default::default()
            }));
            progress
        };
        let mut refreshed = || {
            let mut times = 0;
            while let Ok(event) = events.try_recv() {
                if matches!(event, Event::PeerBusy { id } if id == worker) {
                    times += 1;
                }
            }
            times
        };
        refreshed();

        let working = || round(Some("review round 1 of 3"), None);
        boss.inner.progress_from(worker, ship.task_id(), working());
        assert_eq!(refreshed(), 1, "the round started");
        boss.inner.progress_from(worker, ship.task_id(), working());
        assert_eq!(refreshed(), 0, "nothing changed");
        let between = round(Some("review round 1 of 3"), Some(Waiting::Github));
        boss.inner.progress_from(worker, ship.task_id(), between);
        assert_eq!(refreshed(), 1, "the round ended");
        boss.shutdown().await;
    }

    /// Issue #2898: a peer follows two pull requests whose rounds come one after another, so
    /// its upgrade waits with a round always in progress. The wait passes the round drain time,
    /// 3 hours from when it was first asked by default, not a minute before, and the feed says
    /// once that its rounds go to other members. As the boss hands each round on, the peer is
    /// told to stop it, the round leaves its holds at once, and the round's kept work and its
    /// model's answer come back for the member it goes to. Once both went, nothing of the
    /// boss's holds its upgrade off.
    #[tokio::test]
    async fn rounds_past_the_round_drain_go_with_their_kept_work_and_leave_the_holds() {
        use crate::agent::Delivered;
        use crate::llm::{LlmTask, Provider};
        use crate::protocol::{Origin, Phase, Progress};
        use crate::pulls::MovedRound;
        use crate::pulls::retry::PullRef;
        use crate::step_activity::RoundLog;
        use tokio::sync::oneshot;

        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let mut config = crate::agent::tests::local_peer("boss");
        config.version = "0.40.0".into();
        config.upgrade_profile = Some(profile);
        let (boss, _events) = Agent::bind(config).await.unwrap();
        let worker = SecretKey::generate().public();
        let mut sent = crate::agent::connections::tests::connected_peer(&boss, worker, 1);
        {
            let mut peers = boss.inner.peers.lock().unwrap();
            let handle = peers.get_mut(&worker).unwrap();
            handle.name = "worker".into();
            handle.version = Some("0.39.0".into());
            handle.can_upgrade = true;
        }
        let origin = |step: &str| Origin {
            run: Some("20261209-run".into()),
            plan: Some(2898),
            step: Some(step.into()),
            task: None,
            repair: None,
        };
        let pull = |number: u64| PullRef {
            number,
            url: format!("https://github.com/acme/app/pull/{number}"),
        };
        let round = |number: u64, name: &str| {
            let mut progress = Progress::new(Phase::PullRequest, "following its pull request");
            progress.pull = Some(pull(number));
            progress.log = Some(Box::new(RoundLog {
                round: Some(name.into()),
                ..Default::default()
            }));
            progress
        };
        let held = |number: u64, name: &str| HeldBy::Round {
            pull_request: number,
            url: pull(number).url,
            round: name.into(),
        };
        let moved = |head: &str, answer: &str| MovedRound {
            pending: None,
            unmatched: false,
            head: head.into(),
            check: None,
            threads: vec!["c1".into()],
            patch: format!("diff --git a/{head} b/{head}\n"),
            answer: Some(answer.into()),
            model: None,
            provider: None,
            continued: 0,
        };
        let task = |step: &str| LlmTask::new(Provider::Copilot, step);

        let (hand_a, handing_a) = oneshot::channel();
        let ship_a = boss
            .send_task(worker, task("ship-a"), Some(origin("ship-a")))
            .unwrap()
            .handing_over(handing_a);
        let (hand_b, handing_b) = oneshot::channel();
        let ship_b = boss
            .send_task(worker, task("ship-b"), Some(origin("ship-b")))
            .unwrap()
            .handing_over(handing_b);
        let (a, b) = (ship_a.task_id(), ship_b.task_id());
        boss.request_peer_upgrade("worker").unwrap();
        let request_id = loop {
            if let Message::UpgradeRequest { request_id, .. } = sent.recv().await.unwrap() {
                break request_id;
            }
        };
        boss.inner.upgrade_status(
            worker,
            request_id,
            UpgradeStatus::Waiting {
                instead_of: None,
                now: false,
            },
        );
        let waited = |secs: u64| {
            boss.inner
                .upgrades
                .attempts
                .lock()
                .unwrap()
                .asked
                .get_mut(&worker.to_string())
                .unwrap()
                .since = Some(crate::runs::unix_now() - secs);
        };
        // A's review round ends as B's CI fix starts, and A's next round starts before B's ends.
        boss.inner
            .progress_from(worker, a, round(1, "review round 1 of 3"));
        boss.inner
            .progress_from(worker, b, round(2, "CI fix 1 of 2"));
        boss.inner
            .progress_from(worker, a, round(1, "review round 2 of 3"));
        waited(3 * 3600 - 60);
        let wait = boss.upgrade_waits_by_name().remove("worker").unwrap();
        assert!(!wait.rounds, "not before 3 hours");
        assert_eq!(
            wait.holds,
            [held(1, "review round 2 of 3"), held(2, "CI fix 1 of 2")]
        );
        waited(3 * 3600);
        assert!(boss.upgrade_waits_by_name()["worker"].rounds);
        boss.upgrade_waits_by_name();
        let note = "worker has waited 3 h to upgrade to v0.40.0, so its pull request rounds go \
                    to other members of their squads that can push with the repository's own \
                    account";
        let notes = boss.upgrade_activity();
        assert_eq!(
            notes.iter().filter(|n| n.text == note).count(),
            1,
            "{notes:?}"
        );

        for (hand, ship, id, rest, kept) in [
            (
                hand_a,
                ship_a,
                a,
                vec![held(2, "CI fix 1 of 2")],
                moved("aaa111", "Answered the review"),
            ),
            (
                hand_b,
                ship_b,
                b,
                Vec::new(),
                moved("bbb222", "Fixed the build"),
            ),
        ] {
            let finished = tokio::spawn(ship.finish(|_| {}));
            hand.send(()).unwrap();
            loop {
                if let Message::TaskCancel { task_id } = sent.recv().await.unwrap() {
                    assert_eq!(task_id, id);
                    break;
                }
            }
            let wait = boss.upgrade_waits_by_name().remove("worker").unwrap();
            assert_eq!(
                wait.holds, rest,
                "it left the holds before its peer answered"
            );
            boss.inner.complete_pending(
                &worker,
                id,
                Ok(Delivered {
                    output: "stopped to move the step".into(),
                    round: Some(Box::new(kept.clone())),
                    ..Delivered::default()
                }),
            );
            let delivered = finished.await.unwrap().unwrap();
            assert_eq!(delivered.round.as_deref(), Some(&kept));
        }
        assert!(boss.upgrade_waits_by_name()["worker"].holds.is_empty());
        boss.shutdown().await;
    }

    #[tokio::test]
    async fn a_busy_agent_waits_six_hours_then_refuses_the_upgrade() {
        let boss = SecretKey::generate().public();
        let mut config = AgentConfig::new("worker", SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.trust.allow(crate::TrustedPeer {
            name: "boss".into(),
            id: boss,
            addrs: Default::default(),
            can_delegate: false,
            can_upgrade: true,
            can_control: false,
            paused: false,
            tasks_per_hour: 0,
            access: crate::Access::ReadOnly,
            shares: Vec::new(),
            m365: None,
            own: false,
            github: None,
            agents: Vec::new(),
        });
        let (worker, mut events) = Agent::bind(config).await.unwrap();
        let busy = worker.try_work_in_progress().unwrap();
        let request = Arc::new(Incoming {
            addr: EndpointAddr::new(boss),
            name: "boss".into(),
            request_id: 1,
            version: Some("1.0.0".parse().unwrap()),
            now: false,
        });
        tokio::time::pause();
        let inner = worker.inner.clone();
        let reservation = inner
            .upgrades
            .reserve_installation(Origin::Peer(request), "1.0.0".parse().unwrap(), false)
            .unwrap();
        let upgrade = tokio::spawn(async move {
            inner.upgrade_when_idle(&NoInstall, reservation).await;
        });
        loop {
            if matches!(events.recv().await.unwrap(), Event::PeerUpgrade(_)) {
                break;
            }
        }
        let six_hours = Duration::from_secs(6 * 3600);
        tokio::time::advance(six_hours - Duration::from_secs(1)).await;
        assert!(!upgrade.is_finished());
        tokio::time::advance(Duration::from_secs(1)).await;
        upgrade.await.unwrap();
        let feed = worker.upgrade_activity();
        assert!(
            feed.iter().any(|a| a.text.contains(
                "refused the upgrade to v1.0.0: this agent did not become idle within 6 hours"
            )),
            "{feed:?}"
        );
        drop(busy);
        tokio::time::resume();
        worker.shutdown().await;
    }

    /// Issue #2782: a peer's task that sets its work aside, as a pull request step does between
    /// its looks at its pull request, no longer holds an upgrade off. Taking it up again waits
    /// while the upgrade holds the agent idle, and goes on if the upgrade doesn't restart it;
    /// once the agent restarts, it never goes on, and the agent stays idle.
    #[tokio::test]
    async fn a_task_that_sets_its_work_aside_lets_an_upgrade_install_and_waits_for_it() {
        let (worker, _events) = Agent::bind(crate::agent::tests::local_peer("worker"))
            .await
            .unwrap();
        let upgrades = &worker.inner.upgrades;
        let work = upgrades.try_work(Some(WorkKind::PeerTask)).unwrap();
        let slot = WorkSlot::new(work);
        assert!(upgrades.try_idle().is_none(), "the task holds it busy");
        slot.set_aside();
        assert!(!slot.holds());
        let exclusive = upgrades.try_idle().expect("idle between its looks");
        let take_up = |slot: WorkSlot| {
            let inner = worker.inner.clone();
            tokio::spawn(async move { inner.upgrades.take_up(&slot).await })
        };
        let taken = take_up(slot.clone());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!taken.is_finished(), "it waits while the upgrade installs");
        drop(exclusive);
        tokio::time::timeout(Duration::from_secs(5), taken)
            .await
            .expect("it goes on once the upgrade fails")
            .unwrap();
        assert!(slot.holds());
        assert!(upgrades.try_idle().is_none(), "its look holds it busy");

        slot.set_aside();
        let exclusive = upgrades.try_idle().unwrap();
        let taken = take_up(slot.clone());
        upgrades.restarting.send_replace(true);
        drop(exclusive);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            !taken.is_finished(),
            "it never goes on once the agent restarts"
        );
        assert!(!slot.holds());
        assert!(upgrades.try_idle().is_some(), "the restart finds it idle");
        taken.abort();
        worker.shutdown().await;
    }

    /// Issue #3219: a pull request step stopped between its looks takes up its work again, at
    /// once, while it answers its requester, so an upgrade or a restart when idle waits for
    /// its answer; but not while an upgrade already holds the agent idle, which it doesn't wait
    /// for.
    #[tokio::test]
    async fn a_task_stopped_with_its_work_aside_holds_the_agent_busy_while_it_answers() {
        let (worker, _events) = Agent::bind(crate::agent::tests::local_peer("worker"))
            .await
            .unwrap();
        let upgrades = &worker.inner.upgrades;
        let slot = WorkSlot::new(upgrades.try_work(Some(WorkKind::PeerTask)).unwrap());
        slot.set_aside();
        let exclusive = upgrades.try_idle().unwrap();
        upgrades.try_take_up(&slot);
        assert!(!slot.holds(), "it doesn't wait for the upgrade");
        drop(exclusive);
        upgrades.try_take_up(&slot);
        assert!(slot.holds());
        assert!(
            upgrades.try_idle().is_none(),
            "its answer holds the upgrade off"
        );
        worker.shutdown().await;
    }
}
