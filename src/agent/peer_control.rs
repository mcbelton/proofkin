use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use iroh::EndpointId;
use tokio::sync::{mpsc, oneshot, watch};

use super::peer_upgrade::{IdleDeadline, MAX_IDLE_WAIT};
use super::{
    Agent, Delivered, Event, Inner, PauseSource, PeerHandle, TaskStop, dial, refused_task,
};
use crate::Profile;
use crate::audit::AuditLog;
use crate::profile::AvailabilityChoice;
use crate::protocol::{
    ControlOrigin, ControlScope, ControlState, ControlStatus, Message, PeerAvailability,
    PeerPauseReport, ResourceLimits, UpgradeStatus,
};
use crate::trust::TrustStore;
use crate::workers::Supervisor;

pub(super) const STANDBY: &str = "This agent is offline (standby)";
const CONTROL_ANSWER_WAIT: Duration = Duration::from_secs(5);

mod command;

pub(super) fn accept_in_standby(message: &Message, tx: &mpsc::UnboundedSender<Message>) -> bool {
    match message {
        Message::TaskRequest {
            task_id,
            task: _,
            origin: _,
            rank: _,
        }
        | Message::ApprovalRequest {
            task_id,
            title: _,
            text: _,
            preview: _,
            prototype: _,
            changes: _,
        } => {
            let _ = tx.send(refused_task(*task_id, STANDBY.into()));
            false
        }
        Message::UpgradeRequest {
            request_id,
            version: _,
        }
        | Message::UpgradeNow {
            request_id,
            version: _,
        } => {
            let _ = tx.send(Message::UpgradeStatus {
                request_id: *request_id,
                status: UpgradeStatus::Refused {
                    reason: STANDBY.into(),
                },
            });
            false
        }
        Message::RepoLinkRequest { request_id, ask: _ } => {
            let _ = tx.send(Message::RepoLinkAnswer {
                request_id: *request_id,
                answer: Box::new(crate::repo_new::LinkAnswer::refused(STANDBY)),
            });
            false
        }
        Message::RepoConnectRequest { request_id, ask: _ } => {
            let _ = tx.send(Message::RepoConnectAnswer {
                request_id: *request_id,
                answer: Box::new(crate::repo_connect::member::MemberAnswer::refused(STANDBY)),
            });
            false
        }
        Message::ControlRequest {
            request_id: _,
            state: _,
            now: _,
            origin: _,
        }
        | Message::ControlStatus {
            request_id: _,
            status: _,
        }
        | Message::ControlPermission {
            allowed: _,
            scope: _,
        }
        | Message::ControlAvailability { availability: _ }
        | Message::LimitsRequest {
            request_id: _,
            limits: _,
            reset: _,
        }
        | Message::LimitsStatus {
            request_id: _,
            limits: _,
            refused: _,
        }
        | Message::CapacityProposal { proposal: _ }
        | Message::AccountChallenge { nonce: _ }
        | Message::AccountProof {
            nonce: _,
            proof: _,
            error: _,
        }
        | Message::Load {
            running: _,
            queued: _,
            slots: _,
            yours: _,
            waiting: _,
            paused: _,
            machine: _,
            queue_limit: _,
            room: _,
            machine_withheld: _,
            folders: _,
            housekeeping: _,
            queue: _,
            queue_holds: _,
            check_holds: _,
            quota: _,
            tools: _,
        }
        | Message::Goodbye => true,
        // What its boss's runs need of its tasks' branches (#4182): the boss says it once on a
        // connection, which may outlast standby.
        Message::KeptSteps {
            task_ids,
            repairs,
            branches: _,
        } => task_ids.is_empty() && repairs.is_empty(),
        // Likewise said once, until it changes (#4732).
        Message::LessonsTended { repos: _, left: _ } => true,
        Message::LessonsCompactions {
            opened: _,
            followed: _,
        } => true,
        _ => false,
    }
}

pub(super) struct Controls {
    profile: Option<Profile>,
    /// Serializes transitions and holds the requester of the current pause or standby.
    pub(super) transition: Mutex<Option<EndpointId>>,
    pub(super) standby: watch::Sender<bool>,
    pub(super) work_stopped: watch::Sender<()>,
    labels: Mutex<HashMap<u64, String>>,
    next_label: AtomicU64,
    draining: AtomicBool,
    pub(super) worker_stopping: watch::Sender<bool>,
    drain: Mutex<Option<Drain>>,
    asked: Mutex<HashMap<(EndpointId, u64), Asked>>,
    /// Limits requests waiting for their peer's answer.
    limits_asked: Mutex<HashMap<(EndpointId, u64), LimitsReply>>,
    reports: Mutex<HashMap<EndpointId, (u64, ControlStatus)>>,
    workers: Mutex<Weak<Supervisor>>,
    /// Controlling bosses' latest proposals for this agent's limits, by the boss's name
    /// (#1114), for its owner to apply or dismiss.
    proposals: Mutex<BTreeMap<String, crate::capacity::Received>>,
}

type LimitsReply = oneshot::Sender<std::result::Result<ResourceLimits, String>>;

/// A peer's refusal of a limits request, in the peer's words (see
/// [`Agent::request_peer_limits`]): it answered, unlike one that is offline or too old.
#[derive(Debug)]
pub(crate) struct LimitsRefused(String);

impl std::fmt::Display for LimitsRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LimitsRefused {}

/// A limits request that was sent to its peer, by this name, without an answer: the peer may
/// have taken the limits. Any other error but [`LimitsRefused`] means that nothing was sent.
#[derive(Debug)]
pub(crate) struct LimitsUnanswered(String);

impl std::fmt::Display for LimitsUnanswered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} did not answer (an older release doesn't take limits requests)",
            self.0
        )
    }
}

impl std::error::Error for LimitsUnanswered {}

struct Request {
    peer: EndpointId,
    name: String,
    id: u64,
    state: ControlState,
    owner: bool,
    origin: Option<ControlOrigin>,
}

struct Drain {
    request: Request,
    deadline: IdleDeadline,
}

struct Asked {
    state: ControlState,
    now: bool,
    already_in_state: bool,
    first_report: Option<oneshot::Sender<ControlStatus>>,
    latest: watch::Sender<Option<ControlStatus>>,
}

