use std::collections::{HashMap, HashSet, VecDeque};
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

use super::{Agent, Event, Inner, PeerHandle, PeerInfo, TaskStop};
use crate::Profile;
use crate::protocol::{Message, UpgradeStatus};
use crate::trust::TrustStore;
use crate::upgrade::{Installed, PeerUpdater, Version};

const ANSWER_WAIT: Duration = Duration::from_secs(10);
pub(super) const MAX_IDLE_WAIT: Duration = Duration::from_secs(6 * 3600);
const RELEASE_CHECK_INTERVAL: Duration = Duration::from_secs(4 * 3600);
const HISTORY_LIMIT: usize = 100;
const COMMAND_WAIT: Duration = Duration::from_secs(5);
pub(super) const UPGRADING: &str = "This agent is installing a Proofkin upgrade; try again shortly";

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
    profile: Option<Profile>,
    updater: Option<Arc<dyn PeerUpdater>>,
    pub(super) work: Arc<RwLock<()>>,
    active: Arc<AsyncMutex<()>>,
    /// The upgrade this agent waits to install; a request for a newer release changes it.
    pending: Arc<Mutex<Option<Pending>>>,
    /// How long a peer's upgrade request waits before this boss drains the peer.
    drain_after: Mutex<Option<Duration>>,
    attempts: Mutex<Attempts>,
    runtime: Handle,
    pub(super) restarting: watch::Sender<bool>,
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
    /// It stops its tasks to upgrade now.
    pub now: bool,
    /// It is idle and installing the release.
    pub installing: bool,
}

#[derive(Default, Deserialize, Serialize)]
struct Attempts {
    asked: HashMap<String, Asked>,
    // A changed announcement can replace `asked` while an earlier request is still in flight.
    #[serde(skip)]
    unanswered: HashMap<(EndpointId, u64), Instant>,
    automatic: HashSet<(EndpointId, Version, Version)>,
    history: VecDeque<UpgradeActivity>,
    // Keep reports through a disconnect and through the restart they announce.
    reports: VecDeque<Report>,
    // The allowlist can contain only the boss's ID, with no route to dial.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restart_peer: Option<RestartPeer>,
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
    /// When the peer was first asked, for a request that replaced one it was waiting on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since: Option<u64>,
    /// Upgrade now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    now: bool,
    /// The feed said the peer drains.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    drain_noted: bool,
}

impl Attempts {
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
        Self {
            version,
            profile,
            updater,
            work: Arc::default(),
            active: Arc::default(),
            pending: Arc::default(),
            drain_after: Mutex::new(drain_after),
            attempts: Mutex::new(attempts),
            runtime: Handle::current(),
            restarting: watch::Sender::new(false),
        }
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

    /// Do not queue a writer: accepted work can still need to take another read lock.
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
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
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

    /// Upgrade now: ask an older connected peer that lets this agent control it to stop the
    /// tasks it runs and install this agent's release without waiting for an idle moment.
    pub fn request_peer_upgrade_now(&self, name_or_id: &str) -> Result<()> {
        self.inner.request_peer_upgrade(name_or_id, true)
    }

    /// The upgrade requests connected peers accepted and haven't finished, by peer. The
    /// feed says once when one starts draining.
    pub fn upgrade_waits(&self) -> HashMap<EndpointId, UpgradeWait> {
        self.inner.upgrade_waits()
    }

    /// The connected peers no new squad, `#any` or fallback step goes to because their
    /// upgrade request waited past the drain time, by name, with why.
    pub fn upgrade_drains(&self) -> HashMap<String, String> {
        let waits = self.inner.upgrade_waits();
        let peers = self.inner.peers.lock().unwrap();
        waits
            .into_iter()
            .filter(|(_, wait)| wait.draining)
            .filter_map(|(id, wait)| {
                let name = peers.get(&id)?.name.clone();
                Some((name, format!("draining to upgrade to v{}", wait.version)))
            })
            .collect()
    }