struct ControlReply<'a> {
    controls: &'a Controls,
    request: (EndpointId, u64),
    first: oneshot::Receiver<ControlStatus>,
    latest: watch::Receiver<Option<ControlStatus>>,
    // The card and CLI leave the request in `asked` for activity reports.
    remove_on_drop: bool,
}

impl Drop for ControlReply<'_> {
    fn drop(&mut self) {
        if self.remove_on_drop {
            self.controls.asked.lock().unwrap().remove(&self.request);
        }
    }
}

impl Controls {
    /// The CLI can revoke permission between two polls of the machine settings.
    pub(super) fn ci_rust_allowed(&self) -> bool {
        match self.profile.as_ref().map(Profile::reload) {
            Some(Ok(profile)) => profile.config.install_ci_rust,
            Some(Err(error)) => {
                eprintln!("could not check permission to install CI's Rust: {error:#}");
                false
            }
            None => false,
        }
    }

    pub(super) fn new(profile: Option<Profile>) -> Self {
        Self {
            transition: Mutex::new(
                profile
                    .as_ref()
                    .and_then(|p| p.config.availability_requester),
            ),
            standby: watch::Sender::new(profile.as_ref().is_some_and(|p| p.config.standby)),
            work_stopped: watch::Sender::new(()),
            labels: Mutex::default(),
            next_label: AtomicU64::new(0),
            profile,
            draining: AtomicBool::new(false),
            worker_stopping: watch::Sender::new(false),
            drain: Mutex::default(),
            asked: Mutex::default(),
            limits_asked: Mutex::default(),
            reports: Mutex::default(),
            workers: Mutex::default(),
            proposals: Mutex::default(),
        }
    }

    pub(super) fn is_standby(&self) -> bool {
        *self.standby.borrow()
    }

    pub(super) fn admit_new_work(&self) -> Result<()> {
        ensure!(!self.is_standby(), "{STANDBY}");
        ensure!(
            !self.draining.load(Ordering::Acquire),
            "This agent is going offline when idle"
        );
        Ok(())
    }
}

impl Agent {
    /// Says in this agent's feed (and on its terminal) what happened to one of its
    /// digital workers; `warn` when it needs its owner's attention.
    pub fn report_worker_control(&self, warn: bool, text: String) {
        let _ = self.inner.events.send(Event::PeerControl { warn, text });
    }

    /// Says in this agent's feed what the command line and `owner`'s digital workers note about
    /// the workers' shared folders (see [`crate::workers::follow`]), looking every `every`, and
    /// has workers that couldn't follow a change of them try again, less often.
    pub fn watch_worker_folders(&self, owner: Profile, every: Duration) {
        const LOOKS_PER_RETRY: u32 = 15;
        let agent = self.clone();
        let since = crate::check_history::now_ms();
        tokio::spawn(async move {
            let mut shutdown = agent.inner.shutdown.subscribe();
            let mut reported = false;
            let mut retry_reported = false;
            for look in 0u32.. {
                if look.is_multiple_of(LOOKS_PER_RETRY) {
                    let of = owner.clone();
                    // Off the async threads: a worker's folders may be locked a while.
                    let retried =
                        tokio::task::spawn_blocking(move || crate::workers::follow::retry(&of))
                            .await
                            .map_err(anyhow::Error::from)
                            .and_then(|retried| retried);
                    match retried {
                        Ok(followed) => {
                            retry_reported = false;
                            for note in followed.notes() {
                                agent.report_worker_control(note.warn, note.text);
                            }
                        }
                        Err(e) => {
                            if !std::mem::replace(&mut retry_reported, true) {
                                eprintln!("could not have workers follow your folders: {e:#}");
                            }
                        }
                    }
                }
                match crate::workers::follow::take_notes(&owner) {
                    Ok(notes) => {
                        reported = false;
                        for note in notes {
                            let text = if note.at_ms < since {
                                format!("While this agent was stopped: {}", note.text)
                            } else {
                                note.text
                            };
                            agent.report_worker_control(note.warn, text);
                        }
                    }
                    Err(e) => {
                        if !std::mem::replace(&mut reported, true) {
                            eprintln!("could not read what happened to workers' folders: {e:#}");
                        }
                    }
                }
                tokio::select! {
                    _ = tokio::time::sleep(every) => {}
                    _ = shutdown.wait_for(|stopped| *stopped) => return,
                }
            }
        });
    }

    pub fn standby(&self) -> bool {
        self.inner.controls.is_standby()
    }

    pub(crate) async fn wait_online(&self) {
        let mut state = self.inner.controls.standby.subscribe();
        let _ = state.wait_for(|standby| !*standby).await;
    }

    pub(crate) fn work_interruption(&self) -> WorkInterruption {
        WorkInterruption {
            stop: self.inner.controls.work_stopped.subscribe(),
            offline: self.standby(),
        }
    }

    /// Dropping local work on standby stops it without reporting an owner cancellation.
    pub async fn while_online<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        let mut interruption = self.work_interruption();
        tokio::select! {
            biased;
            () = interruption.wait() => Err(self.work_stopped()),
            result = work => result,
        }
    }

    pub(crate) fn work_stopped(&self) -> anyhow::Error {
        super::PeerGone(format!(
            "{} went offline before it finished the work",
            self.name()
        ))
        .into()
    }

    pub fn name_active_work(&self, label: String) -> ActiveLabel {
        let controls = &self.inner.controls;
        let id = controls.next_label.fetch_add(1, Ordering::Relaxed);
        controls
            .labels
            .lock()
            .unwrap()
            .insert(id, clean_label(&label));
        ActiveLabel {
            inner: self.inner.clone(),
            id,
        }
    }

    /// An owner-controlled worker exits through the normal agent shutdown path.
    pub async fn wait_worker_offline(&self) {
        let mut state = self.inner.controls.worker_stopping.subscribe();
        let _ = state.wait_for(|stopping| *stopping).await;
    }

    /// Ask through the authenticated peer connection and wait for its first report.
    pub async fn request_peer_control(
        &self,
        peer: &str,
        state: ControlState,
        now: bool,
    ) -> Result<ControlStatus> {
        self.request_peer_control_with(peer, state, now, None, None)
            .await
    }

    pub(crate) fn set_worker_supervisor(&self, supervisor: &Arc<Supervisor>) {
        *self.inner.controls.workers.lock().unwrap() = Arc::downgrade(supervisor);
    }

    pub(crate) fn worker_supervisor(&self) -> Option<Arc<Supervisor>> {
        self.inner.controls.workers.lock().unwrap().upgrade()
    }

    /// With a progress callback, follow the request through the final report.
    pub(crate) async fn request_peer_control_with(
        &self,
        peer: &str,
        state: ControlState,
        now: bool,
        origin: Option<ControlOrigin>,
        on_wait: Option<&mut (dyn FnMut(usize) + Send)>,
    ) -> Result<ControlStatus> {
        let mut reply = self.inner.ask_control(peer, state, now, origin)?;
        let mut status = tokio::time::timeout(CONTROL_ANSWER_WAIT, &mut reply.first)
            .await
            .ok()
            .and_then(Result::ok)
            .with_context(|| format!("{peer} did not answer the control request"))?;
        if let Some(on_wait) = on_wait {
            status = tokio::time::timeout(MAX_IDLE_WAIT + CONTROL_ANSWER_WAIT, async {
                let mut seen = None;
                while let ControlStatus::Waiting { steps_left } = status {
                    if seen.replace(steps_left) != Some(steps_left) {
                        on_wait(steps_left);
                    }
                    reply.latest.changed().await?;
                    status = reply
                        .latest
                        .borrow_and_update()
                        .clone()
                        .expect("a control report");
                }
                Ok::<_, watch::error::RecvError>(status)
            })
            .await
            .ok()
            .and_then(Result::ok)
            .with_context(|| {
                if self
                    .inner
                    .peers
                    .lock()
                    .unwrap()
                    .contains_key(&reply.request.0)
                {
                    format!("{peer} did not report how the control request ended")
                } else {
                    format!("{peer} is not connected")
                }
            })?;
        } else {
            reply.remove_on_drop = false;
        }
        match status {
            ControlStatus::Refused { reason } => bail!("{reason}"),
            status => Ok(status),
        }
    }

    /// Asks `peer`, which lets this agent control it, to set the resource limits in
    /// `change` (after clearing them all with `reset`), and returns its limits as it
    /// applied them. The peer keeps them in its own profile and may refuse.
    pub async fn request_peer_limits(
        &self,
        peer: &str,
        change: ResourceLimits,
        reset: bool,
    ) -> Result<ResourceLimits> {
        change.validate()?;
        let request_id = uuid::Uuid::new_v4().as_u64_pair().0;
        let (tx, reply) = oneshot::channel();
        let (id, name) = {
            let peers = self.inner.peers.lock().unwrap();
            let (&id, handle) = peers
                .iter()
                .find(|(id, p)| p.name == peer || id.to_string() == peer)
                .with_context(|| format!("{peer} is not connected"))?;
            ensure!(
                handle.can_control,
                "{} does not allow control from this agent",
                handle.name
            );
            let mut asked = self.inner.controls.limits_asked.lock().unwrap();
            asked.insert((id, request_id), tx);
            let sent = handle.tx.send(Message::LimitsRequest {
                request_id,
                limits: change,
                reset,
            });
            if sent.is_err() {
                asked.remove(&(id, request_id));
                bail!("connection to {} closed", handle.name);
            }
            (id, handle.name.clone())
        };
        let answer = tokio::time::timeout(CONTROL_ANSWER_WAIT, reply).await;
        self.inner
            .controls
            .limits_asked
            .lock()
            .unwrap()
            .remove(&(id, request_id));
        match answer {
            Ok(Ok(result)) => result.map_err(|reason| LimitsRefused(reason).into()),
            _ => Err(LimitsUnanswered(name).into()),
        }
    }

    /// Sends `proposal` for its limits to `peer`, whose owner may apply it on its own page
    /// (#1114). A peer that doesn't let this agent control it drops it.
    pub fn send_limit_proposal(
        &self,
        peer: &str,
        proposal: &crate::capacity::LimitProposal,
    ) -> Result<()> {
        let peers = self.inner.peers.lock().unwrap();
        let handle = peers
            .values()
            .find(|handle| handle.name == peer)
            .with_context(|| format!("{peer} is not connected"))?;
        ensure!(
            handle.can_control,
            "{} does not allow control from this agent",
            handle.name
        );
        handle
            .tx
            .send(Message::CapacityProposal {
                proposal: Box::new(proposal.clone()),
            })
            .map_err(|_| anyhow::anyhow!("connection to {} closed", handle.name))
    }

    /// The proposals for this agent's limits its controlling bosses sent, latest per boss.
    pub fn limit_proposals(&self) -> Vec<crate::capacity::Received> {
        let proposals = self.inner.controls.proposals.lock().unwrap();
        proposals.values().cloned().collect()
    }

    /// Takes the proposal `from` sent, if it is still there.
    pub fn take_limit_proposal(&self, from: &str) -> Option<crate::capacity::Received> {
        self.inner.controls.proposals.lock().unwrap().remove(from)
    }

    /// Puts back a proposal taken to apply that couldn't be, unless a newer one came.
    pub fn restore_limit_proposal(&self, received: crate::capacity::Received) {
        let mut proposals = self.inner.controls.proposals.lock().unwrap();
        proposals.entry(received.from.clone()).or_insert(received);
    }
}

pub(crate) struct WorkInterruption {
    stop: watch::Receiver<()>,
    offline: bool,
}

impl WorkInterruption {
    pub(crate) fn stopped(&self) -> bool {
        self.offline || self.stop.has_changed().unwrap_or(true)
    }

    /// Do not consume the change: a quick Offline then Online still stops old work.
    pub(crate) async fn wait(&mut self) {
        if !self.stopped() {
            let _ = self.stop.changed().await;
            self.offline = true;
        }
    }
}

/// Keeps the name of local work available for an Offline now confirmation.
pub struct ActiveLabel {
    inner: Arc<Inner>,
    id: u64,
}

impl Drop for ActiveLabel {
    fn drop(&mut self) {
        self.inner.controls.labels.lock().unwrap().remove(&self.id);
    }
}

pub fn describe_status(name: &str, state: ControlState, status: &ControlStatus) -> String {
    match status {
        ControlStatus::Applied => format!("{name} went {}", state.label()),
        ControlStatus::Waiting { steps_left: 0 } => {
            format!("{name} is going offline when idle")
        }
        ControlStatus::Waiting { steps_left: 1 } => {
            format!("{name} is going offline when idle · 1 step left")
        }
        ControlStatus::Waiting { steps_left } => {
            format!("{name} is going offline when idle · {steps_left} steps left")
        }
        ControlStatus::TimedOut => format!("{name} was not idle within 6 hours and stays paused"),
        ControlStatus::Refused { reason } => {
            format!("{name} refused to go {}: {reason}", state.label())
        }
    }
}