    /// Drains a peer whose upgrade request waited `after` (never with `None`), until its
    /// profile's setting says otherwise.
    pub fn set_upgrade_drain(&self, after: Option<Duration>) {
        *self.inner.upgrades.drain_after.lock().unwrap() = after;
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
        let observed = self
            .inner
            .peers
            .lock()
            .unwrap()
            .get(&peer)?
            .version
            .clone()?;
        let attempts = self.inner.upgrades.attempts.lock().unwrap();
        let asked = attempts
            .asked
            .get(&peer.to_string())
            .filter(|a| attempts.pending(peer, a) && Some(a.observed) == version(&observed))?;
        match asked.phase.as_ref()? {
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

    /// Held through local task execution and plan bookkeeping, not just model calls.
    pub async fn work_in_progress(&self) -> OwnedRwLockReadGuard<()> {
        loop {
            self.wait_online().await;
            let work = self.inner.upgrades.work.clone().read_owned().await;
            if !self.standby() {
                return work;
            }
        }
    }

    /// Keep a starting task from racing the swap, without waiting behind it.
    pub fn try_work_in_progress(&self) -> Result<OwnedRwLockReadGuard<()>> {
        ensure!(!self.inner.upgrades.installing_now(), "{UPGRADING}");
        let work = self
            .inner
            .upgrades
            .work
            .clone()
            .try_read_owned()
            .map_err(|_| anyhow::anyhow!("{UPGRADING}"))?;
        self.inner.controls.admit_new_work()?;
        Ok(work)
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

fn version(text: &str) -> Option<Version> {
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
        let _ = self.events.send(Event::PeerUpgrade(activity));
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
    /// (`proofkin plans upgrade-pin`).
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
        Ok(())
    }

    fn request_peer_upgrade(self: &Arc<Self>, name_or_id: &str, now: bool) -> Result<()> {
        let peers = self.peers.lock().unwrap();
        let (&id, peer) = peers
            .iter()
            .find(|(id, peer)| peer.name == name_or_id || id.to_string() == name_or_id)
            .with_context(|| format!("{name_or_id} is not connected"))?;
        self.ask_upgrade(id, peer, false, now)
    }

    fn ask_upgrade(
        self: &Arc<Self>,
        id: EndpointId,
        peer: &PeerHandle,
        automatic: bool,
        now: bool,
    ) -> Result<()> {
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
        // A request the peer is waiting on: a newer one replaces it there and keeps its wait.
        let waiting = earlier
            .filter(|a| a.phase.is_some())
            .map(|a| (a.requested, a.since.unwrap_or(a.at), a.drain_noted));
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
        attempts.unanswered.insert((id, request_id), deadline);
        let at = crate::runs::unix_now();
        attempts.asked.insert(
            endpoint,
            Asked {
                request_id,
                observed,
                requested,
                at,
                phase: None,
                since: Some(waiting.map_or(at, |(_, since, _)| since)),
                now,
                drain_noted: waiting.is_some_and(|(_, _, noted)| noted),
            },
        );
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
        if let Some((earlier, since, _)) = waiting {
            text.push_str(&format!(
                "; its request for v{earlier} has waited {}",
                waited_text(at.saturating_sub(since))
            ));
        }
        self.note_upgrade(&mut attempts, false, text);
        self.watch_upgrade_answer(id, request_id, peer.name.clone(), deadline);
        Ok(())
    }

    fn upgrade_waits(&self) -> HashMap<EndpointId, UpgradeWait> {
        let drain = *self.upgrades.drain_after.lock().unwrap();
        let peers = self.peers.lock().unwrap();
        let mut attempts = self.upgrades.attempts.lock().unwrap();
        let now = crate::runs::unix_now();
        let mut waits = HashMap::new();
        let mut draining = Vec::new();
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
                .as_ref()
                .filter(|_| asked.observed == observed && attempts.pending(*id, asked))
            else {
                continue;
            };
            let since = asked.since.unwrap_or(asked.at);
            let waited = now.saturating_sub(since);
            let drains = drain.is_some_and(|after| waited >= after.as_secs());
            if drains && !asked.drain_noted {
                draining.push((endpoint, peer.name.clone(), asked.requested, waited));
            }
            waits.insert(
                *id,
                UpgradeWait {
                    version: asked.requested.to_string(),
                    since,
                    draining: drains,
                    now: matches!(phase, UpgradeStatus::Waiting { now: true, .. }),
                    installing: !matches!(phase, UpgradeStatus::Waiting { .. }),
                },
            );
        }
        for (endpoint, name, requested, waited) in draining {
            if let Some(asked) = attempts.asked.get_mut(&endpoint) {
                asked.drain_noted = true;
            }
            self.note_upgrade(
                &mut attempts,
                false,
                format!(
                    "{name} has waited {} to upgrade to v{requested} when idle, so it drains: no new squad, #any or fallback steps go to it until it upgrades",
                    waited_text(waited)
                ),
            );
        }
        waits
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

    pub(super) fn upgrade_status(&self, peer: EndpointId, request_id: u64, status: UpgradeStatus) {
        let Some(name) = self
            .peers
            .lock()
            .unwrap()
            .get(&peer)
            .map(|p| p.name.clone())
        else {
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
        match status {
            UpgradeStatus::Waiting { .. }
            | UpgradeStatus::Installing
            | UpgradeStatus::Installed { .. } => {
                asked.phase = Some(status);
            }
            _ => {
                attempts.asked.remove(&endpoint);
            }
        }
        self.note_upgrade(&mut attempts, warn, text);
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
        let Installed { restart, note } = updater.install(version).await?;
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

    fn service_restart_when_idle(
        &self,
        profile: &Profile,
    ) -> Result<Option<OwnedRwLockWriteGuard<()>>> {
        if !crate::service::restart_requested(profile, self.service)? {
            return Ok(None);
        }
        let Some(exclusive) = self.upgrades.try_idle() else {
            return Ok(None);
        };
        if crate::service::take_restart_request(profile, &self.upgrades.version)? {
            Ok(Some(exclusive))
        } else {
            Ok(None)
        }
    }

    pub(super) async fn watch_peer_upgrades(self: Arc<Self>) {
        let Some(profile) = self.upgrades.profile.as_ref() else {
            return;
        };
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
            if let Ok(saved) = &config {
                *self.upgrades.drain_after.lock().unwrap() = saved.config.upgrade_drain();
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
                        && live.get(id).is_some()
                        && saved.get(id).is_some()
                        && peer.can_upgrade
                    {
                        let _ = self.ask_upgrade(*id, peer, true, false);
                    }
                }
            }
            self.read_upgrade_commands(profile);
            // Notes a drain in the feed as soon as a request has waited long enough.
            self.upgrade_waits();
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
fn waited_text(secs: u64) -> String {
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
}