impl Inner {
    pub(super) fn allows_peer_control(&self, id: &EndpointId) -> bool {
        self.allows_control_with(&self.trust.lock().unwrap(), id)
    }

    /// What `id`'s control grant covers: everything for this worker's owner, else what the
    /// saved allowlist says.
    pub(super) fn control_scope(&self, id: &EndpointId) -> ControlScope {
        if self.owner_id == Some(*id) {
            return ControlScope::default();
        }
        match self.controls.profile.as_ref().map(Profile::trust) {
            Some(Ok(saved)) => saved.control_scope(id),
            _ => self.trust.lock().unwrap().control_scope(id),
        }
    }

    fn allows_control_with(&self, live: &TrustStore, id: &EndpointId) -> bool {
        let allows = |store: &TrustStore| {
            store
                .get(id)
                .is_some_and(|p| p.can_control || self.owner_id == Some(*id))
        };
        live.get(id).is_some()
            && self.controls.profile.as_ref().map_or_else(
                || allows(live),
                |p| p.trust().is_ok_and(|saved| allows(&saved)),
            )
    }

    pub(super) fn standby_admits(&self, live: &TrustStore, id: &EndpointId) -> bool {
        !self.controls.is_standby() || self.allows_control_with(live, id)
    }

    fn ask_control(
        &self,
        name: &str,
        state: ControlState,
        now: bool,
        origin: Option<ControlOrigin>,
    ) -> Result<ControlReply<'_>> {
        let peers = self.peers.lock().unwrap();
        let (&id, peer) = peers
            .iter()
            .find(|(id, p)| p.name == name || id.to_string() == name)
            .with_context(|| format!("{name} is not connected"))?;
        ensure!(
            peer.can_control,
            "{} does not allow control from this agent",
            peer.name
        );
        let already_in_state = match state {
            ControlState::Online => false,
            ControlState::Paused => !peer.standby() && peer.load.is_some_and(|load| load.paused),
            ControlState::Offline => peer.standby(),
        };
        let request_id = uuid::Uuid::new_v4().as_u64_pair().0;
        let (tx, rx) = oneshot::channel();
        let (latest, reports) = watch::channel(None);
        peer.tx
            .send(Message::ControlRequest {
                request_id,
                state,
                now,
                origin,
            })
            .with_context(|| format!("connection to {} closed", peer.name))?;
        let request = (id, request_id);
        self.controls.asked.lock().unwrap().insert(
            request,
            Asked {
                state,
                now,
                already_in_state,
                first_report: Some(tx),
                latest,
            },
        );
        Ok(ControlReply {
            controls: &self.controls,
            request,
            first: rx,
            latest: reports,
            remove_on_drop: true,
        })
    }

    pub(super) fn control_status(
        &self,
        peer: EndpointId,
        conn_id: u64,
        request_id: u64,
        status: ControlStatus,
    ) {
        let mut peers = self.peers.lock().unwrap();
        let Some(handle) = peers.get_mut(&peer).filter(|p| p.conn_id == conn_id) else {
            return;
        };
        let mut asked = self.controls.asked.lock().unwrap();
        let request = (peer, request_id);
        let Some(ask) = asked.get_mut(&request) else {
            return;
        };
        let status = match status {
            ControlStatus::Refused { reason } => ControlStatus::Refused {
                reason: crate::redact::redact(&clean_label(&reason)).0,
            },
            status => status,
        };
        if status == ControlStatus::Applied {
            // Older peers can reply Applied to a no-op on an owner's existing choice.
            if handle.can_control
                && !ask.already_in_state
                && handle.availability.as_ref().and_then(|a| a.pause).is_none()
            {
                handle.legacy_control = (ask.state != ControlState::Online).then_some(ask.state);
            }
            if ask.state == ControlState::Offline
                && !ask.now
                && !ask.already_in_state
                && ask.first_report.is_some()
            {
                // An already idle peer goes straight to Applied, without a Waiting reply.
                let _ = self.events.send(Event::PeerControl {
                    warn: false,
                    text: describe_status(
                        &handle.name,
                        ask.state,
                        &ControlStatus::Waiting { steps_left: 0 },
                    ),
                });
            }
        }
        let text = if let (ControlState::Paused, ControlStatus::Applied, Some(pause)) =
            (ask.state, &status, handle.pause(false))
        {
            if pause.source == PauseSource::Request {
                pause.source.notice(&handle.name, true)
            } else {
                pause.to_string()
            }
        } else {
            describe_status(&handle.name, ask.state, &status)
        };
        let warn = matches!(
            status,
            ControlStatus::Refused { reason: _ } | ControlStatus::TimedOut
        );
        let _ = self.events.send(Event::PeerControl { warn, text });
        ask.latest.send_replace(Some(status.clone()));
        if let Some(reply) = ask.first_report.take() {
            let _ = reply.send(status.clone());
        }
        if !matches!(status, ControlStatus::Waiting { steps_left: _ }) {
            asked.remove(&request);
        }
    }

    pub(super) fn control_disconnected(&self, id: EndpointId) {
        self.controls
            .asked
            .lock()
            .unwrap()
            .retain(|(peer, _), _| *peer != id);
    }

    /// Only an ordinary remote pause has an owner pause notice. Controlled peers
    /// may send Load first, so wait for the availability that distinguishes standby.
    pub(super) fn owner_pause(&self, id: EndpointId, handle: &PeerHandle) -> Option<bool> {
        let paused = handle.load.is_some_and(|load| load.paused);
        if !handle.can_control {
            return Some(paused);
        }
        let availability = handle.availability.as_ref()?;
        if availability.standby || availability.waiting_for_idle.is_some() {
            return None;
        }
        match availability.pause {
            Some(PeerPauseReport::Online) => Some(false),
            Some(PeerPauseReport::Paused) => Some(true),
            Some(PeerPauseReport::AtYourRequest) => None,
            None => {
                if handle.legacy_control.is_some()
                    || self
                        .controls
                        .asked
                        .lock()
                        .unwrap()
                        .keys()
                        .any(|(peer, _)| *peer == id)
                {
                    None
                } else {
                    Some(paused)
                }
            }
        }
    }

    pub(super) fn notice_owner_pause(
        &self,
        id: EndpointId,
        handle: &PeerHandle,
        was: Option<bool>,
    ) {
        if let Some(paused) = self.owner_pause(id, handle)
            && (was == Some(true)) != paused
        {
            let _ = self.events.send(Event::PeerPauseChanged {
                name: handle.name.clone(),
                paused,
                source: PauseSource::Owner,
            });
        }
    }

    pub(super) fn control_availability(
        &self,
        id: EndpointId,
        conn_id: u64,
        mut availability: PeerAvailability,
    ) {
        availability.steps.truncate(100);
        for step in &mut availability.steps {
            *step = clean_label(step);
        }
        if let Some(handle) = self.peers.lock().unwrap().get_mut(&id)
            && handle.conn_id == conn_id
            && handle.can_control
            && handle.availability.as_ref() != Some(&availability)
        {
            let was = self.owner_pause(id, handle);
            if availability.pause.is_some()
                || (handle.standby() && !availability.standby)
                || ((availability.standby || availability.waiting_for_idle.is_some())
                    && handle.legacy_control == Some(ControlState::Paused))
            {
                handle.legacy_control = None;
            }
            handle.availability = Some(availability);
            self.notice_owner_pause(id, handle, was);
            let _ = self.events.send(Event::PeerBusy { id });
        }
    }

    pub(super) fn receive_control(
        self: &Arc<Self>,
        peer: EndpointId,
        conn_id: u64,
        id: u64,
        state: ControlState,
        now: bool,
        origin: Option<ControlOrigin>,
    ) {
        let Some(name) = self
            .peers
            .lock()
            .unwrap()
            .get(&peer)
            .filter(|handle| handle.conn_id == conn_id)
            .map(|p| p.name.clone())
        else {
            return;
        };
        let request = Request {
            peer,
            name,
            id,
            state,
            owner: self.owner_id == Some(peer),
            origin: origin.filter(|origin| {
                crate::profile::name_ok(&origin.run) && crate::profile::name_ok(&origin.step)
            }),
        };
        let mut drain = self.controls.drain.lock().unwrap();
        let applied = (|| {
            ensure!(
                self.allows_peer_control(&peer),
                "this agent does not allow control from {}",
                request.name
            );
            ensure!(
                self.control_scope(&peer).availability,
                "this agent does not allow {} to set its availability, only its limits",
                request.name
            );
            ensure!(
                !*self.controls.worker_stopping.borrow(),
                "this worker is stopping"
            );
            ensure!(
                state != ControlState::Paused || !self.controls.is_standby(),
                "bring this agent online first"
            );
            let profile = self
                .controls
                .profile
                .as_ref()
                .context("this agent has no profile for control")?;
            if state == ControlState::Offline && !now && !self.controls.is_standby() {
                profile.set_availability(
                    ControlState::Paused,
                    request.peer,
                    request.owner,
                    false,
                    true,
                )?;
                self.controls.draining.store(true, Ordering::Release);
                self.cancel_drain(&mut drain);
                *drain = Some(Drain {
                    request,
                    deadline: IdleDeadline::new(),
                });
                self.refresh_control_pause(profile);
                self.advance_drain(&mut drain);
                return Ok(());
            }
            profile.set_availability(state, request.peer, request.owner, false, false)?;
            self.controls.draining.store(false, Ordering::Release);
            self.cancel_drain(&mut drain);
            self.refresh_control_pause(profile);
            self.control_applied(&request);
            Ok(())
        })();
        if let Err(error) = applied {
            let status = ControlStatus::Refused {
                reason: crate::redact::redact(&format!("{error:#}")).0,
            };
            if let Some(handle) = self.peers.lock().unwrap().get(&peer) {
                let _ = handle.tx.send(Message::ControlStatus {
                    request_id: id,
                    status,
                });
            }
        }
        self.publish_availability(drain.is_some());
    }

    fn refresh_control_pause(self: &Arc<Self>, profile: &Profile) {
        let agent = Agent {
            inner: self.clone(),
        };
        if let Err(error) = agent.refresh_pause(profile) {
            eprintln!("could not reload the availability setting: {error:#}");
        }
    }

    fn report_control(&self, request: &Request, status: ControlStatus) {
        let peers = self.peers.lock().unwrap();
        let mut reports = self.controls.reports.lock().unwrap();
        if reports.get(&request.peer) == Some(&(request.id, status.clone())) {
            return;
        }
        let first = reports.get(&request.peer).is_none_or(|r| r.0 != request.id);
        if (first || !matches!(status, ControlStatus::Waiting { steps_left: _ }))
            && let Some(profile) = &self.controls.profile
        {
            AuditLog::new(profile.audit_path()).record_control(
                &request.name,
                Some(request.peer),
                request.state,
                status.clone(),
                request.origin.clone(),
            );
        }
        reports.insert(request.peer, (request.id, status.clone()));
        let warn = matches!(
            status,
            ControlStatus::Refused { reason: _ } | ControlStatus::TimedOut
        );
        let text = format!(
            "{} asked: {}",
            request.name,
            describe_status("This agent", request.state, &status)
        );
        let _ = self.events.send(Event::PeerControl { warn, text });
        if let Some(peer) = peers.get(&request.peer) {
            let _ = peer.tx.send(Message::ControlStatus {
                request_id: request.id,
                status,
            });
        }
    }

    pub(super) fn replay_control_report(&self, id: EndpointId, peer: &PeerHandle) {
        if peer.advertised_control
            && let Some((request_id, status)) = self.controls.reports.lock().unwrap().get(&id)
        {
            let _ = peer.tx.send(Message::ControlStatus {
                request_id: *request_id,
                status: status.clone(),
            });
        }
    }

    fn cancel_drain(&self, drain: &mut Option<Drain>) {
        if let Some(old) = drain.take() {
            self.report_control(
                &old.request,
                ControlStatus::Refused {
                    reason: "a newer control request replaced it".into(),
                },
            );
        }
    }

    fn control_applied(&self, request: &Request) {
        // The controller can act on its current availability as soon as it sees Applied.
        self.publish_availability(false);
        self.report_control(request, ControlStatus::Applied);
        if request.owner && request.state == ControlState::Offline && !self.service {
            self.controls.worker_stopping.send_replace(true);
        }
    }

    /// Applies a controller's [`Message::LimitsRequest`] to this agent's profile, or
    /// refuses it, and answers with the limits this agent now has. A boss's change must be
    /// within the ranges this agent's owner allows (see [`crate::protocol::Bounds`]); it
    /// stays apart from the owner's own limits, which replace it when the owner changes
    /// them. This worker's owner changes the limits themselves.
    pub(super) fn receive_limits(
        self: &Arc<Self>,
        peer: EndpointId,
        conn_id: u64,
        request_id: u64,
        change: ResourceLimits,
        reset: bool,
    ) {
        let Some((name, tx)) = self
            .peers
            .lock()
            .unwrap()
            .get(&peer)
            .filter(|handle| handle.conn_id == conn_id)
            .map(|handle| (handle.name.clone(), handle.tx.clone()))
        else {
            return;
        };
        let asks_only = change.is_empty() && !reset;
        let owner = self.owner_id == Some(peer);
        let resources = self
            .slots
            .lock()
            .unwrap()
            .machine
            .as_ref()
            .and_then(|machine| machine.resources.clone());
        let mut set = Vec::new();
        let applied = (|| -> Result<ResourceLimits> {
            ensure!(
                self.allows_peer_control(&peer),
                "this agent does not allow control from {name}"
            );
            ensure!(
                self.control_scope(&peer).limits,
                "this agent does not allow {name} to change its limits, only its availability"
            );
            let profile = self
                .controls
                .profile
                .as_ref()
                .context("this agent has no profile to keep its limits in")?;
            if asks_only {
                return Ok(profile.reload()?.config.effective_limits());
            }
            let limits = if owner {
                profile.update_limits(&change, reset)?
            } else {
                profile.update_boss_limits(
                    &name,
                    &peer.to_string(),
                    &change,
                    reset,
                    |owner, ranges| {
                        let bounds = self.limit_bounds(owner, ranges, resources.as_ref());
                        set = bounds.describe(&change);
                        bounds
                    },
                )?
            };
            AuditLog::new(profile.audit_path()).record_limits(crate::audit::LimitsRecord {
                ts_ms: 0,
                limits_by: name.clone(),
                requester: Some(peer),
                limits: change,
                ranges: Default::default(),
                reset,
            });
            self.refresh_control_pause(profile);
            Ok(limits)
        })();
        let (warn, text, answer) = match applied {
            Ok(limits) => (
                false,
                if asks_only || owner {
                    format!(
                        "{name} {} this agent's limits: {}",
                        if asks_only { "read" } else { "set" },
                        limits.summary()
                    )
                } else if set.is_empty() {
                    format!("{name} set this agent's limits back to your values")
                } else {
                    format!("{name} set this agent's limits: {}", set.join("; "))
                },
                Message::LimitsStatus {
                    request_id,
                    limits: Some(limits),
                    refused: None,
                },
            ),
            Err(error) => {
                let reason = crate::redact::redact(&format!("{error:#}")).0;
                (
                    true,
                    format!("{name} asked to change this agent's limits; refused: {reason}"),
                    Message::LimitsStatus {
                        request_id,
                        limits: None,
                        refused: Some(reason),
                    },
                )
            }
        };
        let _ = self.events.send(Event::PeerControl { warn, text });
        let _ = tx.send(answer);
    }

    /// A peer's answer to this agent's limits request.
    pub(super) fn limits_status(
        &self,
        peer: EndpointId,
        request_id: u64,
        limits: Option<ResourceLimits>,
        refused: Option<String>,
    ) {
        let Some(reply) = self
            .controls
            .limits_asked
            .lock()
            .unwrap()
            .remove(&(peer, request_id))
        else {
            return;
        };
        let name = self.peers.lock().unwrap().get(&peer).map_or_else(
            || peer.fmt_short().to_string(),
            |handle| handle.name.clone(),
        );
        let result = match (limits, refused) {
            (_, Some(reason)) => Err(crate::redact::redact(&clean_label(&reason)).0),
            (Some(limits), None) => Ok(limits),
            (None, None) => Err(format!("{name} answered without its limits")),
        };
        let (warn, text) = match &result {
            Ok(limits) => (false, format!("{name}'s limits: {}", limits.summary())),
            Err(reason) => (true, format!("{name} refused the limits: {reason}")),
        };
        let _ = self.events.send(Event::PeerControl { warn, text });
        let _ = reply.send(result);
    }

    /// A controlling boss's [`Message::CapacityProposal`]: kept, its latest per boss, for
    /// this agent's owner to apply or dismiss in This agent › Limits. One from a peer this
    /// agent doesn't let control it, or with limits that aren't valid, is dropped.
    pub(super) fn receive_limit_proposal(
        &self,
        peer: EndpointId,
        conn_id: u64,
        proposal: crate::capacity::LimitProposal,
    ) {
        let Some(name) = self
            .peers
            .lock()
            .unwrap()
            .get(&peer)
            .filter(|handle| handle.conn_id == conn_id)
            .map(|handle| handle.name.clone())
        else {
            return;
        };
        if !self.allows_peer_control(&peer) || proposal.limits.validate().is_err() {
            return;
        }
        let proposal = proposal.bounded();
        let text = format!(
            "{name} suggests a change to this agent's limits: {}. Apply it in This agent › Limits",
            proposal.text
        );
        self.controls.proposals.lock().unwrap().insert(
            name.clone(),
            crate::capacity::Received {
                from: name,
                at_ms: crate::check_history::now_ms(),
                proposal,
            },
        );
        let _ = self.events.send(Event::PeerControl { warn: true, text });
    }

    fn advance_drain(self: &Arc<Self>, drain: &mut Option<Drain>) {
        let Some(active) = drain.as_ref() else { return };
        let profile = self
            .controls
            .profile
            .as_ref()
            .expect("a drain has a profile");
        let advance = (|| -> Result<Option<ControlStatus>> {
            ensure!(
                self.allows_peer_control(&active.request.peer),
                "control permission was withdrawn"
            );
            let saved = profile.reload()?.config;
            ensure!(
                saved.availability_choice == Some(AvailabilityChoice::Peer)
                    && saved.paused
                    && !saved.standby,
                "the owner chose another state"
            );
            if active.deadline.expired() {
                return Ok(Some(ControlStatus::TimedOut));
            }
            // A pull request step between its looks holds off no upgrade, which hands it on to
            // the new release, but going offline would stop it: it waits for it too (#2782).
            let following = || {
                self.served
                    .lock()
                    .unwrap()
                    .running
                    .values()
                    .any(|task| task.work.is_aside())
            };
            let Some(_idle) = self.upgrades.try_idle().filter(|_| !following()) else {
                self.report_control(
                    &active.request,
                    ControlStatus::Waiting {
                        steps_left: self.availability(true).steps_left,
                    },
                );
                return Ok(None);
            };
            profile.set_availability(
                ControlState::Offline,
                active.request.peer,
                active.request.owner,
                true,
                false,
            )?;
            self.refresh_control_pause(profile);
            Ok(Some(ControlStatus::Applied))
        })();
        let status = match advance {
            Ok(Some(status)) => status,
            Ok(None) => return,
            Err(error) => ControlStatus::Refused {
                reason: crate::redact::redact(&format!("{error:#}")).0,
            },
        };
        let active = drain.take().expect("active drain");
        self.controls.draining.store(false, Ordering::Release);
        if status == ControlStatus::Applied {
            self.control_applied(&active.request);
        } else {
            self.report_control(&active.request, status);
        }
    }

    fn availability(&self, draining: bool) -> PeerAvailability {
        if self.controls.is_standby() {
            return PeerAvailability {
                standby: true,
                service: self.service,
                waiting_for_idle: None,
                pause: None,
                steps: Vec::new(),
                steps_left: 0,
            };
        }
        let mut steps: Vec<_> = self
            .controls
            .labels
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect();
        for ((_, id), task) in &self.served.lock().unwrap().running {
            steps.push(task.label.clone().unwrap_or_else(|| format!("task #{id}")));
        }
        let local_signoffs: HashMap<_, _> = self
            .approvals
            .lock()
            .unwrap()
            .values()
            .filter(|approval| approval.requester == self.endpoint.id())
            .map(|approval| (approval.task_id, approval.info.title.clone()))
            .collect();
        for (id, task) in self.pending.lock().unwrap().iter() {
            let name = match &task.request {
                Some(Message::TaskRequest {
                    origin,
                    task_id: _,
                    task: _,
                    rank: _,
                }) => origin.as_ref().and_then(|o| o.describe()),
                Some(Message::ApprovalRequest {
                    title,
                    task_id: _,
                    text: _,
                    preview: _,
                    prototype: _,
                    changes: _,
                }) => Some(title.clone()),
                None => local_signoffs.get(id).cloned(),
                _ => None,
            };
            steps.push(name.map_or_else(|| format!("task #{id}"), |s| clean_label(&s)));
        }
        let steps_left = steps.len().max(usize::from(draining));
        steps.sort_unstable();
        steps.truncate(100);
        PeerAvailability {
            standby: false,
            service: self.service,
            waiting_for_idle: draining.then_some(steps_left),
            pause: None,
            steps,
            steps_left,
        }
    }

    fn publish_availability(&self, draining: bool) {
        let requester = self.controls.transition.lock().unwrap();
        let paused = self.paused.load(Ordering::Relaxed);
        let live = self.trust.lock().unwrap();
        let saved = self
            .controls
            .profile
            .as_ref()
            .map(|p| p.trust().unwrap_or_default());
        let mut availability = self.availability(draining);
        for (id, handle) in self.peers.lock().unwrap().iter_mut() {
            let store = saved.as_ref().unwrap_or(&live);
            let allowed = live.get(id).is_some()
                && store
                    .get(id)
                    .is_some_and(|p| p.can_control || self.owner_id == Some(*id));
            let scope = if self.owner_id == Some(*id) {
                ControlScope::default()
            } else {
                store.control_scope(id)
            };
            if handle.advertised_control != allowed || handle.advertised_scope != scope {
                let _ = handle.tx.send(Message::ControlPermission {
                    allowed,
                    scope: (!scope.is_all()).then_some(scope),
                });
                handle.advertised_control = allowed;
                handle.advertised_scope = scope;
                handle.sent_availability = None;
            }
            availability.pause = Some(if !paused {
                PeerPauseReport::Online
            } else if *requester == Some(*id) {
                PeerPauseReport::AtYourRequest
            } else {
                PeerPauseReport::Paused
            });
            if allowed && handle.sent_availability.as_ref() != Some(&availability) {
                let _ = handle.tx.send(Message::ControlAvailability {
                    availability: availability.clone(),
                });
                handle.sent_availability = Some(availability.clone());
            }
            // Stopped tasks queue their results after cleaning up, ahead of Goodbye.
            if !allowed
                && availability.standby
                && !handle.standby_goodbye
                && !self
                    .served
                    .lock()
                    .unwrap()
                    .running
                    .keys()
                    .any(|(peer, _)| peer == id)
            {
                handle.standby_goodbye = handle.tx.send(Message::Goodbye).is_ok();
            }
        }
    }

    pub(super) async fn watch_controls(self: Arc<Self>) {
        let mut shutdown = self.shutdown.subscribe();
        let mut poll = tokio::time::interval(Duration::from_millis(200));
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = shutdown.wait_for(|stopped| *stopped) => return,
                _ = poll.tick() => {}
            }
            let mut drain = self.controls.drain.lock().unwrap();
            self.advance_drain(&mut drain);
            self.publish_availability(drain.is_some());
        }
    }

    pub(super) fn entered_standby(&self) {
        let peers = self.peers.lock().unwrap();
        for task in self.served.lock().unwrap().running.values_mut() {
            task.stop(TaskStop::Standby);
        }
        let mut pending = self.pending.lock().unwrap();
        let mut kept = self.kept.lock().unwrap();
        for (task_id, task) in pending.drain() {
            kept.remove(&task_id);
            if let Some(handle) = peers.get(&task.peer) {
                let _ = handle.tx.send(Message::TaskCancel { task_id });
            }
            let _ = task.reply.send(Ok(Delivered {
                ok: false,
                output: STANDBY.into(),
                evidence: None,
                patch: None,
                verified: false,
                refused: false,
                stopped: Some(STANDBY.into()),
                model: None,
                usage: None,
                round: None,
                model_refused: None,
                quota_refused: false,
                timing: Vec::new(),
                answer: None,
            }));
        }
        drop(kept);
        drop(pending);
        let mut approvals = self.approvals.lock().unwrap();
        for (id, approval) in std::mem::take(&mut *approvals) {
            if let Some(handle) = peers.get(&approval.requester) {
                let why = format!("{} went offline before it answered the sign-off", self.name);
                let _ = handle.tx.send(Message::TaskResult {
                    task_id: approval.task_id,
                    ok: false,
                    output: why.clone(),
                    evidence: None,
                    patch: None,
                    patch_too_large: false,
                    patch_undone: false,
                    patch_may_lack: false,
                    refused: false,
                    stopped: Some(why),
                    model: None,
                    usage: None,
                    round: None,
                    model_refused: None,
                    failed_sign_ins: None,
                    quota: None,
                    timing: None,
                    answer: None,
                });
            }
            let _ = self.events.send(Event::ApprovalClosed { id });
        }
    }

    pub(super) fn left_standby(self: &Arc<Self>) {
        let trusted = self.trust.lock().unwrap().peers.clone();
        for peer in trusted {
            let inner = self.clone();
            tokio::spawn(async move {
                let _ = dial(inner, peer.addr()).await;
            });
        }
    }
}

pub(super) fn clean_label(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control())
        .take(200)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentConfig, Network, SecretKey};

    /// A worker whose profile lets `boss` control it, and that `boss` paused: the start of a
    /// drain to take it offline.
    async fn controlled_worker() -> (tempfile::TempDir, Profile, EndpointId, Agent) {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "worker").unwrap();
        let boss = SecretKey::generate().public();
        profile
            .update_trust(|trust| {
                trust.allow(crate::TrustedPeer {
                    name: "boss".into(),
                    id: boss,
                    addrs: Default::default(),
                    can_delegate: false,
                    can_upgrade: false,
                    can_control: true,
                    paused: false,
                    tasks_per_hour: 0,
                    access: crate::Access::ReadOnly,
                    shares: Vec::new(),
                    m365: None,
                    own: false,
                    github: None,
                    agents: Vec::new(),
                });
                Ok(())
            })
            .unwrap();
        let mut config = AgentConfig::new("worker", SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.trust = profile.trust().unwrap();
        config.pause_profile = Some(profile.clone());
        let (worker, _) = Agent::bind(config).await.unwrap();
        profile
            .set_availability(ControlState::Paused, boss, false, false, true)
            .unwrap();
        worker.refresh_pause(&profile).unwrap();
        (home, profile, boss, worker)
    }

    /// Issue #4182: a worker in standby hears what its boss's runs need of its branches, which
    /// the boss says once on a connection, and discards the steps a message names as before.
    #[test]
    fn standby_hears_what_runs_need_of_branches() {
        let kept = |task_ids, repairs| Message::KeptSteps {
            task_ids,
            repairs,
            branches: Vec::new(),
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        for (message, heard) in [
            (kept(vec![], vec![]), true),
            (kept(vec![7], vec![]), false),
            (kept(vec![], vec![7]), false),
        ] {
            assert_eq!(accept_in_standby(&message, &tx), heard, "{message:?}");
        }
        assert!(rx.try_recv().is_err(), "it answers none");
    }

    /// `boss`'s drain to take its worker offline once it is idle.
    fn offline_drain(boss: EndpointId) -> Option<Drain> {
        let request = Request {
            peer: boss,
            name: "boss".into(),
            id: 5,
            state: ControlState::Offline,
            owner: false,
            origin: None,
        };
        Some(Drain {
            request,
            deadline: IdleDeadline::new(),
        })
    }

    #[tokio::test]
    async fn a_drain_that_cannot_finish_within_six_hours_stays_paused() {
        let (_home, profile, boss, worker) = controlled_worker().await;
        let busy = worker.try_work_in_progress().unwrap();

        // Exercise the same drain as a wire request, without advancing QUIC's idle timers.
        tokio::time::pause();
        let mut drain = offline_drain(boss);
        tokio::time::advance(Duration::from_secs(6 * 3600 - 1)).await;
        worker.inner.advance_drain(&mut drain);
        assert!(drain.is_some());
        assert_eq!(
            worker.inner.controls.reports.lock().unwrap().get(&boss),
            Some(&(5, ControlStatus::Waiting { steps_left: 1 }))
        );
        tokio::time::advance(Duration::from_secs(1)).await;
        worker.inner.advance_drain(&mut drain);
        assert!(drain.is_none());
        assert_eq!(
            worker.inner.controls.reports.lock().unwrap().get(&boss),
            Some(&(5, ControlStatus::TimedOut))
        );
        drop(busy);
        assert!(worker.paused() && !worker.standby());
        assert!(profile.reload().unwrap().config.paused);
        tokio::time::resume();
        worker.shutdown().await;
    }

    #[tokio::test]
    async fn going_offline_when_idle_waits_for_a_pull_request_step_between_its_looks() {
        let (_home, _profile, boss, worker) = controlled_worker().await;
        let work =
            super::super::peer_upgrade::WorkSlot::new(worker.try_work_in_progress().unwrap());
        work.set_aside();
        let step = super::super::ServedTask {
            cancel: None,
            plan_step: true,
            repair: false,
            label: Some("Follow its pull request".into()),
            awaiting_replay: None,
            named: None,
            branch: Some("fix".into()),
            sessions: Default::default(),
            work,
            checks_tool: None,
            opening_warning: None,
            conflicts: None,
            patch_refused: None,
            withdrawn: false,
            log: None,
            reporter: Default::default(),
            time_left: None,
        };
        worker
            .inner
            .served
            .lock()
            .unwrap()
            .running
            .insert((boss, 7), step);

        let mut drain = offline_drain(boss);
        worker.inner.advance_drain(&mut drain);
        assert!(drain.is_some());
        assert!(!worker.standby());
        assert_eq!(
            worker.inner.controls.reports.lock().unwrap().get(&boss),
            Some(&(5, ControlStatus::Waiting { steps_left: 1 }))
        );

        worker.inner.served.lock().unwrap().running.clear();
        worker.inner.advance_drain(&mut drain);
        assert!(drain.is_none());
        assert_eq!(
            worker.inner.controls.reports.lock().unwrap().get(&boss),
            Some(&(5, ControlStatus::Applied))
        );
        worker.shutdown().await;
    }
}
