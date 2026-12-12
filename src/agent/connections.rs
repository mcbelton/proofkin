use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::{EndpointAddr, EndpointId};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{Notify, mpsc, oneshot, watch};

use super::approvals::ApprovalAsk;
use super::tasks::clean_stop_reason;
use super::{
    DISCONNECT_GRACE, Delivered, Departure, Event, HELLO_WAIT, HOLD_ALERTS_FOR, Inner, Outage,
    PauseSource, PeerHandle, PeerLoad, RecentResult, SETTLE_WAIT, Served, ServedTask, TaskKey,
    TaskStop, is_plan_step, lead, peer_control, peer_reviews, peer_upgrade, stopped_on_purpose,
};
use crate::check_slots::machine_id;
use crate::evidence::sha256_hex;
use crate::llm::{LlmTask, Usage};
use crate::protocol::{ALPN, Message, Origin, Phase, Progress, write_message};

#[cfg(doc)]
use super::{Agent, AgentConfig};

pub(super) async fn accept_loop(inner: Arc<Inner>, invites: Option<crate::invite::Acceptor>) {
    let mut shutdown = inner.shutdown.subscribe();
    loop {
        let incoming = tokio::select! {
            incoming = inner.endpoint.accept() => incoming,
            _ = shutdown.wait_for(|stopped| *stopped) => return,
        };
        let Some(incoming) = incoming else { return };
        let inner = inner.clone();
        let invites = invites.clone();
        tokio::spawn(async move {
            let Ok(conn) = incoming.await else { return };
            if conn.alpn() == crate::keys::ALPN {
                // Successor statements and revocations: any key may send them, and what
                // they change their signatures decide (see `Inner::apply_key_request`).
                let apply = inner.clone();
                crate::keys::serve(conn, &inner.key_rate, move |from, request| {
                    apply.apply_key_request(from, request)
                })
                .await;
                return;
            }
            if conn.alpn() == crate::invite::ALPN {
                if let Some(invites) = invites
                    && !inner.controls.is_standby()
                {
                    invites
                        .accept(conn, move |profile, id, secret| {
                            crate::invite::redeem(profile, &inner.trust, id, secret)
                        })
                        .await;
                }
                return;
            }
            let id = conn.remote_id();
            if !inner.admit_connection(id) {
                conn.close(1u32.into(), b"not on allowlist");
                return;
            }
            let Ok((send, recv)) = conn.accept_bi().await else {
                return;
            };
            let _ = run_connection(inner, conn, send, recv, None).await;
        });
    }
}

// Boxed because dial -> run_connection -> (gossip) dial is recursive.
pub(super) fn dial(
    inner: Arc<Inner>,
    addr: EndpointAddr,
) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> {
    dial_with(inner, addr, false)
}

/// Dials `addr`; with `force`, even if already connected (the simultaneous-dial
/// tie-break then keeps one of the two connections).
pub(super) fn dial_with(
    inner: Arc<Inner>,
    addr: EndpointAddr,
    force: bool,
) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> {
    Box::pin(async move {
        if *inner.shutdown.borrow() {
            bail!("agent is shut down");
        }
        let id = addr.id;
        if id == inner.endpoint.id() || (!force && inner.peers.lock().unwrap().contains_key(&id)) {
            return Ok(());
        }
        if !inner.is_trusted(&id) {
            bail!("{id} is not on the allowlist; add it with: proofkin peers allow <ticket-or-id>");
        }
        ensure!(
            !inner.controls.is_standby() || inner.allows_peer_control(&id),
            "{}",
            peer_control::STANDBY
        );
        let Some(dialing) = Dialing::begin(&inner, id) else {
            return Ok(());
        };
        inner.present_successors(&addr).await;
        let (conn, send, recv) = async {
            let conn = inner.endpoint.connect(addr, ALPN).await?;
            let (send, recv) = conn.open_bi().await?;
            anyhow::Ok((conn, send, recv))
        }
        .await
        .with_context(|| format!("connecting to {}", id.fmt_short()))?;
        tokio::spawn(async move {
            let _ = run_connection(inner, conn, send, recv, Some(dialing)).await;
        });
        Ok(())
    })
}

enum Registration {
    New,
    Replaced,
    Rejected,
}

impl Inner {
    fn known_addrs(&self) -> Vec<EndpointAddr> {
        self.peers
            .lock()
            .unwrap()
            .values()
            .map(|p| p.addr.clone())
            .collect()
    }

    fn is_connected(&self, id: &EndpointId) -> bool {
        self.peers.lock().unwrap().contains_key(id)
    }

    fn in_handshake(&self, id: &EndpointId) -> bool {
        self.handshaking.lock().unwrap().contains_key(id)
    }

    /// Whether a peer is reconnecting: it has no connection now, but one in its handshake
    /// (the winner of a simultaneous dial whose loser closed first), or it was reported
    /// connected and not yet reported gone (it dropped moments ago).
    pub(super) fn reconnecting(&self) -> bool {
        let mut ids: Vec<EndpointId> = self.handshaking.lock().unwrap().keys().copied().collect();
        ids.extend(self.announced.lock().unwrap().iter().copied());
        ids.iter().any(|id| !self.is_connected(id))
    }

    /// Registers a handshaken connection. If both sides dialed each other, both
    /// keep the connection initiated by the lower endpoint id.
    fn register(
        self: &Arc<Self>,
        id: EndpointId,
        mut handle: PeerHandle,
        outbound: bool,
    ) -> Registration {
        let me = self.endpoint.id();
        let trust = self.trust.lock().unwrap();
        if trust.ignored.contains(&id) {
            return Registration::Rejected;
        }
        let mut peers = self.peers.lock().unwrap();
        if !self.standby_admits(&trust, &id) {
            return Registration::Rejected;
        }
        drop(trust);
        let outcome = match peers.get(&id) {
            None => Registration::New,
            Some(old) => {
                let initiator = if outbound { me } else { id };
                if initiator != me.min(id) {
                    return Registration::Rejected;
                }
                // Don't start sending work during the gap before the new Load arrives.
                handle.load = old.load.filter(|load| load.paused);
                old.close.notify_one();
                Registration::Replaced
            }
        };
        self.left.lock().unwrap().remove(&id);
        // A peer gone on purpose that connects again is back (#1309).
        self.departed.lock().unwrap().remove(&id);
        // So is one that restarted onto an upgrade (#2111).
        self.upgrades.holds.connected(id);
        // A peer back within the disconnect grace was never reported gone, so it
        // isn't reported as joining again either.
        if self.announced.lock().unwrap().insert(id) {
            self.presence.note(&id.to_string(), true);
            let _ = self.events.send(Event::PeerConnected {
                name: handle.name.clone(),
                id,
            });
        }
        let conn_id = handle.conn_id;
        self.replay_upgrade_reports(id, &handle.tx);
        self.replay_control_report(id, &handle);
        peers.insert(id, handle);
        // A requester can reconnect by replacing a connection whose old reader
        // hasn't noticed it went away yet. It still needs to re-send its steps.
        self.wait_for_step_replays(id, conn_id);
        outcome
    }

    fn unregister(self: &Arc<Self>, id: EndpointId, conn_id: u64) -> Option<oneshot::Receiver<()>> {
        let mut peers = self.peers.lock().unwrap();
        peers.get(&id).filter(|p| p.conn_id == conn_id)?;
        let handle = peers.remove(&id).expect("connection is still registered");
        let (end, ended) = oneshot::channel();
        self.left
            .lock()
            .unwrap()
            .insert(id, Outage { conn_id, _end: end });
        // Online may have tried to dial before our Goodbye closed the previous link.
        let redial = handle.standby_goodbye && !self.controls.is_standby();
        drop(peers);
        // A peer gone on purpose isn't waited for (#1309): what it didn't answer fails now.
        let departed = self
            .departed
            .lock()
            .unwrap()
            .get(&id)
            .map(|(_, departure)| departure.why.clone());
        if let Some(why) = departed {
            self.fail_departed(&id, &why);
        }
        if redial {
            let inner = self.clone();
            tokio::spawn(async move {
                let _ = dial(inner, handle.addr).await;
            });
        }
        Some(ended)
    }

    fn report_disconnected(&self, id: EndpointId, conn_id: u64, name: &str) -> bool {
        let left = self.left.lock().unwrap();
        if left.get(&id).map(|outage| outage.conn_id) != Some(conn_id) {
            return false;
        }
        self.control_disconnected(id);
        if self.announced.lock().unwrap().remove(&id) {
            self.presence.note(&id.to_string(), false);
            let _ = self.events.send(Event::PeerDisconnected {
                name: name.to_owned(),
                id,
            });
        }
        self.report_reconnecting(&id, name);
        true
    }

    async fn watch_disconnect(
        self: Arc<Self>,
        id: EndpointId,
        conn_id: u64,
        name: String,
        reconnected: oneshot::Receiver<()>,
    ) {
        let mut shutdown = self.shutdown.subscribe();
        tokio::select! {
            _ = shutdown.wait_for(|stopping| *stopping) => {},
            _ = reconnected => {},
            () = async {
                tokio::join!(
                    self.wait_task_grace(id, conn_id, &name),
                    async {
                        // The plan step's grace starts at the loss, not at the
                        // announcement that waits out a reconnecting handshake.
                        crate::awake::sleep(self.step_task_grace).await;
                        self.expire_disconnect(id, conn_id, true);
                    },
                    async {
                        tokio::time::sleep(self.step_retention).await;
                        self.expire_requester_absence(id, conn_id);
                    },
                );
            } => {
                let mut left = self.left.lock().unwrap();
                if left.get(&id).is_some_and(|outage| outage.conn_id == conn_id) {
                    left.remove(&id);
                }
            }
        }
    }

    async fn wait_task_grace(&self, id: EndpointId, conn_id: u64, name: &str) {
        crate::awake::sleep(DISCONNECT_GRACE).await;
        // A connection back to it still in its handshake (slow under load) ends first.
        let deadline = Instant::now() + SETTLE_WAIT;
        while !self.is_connected(&id) && self.in_handshake(&id) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if !self.report_disconnected(id, conn_id, name) {
            return;
        }
        crate::awake::sleep(self.task_grace.saturating_sub(DISCONNECT_GRACE)).await;
        self.expire_disconnect(id, conn_id, false);
    }

    /// Gives up on this outage only, not a peer that came back (even if it left again).
    fn expire_disconnect(&self, id: EndpointId, conn_id: u64, plan_step: bool) {
        let left = self.left.lock().unwrap();
        if left.get(&id).map(|outage| outage.conn_id) != Some(conn_id) {
            return;
        }
        self.fail_pending(&id, plan_step);
        if plan_step {
            return;
        }
        self.cancel_served(&id);
        let gone_requests: Vec<u64> = self
            .approvals
            .lock()
            .unwrap()
            .values()
            .filter(|a| a.requester == id)
            .map(|a| a.task_id)
            .collect();
        for task_id in gone_requests {
            self.withdraw_approval(&id, task_id);
        }
    }

    /// Sends `id` the alerts raised while it wasn't connected, saying how long ago.
    fn send_held(&self, id: EndpointId, tx: &mpsc::UnboundedSender<Message>) {
        let Some(queue) = self.held.lock().unwrap().remove(&id) else {
            return;
        };
        let now = Instant::now();
        for (at, text) in queue {
            let ago = now.duration_since(at);
            if ago >= HOLD_ALERTS_FOR {
                continue;
            }
            let ago = match ago.as_secs() {
                s if s < 60 => "less than a minute".to_owned(),
                s if s < 3600 => format!("{} min", s / 60),
                s => format!("{} h", s / 3600),
            };
            let _ = tx.send(Message::Chat {
                from: self.name.clone(),
                text: format!("{text} (raised {ago} ago, while you weren't connected)"),
            });
        }
    }

    /// Fails the tasks whose grace for `peer` has elapsed.
    fn fail_pending(&self, peer: &EndpointId, plan_step: bool) {
        let mut pending = self.pending.lock().unwrap();
        for (id, task) in
            pending.extract_if(|_, task| &task.peer == peer && task.is_plan_step() == plan_step)
        {
            self.kept.lock().unwrap().remove(&id);
            let _ = task
                .reply
                .send(Err("peer disconnected before returning a result".into()));
        }
    }

    /// Fails at once every task this agent gave `peer`, gone on purpose (#1309), with `why`
    /// rather than after its grace: the ids of those it failed.
    fn fail_departed(&self, peer: &EndpointId, why: &str) -> Vec<u64> {
        let mut pending = self.pending.lock().unwrap();
        let mut failed = Vec::new();
        for (id, task) in pending.extract_if(|_, task| &task.peer == peer) {
            self.kept.lock().unwrap().remove(&id);
            let _ = task.reply.send(Err(why.to_owned()));
            failed.push(id);
        }
        failed
    }

    /// Drops peers `ids`, which its owner removed from the allowlist or ignored: their
    /// connections close. If they were on the allowlist, as `name`, they are gone on purpose
    /// (#1309): the tasks this agent gave them are told to stop and fail at once, so a plan's
    /// steps there move, and their connections close once that is sent.
    pub(super) fn drop_peers(&self, ids: &[EndpointId], name: Option<&str>) {
        let peers = self.peers.lock().unwrap();
        for id in ids {
            let failed = match name {
                Some(name) => {
                    let departure = Departure {
                        why: format!("{name} was removed from the allowlist"),
                        removed: true,
                    };
                    let why = departure.why.clone();
                    self.departed
                        .lock()
                        .unwrap()
                        .insert(*id, (name.to_owned(), departure));
                    self.fail_departed(id, &why)
                }
                None => Vec::new(),
            };
            let Some(peer) = peers.get(id) else {
                continue;
            };
            for task_id in &failed {
                let _ = peer.tx.send(Message::TaskCancel { task_id: *task_id });
            }
            // Goodbye closes the connection once the cancellations ahead of it are sent.
            if failed.is_empty() || peer.tx.send(Message::Goodbye).is_err() {
                peer.close.notify_one();
            }
        }
    }

    /// A new id for a task (or approval request) this agent gives a peer; ids go on
    /// after a restart where they are kept (see [`AgentConfig::task_ids`]).
    pub(super) fn new_task_id(&self) -> u64 {
        let id = self.next_task_id.fetch_add(1, Ordering::Relaxed);
        self.keep_task_ids();
        id
    }

    /// Makes sure no new id is `id` or below it (a task from before a restart has it).
    pub(super) fn reserve_task_id(&self, id: u64) {
        self.next_task_id
            .fetch_max(id.saturating_add(1), Ordering::Relaxed);
        self.keep_task_ids();
    }

    /// Fails `task_id`, which `peer` was given before this agent restarted, unless
    /// `peer` connects within its grace. Once a plan step is sent, later outages get
    /// their own grace.
    pub(super) fn give_up_unless_back(
        self: &Arc<Self>,
        peer: EndpointId,
        task_id: u64,
        plan_step: bool,
    ) {
        let inner = Arc::downgrade(self);
        let grace = if plan_step {
            self.step_task_grace
        } else {
            self.task_grace
        };
        tokio::spawn(async move {
            if plan_step {
                crate::awake::sleep(grace).await;
            } else {
                tokio::time::sleep(grace).await;
            }
            let Some(inner) = inner.upgrade() else {
                return;
            };
            let peers = inner.peers.lock().unwrap();
            if peers.contains_key(&peer)
                || plan_step
                    && !inner
                        .pending
                        .lock()
                        .unwrap()
                        .get(&task_id)
                        .is_some_and(|p| p.rejoining)
            {
                return;
            }
            inner.complete_pending(
                &peer,
                task_id,
                Err("it didn't come back after this agent restarted".into()),
            );
        });
    }

    fn keep_task_ids(&self) {
        if let Some(path) = &self.task_ids {
            // The latest value, whichever write lands last.
            let _write = self.task_ids_write.lock().unwrap();
            let next = self.next_task_id.load(Ordering::Relaxed);
            if let Err(e) = crate::store::write_atomic(path, next.to_string().as_bytes()) {
                eprintln!(
                    "  could not keep the next task id in {}: {e:#}",
                    path.display()
                );
            }
        }
    }

    pub(super) fn complete_pending(
        &self,
        peer: &EndpointId,
        task_id: u64,
        result: Result<Delivered, String>,
    ) {
        let mut pending = self.pending.lock().unwrap();
        // Only the peer the task was sent to may answer it.
        if pending.get(&task_id).is_some_and(|p| &p.peer == peer)
            && let Some(task) = pending.remove(&task_id)
        {
            self.kept.lock().unwrap().remove(&task_id);
            let _ = task.reply.send(result);
        }
    }

    /// What `peer` says of task `task_id`, which this agent gave it: for the task's
    /// [`super::Delegation`], and whether it waits in `peer`'s queue (#1839).
    pub(super) fn progress_from(&self, peer: EndpointId, task_id: u64, progress: Progress) {
        if let Some(task) = self.pending.lock().unwrap().get_mut(&task_id)
            && task.peer == peer
            && let Some(tx) = &task.progress
        {
            task.queued = progress.phase == Phase::Queued;
            let _ = tx.send(progress);
        }
    }

    /// Reserves a task for one reader, or answers the re-sent request with its latest
    /// progress or result. No reader can replace a running task's cancellation sender.
    fn begin_serving(
        &self,
        conn_id: u64,
        key: TaskKey,
        task: &LlmTask,
        origin: Option<&Origin>,
    ) -> Option<oneshot::Receiver<TaskStop>> {
        let peers = self.peers.lock().unwrap();
        // An old reader cannot renew a step on behalf of the current connection.
        let handle = peers
            .get(&key.0)
            .filter(|handle| handle.conn_id == conn_id)?;
        if self.controls.is_standby() {
            let _ = handle
                .tx
                .send(refused_task(key.1, peer_control::STANDBY.into()));
            return None;
        }
        let mut served = self.served.lock().unwrap();
        if *self.shutdown.borrow() {
            return None;
        }
        if let Some(running) = served.running.get_mut(&key) {
            running.awaiting_replay = None;
            running.named = None;
            let last = self.last_progress.lock().unwrap().get(&key).cloned();
            if let Some(progress) = last {
                let _ = handle.tx.send(Message::TaskProgress {
                    task_id: key.1,
                    progress,
                });
            }
            return None;
        }
        if let Some(result) = served.recent.get(&key)
            && &result.task == task
            && result.is_recent(self.step_retention)
        {
            let _ = handle.tx.send(result.message.clone());
            return None;
        }
        if self.paused.load(Ordering::Relaxed) {
            let why = format!("{} is {}", self.name, PauseSource::Owner.reason());
            let _ = handle.tx.send(refused_task(key.1, why));
            return None;
        }
        let (cancel, stop) = oneshot::channel();
        served.running.insert(
            key,
            ServedTask {
                cancel: Some(cancel),
                plan_step: is_plan_step(origin),
                label: origin
                    .and_then(Origin::describe)
                    .map(|label| peer_control::clean_label(&label)),
                awaiting_replay: None,
                named: None,
                branch: task.pull_request.as_ref().map(|ask| ask.branch.clone()),
                sessions: crate::housekeeping::SessionIds::default(),
            },
        );
        Some(stop)
    }

    fn finish_serving(&self, key: TaskKey, task: LlmTask, result: Message) {
        let mut served = self.served.lock().unwrap();
        let running = served.running.remove(&key).expect("reserved task");
        served
            .recent
            .retain(|_, result| result.is_recent(self.step_retention));
        served.recent.insert(
            key,
            RecentResult {
                task,
                message: result,
                at: tokio::time::Instant::now(),
                plan_step: running.plan_step,
                sessions: running.sessions,
            },
        );
        served.pulls.remove(&key);
        served.paused_pulls.remove(&key);
        self.served_finished.notify_waiters();
    }

    pub(super) fn stop_serving(&self) -> bool {
        // Close admission under the same lock as reserving a new served task.
        let mut served = self.served.lock().unwrap();
        self.shutdown.send_replace(true);
        for task in served.running.values_mut() {
            task.stop(TaskStop::Shutdown);
        }
        !served.running.is_empty()
    }

    /// Once admission is closed, wait for the remaining tasks to clean up and audit.
    pub(super) async fn wait_for_served_tasks(&self) {
        loop {
            let finished = self.served_finished.notified();
            if self.served.lock().unwrap().running.is_empty() {
                return;
            }
            finished.await;
        }
    }

    /// Stops ordinary tasks when their requester's task grace expired.
    fn cancel_served(&self, peer: &EndpointId) {
        let mut served = self.served.lock().unwrap();
        for ((p, _), task) in &mut served.running {
            if p == peer && !task.plan_step {
                task.stop(TaskStop::RequesterGone);
            }
        }
        served
            .recent
            .retain(|(p, _), result| p != peer || result.plan_step);
    }

    fn expire_requester_absence(&self, peer: EndpointId, conn_id: u64) {
        let left = self.left.lock().unwrap();
        if left.get(&peer).map(|outage| outage.conn_id) != Some(conn_id) {
            return;
        }
        for ((p, _), task) in &mut self.served.lock().unwrap().running {
            if *p == peer && task.plan_step {
                task.stop(TaskStop::RequesterAbsent);
            }
        }
    }

    /// Gives a reconnected peer time to ask again, without affecting steps it re-sends.
    /// Called with `peers` locked so replay cannot race marking the tasks. A step the peer
    /// names as one its kept runs still wait for waits longer (see [`Self::keep_named_steps`]).
    fn wait_for_step_replays(self: &Arc<Self>, peer: EndpointId, conn_id: u64) {
        let mut waiting = false;
        for ((p, _), task) in &mut self.served.lock().unwrap().running {
            if *p == peer && task.plan_step && task.cancel.is_some() {
                task.awaiting_replay = Some(conn_id);
                waiting = true;
            }
        }
        if !waiting {
            return;
        }
        self.stop_unreplayed(peer, conn_id, self.step_replay_grace, false);
    }

    /// Keeps the plan steps `peer` names on connection `conn_id` as ones its kept runs still
    /// wait for (#1991) past the grace it has to ask again, up to
    /// [`AgentConfig::step_named_wait`]: its restart may take longer than the grace before its
    /// runs go on. Each one still stops once that wait runs out unless the peer sends it again
    /// or stops it. Steps it doesn't name stop after the grace, as before.
    pub(super) fn keep_named_steps(self: &Arc<Self>, peer: EndpointId, conn_id: u64, ids: &[u64]) {
        let peers = self.peers.lock().unwrap();
        // An old reader cannot name steps on behalf of the current connection.
        if peers.get(&peer).map(|handle| handle.conn_id) != Some(conn_id) {
            return;
        }
        let mut named = false;
        for ((p, task_id), task) in &mut self.served.lock().unwrap().running {
            if *p == peer && task.awaiting_replay == Some(conn_id) && ids.contains(task_id) {
                task.named = Some(conn_id);
                named = true;
            }
        }
        drop(peers);
        if named {
            self.stop_unreplayed(peer, conn_id, self.step_named_wait, true);
        }
    }

    /// Once `wait` has passed, stops `peer`'s plan steps still waiting since connection
    /// `conn_id` for it to ask again: those it named (`named`), or those it didn't.
    fn stop_unreplayed(
        self: &Arc<Self>,
        peer: EndpointId,
        conn_id: u64,
        wait: Duration,
        named: bool,
    ) {
        let deadline = tokio::time::Instant::now() + wait;
        let inner = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep_until(deadline).await;
            let Some(inner) = inner.upgrade() else { return };
            let peers = inner.peers.lock().unwrap();
            if !peers.contains_key(&peer) {
                return; // A new outage is in progress; wait for its own limits.
            }
            for ((p, _), task) in &mut inner.served.lock().unwrap().running {
                if *p == peer
                    && task.awaiting_replay == Some(conn_id)
                    && (task.named == Some(conn_id)) == named
                {
                    task.stop(TaskStop::NotReplayed);
                }
            }
        });
    }

    /// Names to `peer`, as it connects, the plan steps this agent's kept runs still wait for
    /// there and haven't sent again (#1991), so it keeps them past its grace.
    pub(super) fn name_kept_steps(&self, peer: EndpointId, tx: &mpsc::UnboundedSender<Message>) {
        let mut task_ids: Vec<u64> = self
            .named_steps
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p)| **p == peer)
            .map(|(task_id, _)| *task_id)
            .collect();
        if task_ids.is_empty() {
            return;
        }
        task_ids.sort_unstable();
        let _ = tx.send(Message::KeptSteps { task_ids });
    }

    /// Cancels the tasks this agent gave its peers, except those a plan run waits for
    /// again after a restart (see [`Agent::keep_on_exit`]).
    /// Whether there was anything to say.
    pub(super) fn cancel_delegations_on_shutdown(&self) -> bool {
        let peers = self.peers.lock().unwrap();
        let mut said = false;
        let kept = self.kept.lock().unwrap().clone();
        let pending: Vec<(EndpointId, u64)> = self
            .pending
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, _)| !kept.contains(id))
            .map(|(id, p)| (p.peer, *id))
            .collect();
        for (peer, task_id) in pending {
            if let Some(handle) = peers.get(&peer) {
                said |= handle.tx.send(Message::TaskCancel { task_id }).is_ok();
            }
        }
        said
    }

    /// Reports progress to the requester and keeps the last live update for a reconnect. A
    /// pull request step's progress names its pull request and how CI stands on its head.
    pub(super) fn send_progress(&self, peer: &EndpointId, task_id: u64, mut progress: Progress) {
        {
            let served = self.served.lock().unwrap();
            if let Some((pull, _, asks)) = served.pulls.get(&(*peer, task_id)) {
                if progress.pull.is_none() {
                    progress.pull = Some(pull.clone());
                }
                if progress.ci.is_none() {
                    progress.ci = *asks.ci.lock().unwrap();
                }
                // A round merging its base branch in says so all along (#1943).
                progress.merging |= asks.merging.load(Ordering::SeqCst);
            }
        }
        if progress.retro.is_none() {
            // A round (or a chunk of a check's output, a notice for the feed or a development
            // fact) is reported once: a reconnect mustn't count it again.
            let kept = Progress {
                pull_round: None,
                lesson_fact: None,
                output: None,
                notice: None,
                ..progress.clone()
            };
            self.last_progress
                .lock()
                .unwrap()
                .insert((*peer, task_id), kept);
        }
        if let Some(handle) = self.peers.lock().unwrap().get(peer) {
            let _ = handle.tx.send(Message::TaskProgress { task_id, progress });
        }
    }

    /// Tells the tasks waiting for `peer` that it dropped and they wait for it.
    fn report_reconnecting(&self, peer: &EndpointId, name: &str) {
        for task in self.pending.lock().unwrap().values() {
            if &task.peer == peer
                && let Some(progress) = &task.progress
            {
                let grace = if task.is_plan_step() {
                    self.step_task_grace
                } else {
                    self.task_grace
                };
                let text = format!(
                    "lost the connection to {name}; waiting up to {} s for it to come back",
                    grace.as_secs()
                );
                let _ = progress.send(Progress::new(Phase::Reconnecting, text));
            }
        }
    }
}

/// The name a peer's owner is read by, as its hello or `display_name` message says it, kept
/// only as one the owner could set (see [`crate::profile::check_display_name`]).
fn shown_name(name: Option<String>) -> Option<String> {
    crate::profile::check_display_name(&name?).ok().flatten()
}

/// A peer's models as its hello says, kept only as far as they make sense: well-formed
/// names, at most 50 per provider, a default only if it is one of the allowed, and
/// reasoning efforts only if they are ones (the default only if allowed).
fn clean_models(models: crate::models::Models) -> crate::models::Models {
    let ok = |m: &String| crate::models::check_name(m).is_ok();
    let effort_ok = |e: &String| crate::models::check_effort(e).is_ok();
    models
        .into_iter()
        .map(|(provider, choice)| {
            let allowed: Vec<String> = choice.allowed.into_iter().filter(ok).take(50).collect();
            let default = choice.default.filter(ok).filter(|d| {
                allowed.is_empty() || allowed.iter().any(|m| m.eq_ignore_ascii_case(d))
            });
            let mut efforts: Vec<String> = Vec::new();
            for effort in choice.efforts.iter().filter(|e| effort_ok(e)) {
                let effort = effort.to_ascii_lowercase();
                if !efforts.contains(&effort) {
                    efforts.push(effort);
                }
            }
            efforts.sort_by_key(|e| crate::models::EFFORTS.iter().position(|x| x == e));
            let effort = choice
                .effort
                .filter(effort_ok)
                .map(|e| e.to_ascii_lowercase())
                .filter(|e| efforts.is_empty() || efforts.contains(e));
            // Its context windows: known names only, `default` always among them.
            let mut contexts: Vec<String> = Vec::new();
            for context in choice
                .contexts
                .iter()
                .filter(|c| crate::models::is_context(c))
            {
                let context = context.trim().to_ascii_lowercase();
                if !contexts.contains(&context) {
                    contexts.push(context);
                }
            }
            if !contexts.is_empty() && !contexts.iter().any(|c| c == "default") {
                contexts.push("default".to_owned());
            }
            if contexts.len() == crate::models::CONTEXTS.len() {
                contexts.clear();
            }
            contexts.sort_by_key(|c| crate::models::CONTEXTS.iter().position(|x| x == c));
            let context = choice
                .context
                .filter(|c| crate::models::is_context(c))
                .map(|c| c.trim().to_ascii_lowercase())
                .filter(|c| contexts.is_empty() || contexts.contains(c));
            (
                provider,
                crate::models::ModelChoice {
                    default,
                    allowed,
                    effort,
                    efforts,
                    context,
                    contexts,
                },
            )
        })
        .filter(|(_, choice)| !choice.is_empty())
        .collect()
}

/// A connection to peer `id` in its handshake, counted in [`Inner::handshaking`] until
/// this is dropped (registered, refused or failed).
pub(super) struct Handshake<'a> {
    inner: &'a Inner,
    id: EndpointId,
}

impl<'a> Handshake<'a> {
    fn begin(inner: &'a Inner, id: EndpointId) -> Self {
        *inner.handshaking.lock().unwrap().entry(id).or_default() += 1;
        Self { inner, id }
    }
}

impl Drop for Handshake<'_> {
    fn drop(&mut self) {
        let mut handshaking = self.inner.handshaking.lock().unwrap();
        if let Some(n) = handshaking.get_mut(&self.id) {
            *n -= 1;
            if *n == 0 {
                handshaking.remove(&self.id);
            }
        }
    }
}

/// A dial to peer `id`, in [`Inner::dialing`] until this is dropped: once its connection's
/// handshake ends (registered, refused or failed), or its connecting failed. Another dial
/// to the peer meanwhile (e.g. `keep_connected` right after an explicit connect, or gossip)
/// is skipped: two connections from one side, in their handshakes at once, could be kept
/// differently by the two sides, each closing the one the other kept.
pub(super) struct Dialing {
    inner: Arc<Inner>,
    id: EndpointId,
}

impl Dialing {
    fn begin(inner: &Arc<Inner>, id: EndpointId) -> Option<Self> {
        inner.dialing.lock().unwrap().insert(id).then(|| Self {
            inner: inner.clone(),
            id,
        })
    }
}

impl Drop for Dialing {
    fn drop(&mut self) {
        self.inner.dialing.lock().unwrap().remove(&self.id);
    }
}

/// Runs a connection to a peer: dialed by this agent (with its [`Dialing`]) or accepted.
async fn run_connection(
    inner: Arc<Inner>,
    conn: Connection,
    mut send: SendStream,
    recv: RecvStream,
    dialed: Option<Dialing>,
) -> Result<()> {
    let outbound = dialed.is_some();
    let peer_id = conn.remote_id();
    let handshake = Handshake::begin(&inner, peer_id);
    let mut lines = BufReader::new(recv).lines();

    let advertised_upgrade = inner.allows_peer_upgrade(&peer_id);
    let advertised_control = inner.allows_peer_control(&peer_id);
    let hello = Message::Hello {
        name: inner.name.clone(),
        version: Some(inner.upgrades.version.clone()),
        addr: inner.endpoint.addr(),
        capabilities: inner.capabilities(),
        shares: inner.shares_for(&peer_id),
        owner: inner.owner.clone(),
        role: inner.role.clone(),
        models: inner.models_offered(),
        offers: inner.offers_for(Some(&inner.capabilities())),
        agent: inner
            .deployed
            .as_ref()
            .and_then(|d| d.current().ok())
            .map(|p| p.label()),
        catalog: inner.catalog_for(&peer_id),
        private_chat: inner.private_chat,
        exact_effort: inner.executor.is_some(),
        chat_context: true,
        chat_workiq: inner.chat_workiq_gateway(&peer_id).is_some(),
        can_upgrade: advertised_upgrade,
        can_control: advertised_control,
        lead_turns: inner.runs_lead_turns(),
        check_runs: true,
        repo_links: inner.repo_link_profile.is_some(),
        repo_connects: inner.repo_link_profile.is_some(),
        images: inner.executor.is_some(),
        ranks: true,
        reviews: inner.reviews_for(&peer_id),
        recovery: inner.recovery,
        os: Some(std::env::consts::OS.to_owned()),
        display_name: inner.display_name.lock().unwrap().clone(),
    };
    if let Message::Hello { catalog, .. } = &hello {
        inner
            .catalog_sent
            .lock()
            .unwrap()
            .insert(peer_id, catalog.clone());
    }
    write_message(&mut send, &hello).await?;
    let first = tokio::time::timeout(HELLO_WAIT, lines.next_line())
        .await
        .map_err(|_| anyhow!("no hello within {}s", HELLO_WAIT.as_secs()))??
        .context("peer closed before hello")?;
    let Message::Hello {
        name: announced,
        version,
        addr,
        capabilities,
        shares,
        owner,
        role,
        models,
        offers,
        agent,
        catalog,
        private_chat,
        exact_effort,
        chat_context,
        chat_workiq,
        can_upgrade,
        can_control,
        lead_turns,
        check_runs,
        repo_links,
        repo_connects,
        images,
        ranks,
        reviews,
        recovery,
        os,
        display_name,
    } = serde_json::from_str(&first)?
    else {
        bail!("expected hello");
    };
    // Gossiped addresses must belong to the authenticated peer.
    let addr = EndpointAddr::from_parts(peer_id, addr.addrs);
    let name = inner
        .trust
        .lock()
        .unwrap()
        .get(&peer_id)
        .map(|p| p.name.clone())
        .unwrap_or(announced);
    if let Some(recovery) = recovery {
        inner.remember_recovery(peer_id, recovery);
    }
    if let Some(os) = os {
        inner.remember_os(peer_id, &os);
    }

    let (tx, mut rx) = mpsc::unbounded_channel();
    let close = Arc::new(Notify::new());
    let conn_id = inner.next_conn_id.fetch_add(1, Ordering::Relaxed);
    let handle = PeerHandle {
        conn_id,
        name: name.clone(),
        version: version
            .map(|v| v.strip_prefix('v').unwrap_or(&v).to_owned())
            .filter(|v| !v.is_empty() && v.len() <= 64 && !v.chars().any(char::is_control)),
        can_upgrade,
        advertised_upgrade,
        can_control,
        advertised_control,
        control_scope: crate::protocol::ControlScope::default(),
        advertised_scope: crate::protocol::ControlScope::default(),
        availability: None,
        legacy_control: None,
        sent_availability: None,
        sent_withheld_load: None,
        folders: None,
        standby_goodbye: false,
        addr,
        offers: crate::models::clean_offers(offers, &capabilities),
        capabilities,
        shares,
        owner,
        role,
        display_name: shown_name(display_name),
        agent: agent.filter(|a| a.len() <= 140 && !a.chars().any(char::is_control)),
        load: None,
        machine: None,
        housekeeping: None,
        models: clean_models(models),
        private_chat,
        exact_effort,
        chat_workiq,
        lead_turns,
        check_runs,
        repo_links,
        repo_connects,
        images,
        ranks,
        queue: Vec::new(),
        reviews: peer_reviews::clean_reviews(reviews),
        context_conn: chat_context.then(|| conn.clone()),
        tx: tx.clone(),
        close: close.clone(),
    };
    let known = inner.known_addrs();
    if matches!(
        inner.register(peer_id, handle, outbound),
        Registration::Rejected
    ) {
        return Ok(());
    }
    drop(handshake);
    drop(dialed);
    inner.received_catalog(peer_id, &name, catalog);
    inner.send_held(peer_id, &tx);
    // The steps its kept runs still wait for there, named before any is sent again (#1991).
    inner.name_kept_steps(peer_id, &tx);
    // It proves its GitHub account again on every connection.
    inner.challenge_account(peer_id, conn_id, &tx, None);
    // And asks GitHub again about its folders whose check failed for a moment: the network
    // may be back (#1600).
    inner.peer_connected.send_replace(Some(Instant::now()));
    // A shutdown that raced with this handshake missed our close handle.
    if *inner.shutdown.borrow() {
        close.notify_one();
    }

    let writer = inner.clone();
    let writer_close = close.clone();
    let writer_task = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if matches!(msg, Message::Chat { .. } | Message::PrivateChat { .. })
                && !writer.with_chat_allowlist(|allowed| allowed(&peer_id))
            {
                continue;
            }
            if write_message(&mut send, &msg).await.is_err() {
                break;
            }
            if matches!(msg, Message::Goodbye) {
                let _ = send.finish();
                // Give older peers time to see the FIN.
                let _ = tokio::time::timeout(Duration::from_millis(200), send.stopped()).await;
                writer_close.notify_one();
                break;
            }
        }
    });
    let _ = tx.send(Message::Peers { addrs: known });
    {
        let mut slots = inner.slots.lock().unwrap();
        if slots.refresh_machine(inner.machine.as_ref()) {
            inner.announce_load(&slots);
        } else {
            inner.announce_load_to(&slots, &peer_id);
        }
    }
    // Requests still waiting for this peer may have been queued on a connection that
    // was replaced: send them again (the peer ignores ones it already has).
    // Queue the replay before a concurrent CancelOnDrop can remove and cancel it.
    inner.pending.lock().unwrap().retain(|_, pending| {
        if pending.peer == peer_id
            && let Some(msg) = &pending.request
        {
            if matches!(msg, Message::TaskRequest { task, .. }
                if (task.exact_effort && !exact_effort)
                    || (task.question_only && !chat_context)
                    || (task.lead.is_some() && !lead_turns)
                    || (task.check_run.is_some() && !check_runs)
                    || (!task.images.is_empty() && !images))
            {
                // Closing the reply fails the request rather than running it with
                // different settings after a reconnect to an older version.
                return false;
            }
            if tx.send(msg.clone()).is_ok() {
                pending.rejoining = false;
            }
        }
        true
    });

    let result = async {
        loop {
            let line = tokio::select! {
                line = lines.next_line() => line?,
                stream = conn.accept_bi() => {
                    let Ok((send, recv)) = stream else { break };
                    if chat_context && let Ok(slot) = inner.context_slots.clone().try_acquire_owned() {
                        let inner = inner.clone();
                        tokio::spawn(async move {
                            // No stream error, query, excerpt, or citation goes to any log or event.
                            let _ = tokio::time::timeout(
                                inner.context_serve_timeout,
                                inner.serve_context(peer_id, conn_id, send, recv, slot),
                            ).await;
                        });
                    }
                    continue;
                }
                _ = close.notified() => break,
            };
            let Some(line) = line else { break };
            let message = serde_json::from_str::<Message>(&line)?;
            if inner.controls.is_standby() && !peer_control::accept_in_standby(&message, &tx) {
                continue;
            }
            match message {
                Message::Goodbye => break,
                Message::Chat { from, text } => {
                    let question = crate::standin::peers::question_in(&text).map(str::to_owned);
                    let allowed = inner.with_chat_allowlist(|allowed| {
                        let allowed = allowed(&peer_id);
                        if allowed {
                            let _ = inner.events.send(Event::Chat {
                                from,
                                text,
                                peer: peer_id,
                            });
                        }
                        allowed
                    });
                    if allowed && let Some(question) = question {
                        inner.ask_standin(peer_id, question);
                    }
                }
                Message::PrivateChat { recipients, text } => {
                    if private_chat {
                        inner.receive_private_chat(peer_id, recipients, text);
                    }
                }
                Message::Peers { addrs } => {
                    // Only allowlisted peers are dialed; dial() enforces it.
                    for addr in addrs.into_iter().filter(|a| inner.is_trusted(&a.id)) {
                        let inner = inner.clone();
                        tokio::spawn(async move {
                            let _ = dial(inner, addr).await;
                        });
                    }
                }
                Message::UpgradeRequest { request_id, version } => {
                    inner.receive_upgrade(peer_id, conn_id, request_id, &version, false);
                }
                Message::UpgradeNow { request_id, version } => {
                    inner.receive_upgrade(peer_id, conn_id, request_id, &version, true);
                }
                Message::UpgradePermission { allowed } => {
                    inner.upgrade_permission(peer_id, conn_id, allowed);
                }
                Message::UpgradeStatus { request_id, status } => {
                    inner.upgrade_status(peer_id, request_id, status);
                }
                Message::ControlRequest { request_id, state, now, origin } => {
                    inner.receive_control(peer_id, conn_id, request_id, state, now, origin);
                }
                Message::ControlStatus { request_id, status } => {
                    inner.control_status(peer_id, conn_id, request_id, status);
                }
                Message::ControlPermission { allowed, scope } => {
                    let scope = scope.unwrap_or_default();
                    if let Some(handle) = inner.peers.lock().unwrap().get_mut(&peer_id)
                        && handle.conn_id == conn_id
                        && (handle.can_control != allowed || handle.control_scope != scope)
                    {
                        handle.can_control = allowed;
                        handle.control_scope = scope;
                        if !allowed {
                            handle.availability = None;
                            handle.legacy_control = None;
                        }
                        let _ = inner.events.send(Event::PeerBusy { id: peer_id });
                    }
                }
                Message::ControlAvailability { availability } => {
                    inner.control_availability(peer_id, conn_id, availability);
                }
                Message::LimitsRequest { request_id, limits, reset } => {
                    inner.receive_limits(peer_id, conn_id, request_id, limits, reset);
                }
                Message::LimitsStatus { request_id, limits, refused } => {
                    inner.limits_status(peer_id, request_id, limits, refused);
                }
                Message::CapacityProposal { proposal } => {
                    inner.receive_limit_proposal(peer_id, conn_id, *proposal);
                }
                Message::TaskRequest {
                    task_id,
                    task,
                    origin,
                    rank,
                } => {
                    let task = *task;
                    let key = (peer_id, task_id);
                    // While a restart its owner asked for waits, no new task starts (#1800): one
                    // already served is sent again only on a new connection, and is answered.
                    let known = {
                        let served = inner.served.lock().unwrap();
                        served.running.contains_key(&key) || served.recent.contains_key(&key)
                    };
                    let work = if inner.upgrades.holds_new_work_off() && !known {
                        None
                    } else {
                        inner.upgrades.try_work(Some(peer_upgrade::WorkKind::PeerTask))
                    };
                    let Some(work) = work else {
                        // A machine stop: a plan step waits for this agent to come back (#1264).
                        let _ = tx.send(Message::TaskResult {
                            task_id,
                            ok: false,
                            output: peer_upgrade::UPGRADING.into(),
                            evidence: None,
                            patch: None,
                            refused: true,
                            stopped: Some(peer_upgrade::UPGRADING.into()),
                            model: None,
                            usage: None,
                            round: None,
                            model_refused: None,
                            quota: inner.answer_quota(&peer_id, None),
                        });
                        continue;
                    };
                    let Some(cancel_rx) = inner.begin_serving(conn_id, key, &task, origin.as_ref())
                    else {
                        // Sent again on a new connection, it waits at the rank its requester
                        // gives it now (#1839).
                        inner.rerank(key, rank);
                        continue;
                    };
                    inner.rank_served(key, rank);
                    let (inner, from) = (inner.clone(), name.clone());
                    let original = task.clone();
                    tokio::spawn(async move {
                        let _work = work;
                        let (result, refused, machine_stop, moved) = inner
                            .serve_task(&peer_id, &from, task_id, task, origin, cancel_rx)
                            .await;
                        let msg =
                            inner.task_answer(&peer_id, task_id, result, refused, machine_stop, moved);
                        let sent = {
                            // Queue the real result before another thread sees this task as
                            // finished and closes the connection (e.g. on standby).
                            let peers = inner.peers.lock().unwrap();
                            let sent = peers
                                .get(&peer_id)
                                .is_some_and(|handle| handle.tx.send(msg.clone()).is_ok());
                            inner.finish_serving(key, original, msg.clone());
                            sent
                        };
                        inner.forget_rank(&key);
                        if !sent {
                            inner.deliver(peer_id, msg).await;
                        }
                    });
                }
                Message::ApprovalRequest {
                    task_id,
                    title,
                    text,
                    mut preview,
                    prototype,
                    changes,
                } => {
                    // One it answered already, asked for again by its requester back from a
                    // restart, gets the same answer: one the requester lost, or missed while it
                    // was away, isn't asked of this agent's user a second time (#1800).
                    if let Some(answer) = inner.kept_answer(&peer_id, task_id) {
                        let _ = tx.send(answer);
                        continue;
                    }
                    if preview.is_empty() {
                        preview = prototype
                            .into_iter()
                            .map(|(path, text)| {
                                (format!("{}{path}", crate::preview::PROTOTYPE_DIR), text)
                            })
                            .collect();
                    }
                    let ask = ApprovalAsk {
                        title,
                        text,
                        preview,
                        changes,
                    };
                    if inner
                        .add_approval(peer_id, name.clone(), task_id, ask, None)
                        .is_none()
                    {
                        if inner.controls.is_standby() {
                            let _ = tx.send(refused_task(task_id, peer_control::STANDBY.into()));
                            continue;
                        }
                        let msg = Message::TaskResult {
                            task_id,
                            ok: false,
                            output: format!(
                                "{} has too many open approval requests from you",
                                inner.name
                            ),
                            evidence: None,
                            patch: None,
                            refused: true,
                            stopped: None,
                            model: None,
                            usage: None,
                            round: None,
                            model_refused: None,
                            quota: None,
                        };
                        let _ = tx.send(msg);
                    }
                }
                Message::TaskCancel { task_id } => {
                    inner.withdraw_approval(&peer_id, task_id);
                    let key = (peer_id, task_id);
                    let mut served = inner.served.lock().unwrap();
                    // A pull request step's review or CI-fix round in progress hands on what
                    // it changed and hadn't committed, for where its requester moves it (#1600).
                    if let Some((_, _, asks)) = served.pulls.get(&key) {
                        asks.hand_on_round();
                    }
                    if let Some(task) = served.running.get_mut(&key) {
                        task.stop(TaskStop::Requested);
                    }
                }
                // Its requester's kept runs still wait for these steps (#1991).
                Message::KeptSteps { task_ids } => {
                    inner.keep_named_steps(peer_id, conn_id, &task_ids);
                }
                // Its requester changed where its task waits in the queue (#1839).
                Message::TaskRank { task_id, rank } => inner.rerank((peer_id, task_id), rank),
                Message::PullRetry { task_id } => {
                    if let Some((_, signal, _)) =
                        inner.served.lock().unwrap().pulls.get(&(peer_id, task_id))
                    {
                        signal.notify_one();
                    }
                }
                Message::PullPause { task_id, paused } => {
                    let key = (peer_id, task_id);
                    let mut served = inner.served.lock().unwrap();
                    if served.running.contains_key(&key) {
                        served
                            .paused_pulls
                            .entry(key)
                            .or_insert_with(|| watch::Sender::new(false))
                            .send_replace(paused);
                    }
                }
                Message::PullUpdate { task_id } => {
                    if let Some((_, signal, asks)) =
                        inner.served.lock().unwrap().pulls.get(&(peer_id, task_id))
                    {
                        asks.update.store(true, Ordering::SeqCst);
                        signal.notify_one();
                    }
                }
                Message::PullRunCi { task_id } => {
                    if let Some((_, signal, asks)) =
                        inner.served.lock().unwrap().pulls.get(&(peer_id, task_id))
                    {
                        asks.run_ci.store(true, Ordering::SeqCst);
                        signal.notify_one();
                    }
                }
                Message::PullAddressReviews { task_id } => {
                    if let Some((_, _, asks)) =
                        inner.served.lock().unwrap().pulls.get(&(peer_id, task_id))
                    {
                        asks.address_reviews.store(true, Ordering::SeqCst);
                        asks.wake.notify_one();
                    }
                }
                Message::TaskResult {
                    task_id,
                    ok,
                    output,
                    evidence,
                    patch,
                    refused,
                    stopped,
                    model,
                    usage,
                    round,
                    model_refused,
                    quota,
                } => {
                    // Where its hourly quota for this agent stands, and whether it refused the
                    // task for it (#2205).
                    let quota =
                        inner.quota_answered(peer_id, task_id, refused && !ok, quota, &output);
                    let verified = evidence.as_ref().is_some_and(|e| {
                        e.verify(&peer_id, &output).is_ok()
                            && e.git
                                .as_ref()
                                .and_then(|g| g.patch_sha256.as_deref())
                                .is_none_or(|hash| {
                                    patch
                                        .as_ref()
                                        .is_none_or(|p| sha256_hex(p.as_bytes()) == hash)
                                })
                            // A team run is checked through: every step's evidence.
                            && e.team.as_ref().is_none_or(|run| {
                                crate::runs::verify_team(run, &peer_id.to_string()).is_ok()
                            })
                    });
                    // A peer stopping on purpose says so in its tasks' results first: its
                    // plan steps move at once (#1309).
                    if refused && stopped.as_deref().is_some_and(stopped_on_purpose) {
                        inner
                            .departed
                            .lock()
                            .unwrap()
                            .entry(peer_id)
                            .or_insert_with(|| {
                                let why = format!("{name} stopped on purpose");
                                (name.clone(), Departure { why, removed: false })
                            });
                    }
                    // Its provider refused the model at session start (#1963): the peer is kept
                    // as unable to run it for a while, and lists its models again. A peer that
                    // ran a model it refused before can run it again.
                    let model = model
                        .map(|m| crate::llm::clean_model(&m))
                        .filter(|m| !m.is_empty());
                    let model_refused = model_refused
                        .filter(|_| refused && !ok)
                        .map(|said| inner.model_refused(peer_id, said));
                    if model_refused.is_none()
                        && let Some(model) = &model
                    {
                        inner.model_ran(peer_id, model);
                    }
                    inner.complete_pending(
                        &peer_id,
                        task_id,
                        Ok(Delivered {
                            ok,
                            output,
                            evidence: evidence.map(|e| *e),
                            patch,
                            verified,
                            refused,
                            // A refusal can be a machine stop too (an upgrade, #1264).
                            stopped: stopped
                                .filter(|_| !ok)
                                .map(|why| clean_stop_reason(&why))
                                .filter(|why| !why.is_empty()),
                            // A peer's word, shown as such: a short, single-line name.
                            model,
                            usage: usage.and_then(Usage::checked),
                            // Only a stopped task hands on a round in progress (#1600).
                            round: round.filter(|_| !ok),
                            model_refused,
                            quota_refused: quota.is_some_and(|quota| quota.refused),
                        }),
                    );
                }
                Message::TaskProgress { task_id, progress } => {
                    inner.progress_from(peer_id, task_id, progress);
                }
                Message::LeadCall {
                    task_id,
                    call_id,
                    method,
                    params,
                } => lead::called(&inner, peer_id, task_id, call_id, method, params, &tx),
                Message::LeadReply {
                    task_id,
                    call_id,
                    result,
                    error,
                } => inner.lead.replied(peer_id, task_id, call_id, result, error),
                Message::Load {
                    running,
                    queued,
                    slots,
                    yours,
                    waiting,
                    paused,
                    machine,
                    queue_limit,
                    room,
                    machine_withheld,
                    folders,
                    housekeeping,
                    queue,
                    quota,
                } => {
                    if let Some(handle) = inner.peers.lock().unwrap().get_mut(&peer_id)
                        && handle.conn_id == conn_id
                    {
                        // Its hourly quota for this agent (#2205).
                        if let Some(quota) = &quota {
                            inner.quota_reported(peer_id, quota);
                        }
                        // An agent that reports its folders' tasks always does (#1286).
                        if folders.is_some() && handle.folders != folders {
                            handle.folders = folders;
                            let _ = inner.events.send(Event::PeerBusy { id: peer_id });
                        }
                        // Where this agent's tasks wait in its queue (#1839).
                        let reordered = handle.queue != queue;
                        handle.queue = queue;
                        let reported = reordered || handle.housekeeping != housekeeping;
                        handle.housekeeping = housekeeping;
                        let load = Some(PeerLoad {
                            running,
                            queued,
                            slots,
                            yours,
                            waiting,
                            paused,
                            queue_limit,
                            room,
                            machine_withheld,
                            quota: None,
                        });
                        let machine = machine.and_then(|mut report| {
                            report.id = machine_id(&report.id)?;
                            if let Some(owner) = &mut report.owner {
                                owner.set_by = owner
                                    .set_by
                                    .take()
                                    .filter(|name| crate::profile::name_ok(name));
                            }
                            Some(report)
                        });
                        if handle.load != load || handle.machine != machine {
                            let was = inner.owner_pause(peer_id, handle);
                            if !paused {
                                handle.legacy_control = None;
                            }
                            handle.load = load;
                            handle.machine = machine;
                            inner.notice_owner_pause(peer_id, handle, was);
                            let _ = inner.events.send(Event::PeerBusy { id: peer_id });
                        } else if reported {
                            let _ = inner.events.send(Event::PeerBusy { id: peer_id });
                        }
                    }
                }
                Message::Telemetry { machine, samples } => {
                    let current = inner
                        .peers
                        .lock()
                        .unwrap()
                        .get(&peer_id)
                        .is_some_and(|handle| handle.conn_id == conn_id);
                    if current && let Some(machine) = machine_id(&machine) {
                        let now_ms = crate::check_history::now_ms();
                        inner
                            .machine_history
                            .lock()
                            .unwrap()
                            .add(&machine, now_ms, samples);
                        let _ = inner.events.send(Event::PeerBusy { id: peer_id });
                    }
                }
                Message::Shares { shares } => {
                    if let Some(handle) = inner.peers.lock().unwrap().get_mut(&peer_id)
                        && handle.conn_id == conn_id
                        && handle.shares != shares
                    {
                        handle.shares = shares;
                        let _ = inner.events.send(Event::PeerShares { id: peer_id });
                    }
                }
                Message::Models { models, offers } => {
                    if let Some(handle) = inner.peers.lock().unwrap().get_mut(&peer_id)
                        && handle.conn_id == conn_id
                    {
                        let models = clean_models(models);
                        let offers = crate::models::clean_offers(offers, &handle.capabilities);
                        if handle.models != models || handle.offers != offers {
                            handle.models = models;
                            handle.offers = offers;
                            let _ = inner.events.send(Event::PeerModels { id: peer_id });
                        }
                    }
                }
                Message::ModelsRequest { provider } => {
                    super::Agent {
                        inner: inner.clone(),
                    }
                    .relist_for_peer(provider);
                }
                Message::Catalog { entries } => {
                    inner.received_catalog(peer_id, &name, entries);
                }
                Message::DisplayName { display_name } => {
                    let display_name = shown_name(display_name);
                    if let Some(handle) = inner.peers.lock().unwrap().get_mut(&peer_id)
                        && handle.conn_id == conn_id
                        && handle.display_name != display_name
                    {
                        handle.display_name = display_name;
                        let _ = inner.events.send(Event::PeerName { id: peer_id });
                    }
                }
                Message::BundleRequest {
                    request_id,
                    agent,
                    version,
                } => {
                    let (inner, tx) = (inner.clone(), tx.clone());
                    tokio::spawn(async move {
                        let sent = inner.bundle_for(peer_id, agent, version).await;
                        let (bundle, error) = match sent {
                            Ok(bundle) => (Some(Box::new(bundle)), None),
                            Err(why) => (None, Some(why)),
                        };
                        let _ = tx.send(Message::Bundle {
                            request_id,
                            bundle,
                            error,
                        });
                    });
                }
                Message::Bundle {
                    request_id,
                    bundle,
                    error,
                } => {
                    let mut waits = inner.bundles.lock().unwrap();
                    // Only the peer it was asked of answers it.
                    if waits.get(&request_id).is_some_and(|w| w.peer == peer_id)
                        && let Some(wait) = waits.remove(&request_id)
                    {
                        let _ = wait.reply.send(match (bundle, error) {
                            (Some(bundle), _) => Ok(*bundle),
                            (None, why) => Err(why.unwrap_or_else(|| "no bundle came".into())),
                        });
                    }
                }
                Message::Reviews { reviews } => {
                    let reviews = peer_reviews::clean_reviews(reviews);
                    if let Some(handle) = inner.peers.lock().unwrap().get_mut(&peer_id)
                        && handle.conn_id == conn_id
                        && handle.reviews != reviews
                    {
                        handle.reviews = reviews;
                        let _ = inner.events.send(Event::PeerShares { id: peer_id });
                    }
                }
                Message::ReviewRequest { request_id, ask } => {
                    let (inner, tx) = (inner.clone(), tx.clone());
                    tokio::spawn(async move {
                        let answer = inner.review_for(peer_id, *ask).await;
                        let _ = tx.send(Message::ReviewAnswer {
                            request_id,
                            answer: Box::new(answer),
                        });
                    });
                }
                Message::ReviewAnswer { request_id, answer } => {
                    let mut waits = inner.review_waits.lock().unwrap();
                    // Only the peer it was asked of answers it.
                    if waits.get(&request_id).is_some_and(|w| w.peer == peer_id)
                        && let Some(wait) = waits.remove(&request_id)
                    {
                        let _ = wait.reply.send(*answer);
                    }
                }
                Message::ApproveRequest { request_id, ask } => {
                    let (inner, tx) = (inner.clone(), tx.clone());
                    tokio::spawn(async move {
                        let answer = inner.approve_for(peer_id, *ask).await;
                        let _ = tx.send(Message::ApproveAnswer {
                            request_id,
                            answer: Box::new(answer),
                        });
                    });
                }
                Message::ApproveAnswer { request_id, answer } => {
                    let mut waits = inner.approve_waits.lock().unwrap();
                    // Only the peer it was asked of answers it.
                    if waits.get(&request_id).is_some_and(|w| w.peer == peer_id)
                        && let Some(wait) = waits.remove(&request_id)
                    {
                        let _ = wait.reply.send(*answer);
                    }
                }
                Message::RepoLinkRequest { request_id, ask } => {
                    let (inner, tx) = (inner.clone(), tx.clone());
                    tokio::spawn(async move {
                        let answer = inner.link_for(peer_id, *ask).await;
                        let _ = tx.send(Message::RepoLinkAnswer {
                            request_id,
                            answer: Box::new(answer),
                        });
                    });
                }
                Message::RepoLinkAnswer { request_id, answer } => {
                    let mut waits = inner.repo_link_waits.lock().unwrap();
                    // Only the peer it was asked of answers it.
                    if waits.get(&request_id).is_some_and(|w| w.peer == peer_id)
                        && let Some(wait) = waits.remove(&request_id)
                    {
                        let _ = wait.reply.send(*answer);
                    }
                }
                Message::RepoConnectRequest { request_id, ask } => {
                    let (inner, tx) = (inner.clone(), tx.clone());
                    tokio::spawn(async move {
                        let answer = inner.connect_for(peer_id, *ask).await;
                        let _ = tx.send(Message::RepoConnectAnswer {
                            request_id,
                            answer: Box::new(answer),
                        });
                    });
                }
                Message::RepoConnectAnswer { request_id, answer } => {
                    let mut waits = inner.repo_connect_waits.lock().unwrap();
                    // Only the peer it was asked of answers it.
                    if waits.get(&request_id).is_some_and(|w| w.peer == peer_id)
                        && let Some(wait) = waits.remove(&request_id)
                    {
                        let _ = wait.reply.send(*answer);
                    }
                }
                Message::AccountChallenge { nonce } => {
                    let (inner, tx) = (inner.clone(), tx.clone());
                    tokio::spawn(async move {
                        let _ = tx.send(inner.prove_account(peer_id, nonce).await);
                    });
                }
                Message::AccountProof {
                    nonce,
                    proof,
                    error,
                } => {
                    let proved = inner
                        .clone()
                        .account_proved(peer_id, conn_id, nonce, proof, error);
                    tokio::spawn(proved);
                }
                Message::Hello { .. } => bail!("unexpected second hello"),
                Message::Unknown => {}
            }
        }
        Ok(())
    }
    .await;

    writer_task.abort();
    conn.close(0u32.into(), b"bye");
    if let Some(reconnected) = inner.unregister(peer_id, conn_id) {
        inner.lead.requester_gone(peer_id);
        tokio::spawn(inner.watch_disconnect(peer_id, conn_id, name, reconnected));
    }
    result
}

pub(super) fn refused_task(task_id: u64, output: String) -> Message {
    Message::TaskResult {
        task_id,
        ok: false,
        output,
        evidence: None,
        patch: None,
        refused: true,
        stopped: None,
        model: None,
        usage: None,
        round: None,
        model_refused: None,
        quota: None,
    }
}

impl Inner {
    /// What this agent answers `peer`'s task `task_id` with once it served it, from what
    /// [`Inner::serve_task`] gave: its result, and where `peer`'s hourly quota here stands,
    /// marked as what refused it when it did (#2205).
    pub(super) fn task_answer(
        &self,
        peer: &EndpointId,
        task_id: u64,
        result: Result<Served>,
        refused: bool,
        machine_stop: Option<String>,
        moved: Option<crate::pulls::MovedRound>,
    ) -> Message {
        let quota = self.answer_quota(peer, result.as_ref().err());
        match result {
            Ok(served) => Message::TaskResult {
                task_id,
                ok: served.ok,
                output: served.output,
                evidence: Some(Box::new(served.evidence)),
                patch: served.patch,
                refused: false,
                stopped: served.stopped,
                model: served.model,
                usage: served.usage,
                round: None,
                model_refused: None,
                quota,
            },
            Err(e) => {
                // Its provider refused the model at session start (#1963): the task never ran,
                // and its requester learns which model.
                let model_refused = e
                    .downcast_ref::<crate::model_refusals::ModelRefused>()
                    .cloned()
                    .map(crate::model_refusals::ModelRefused::cleaned);
                Message::TaskResult {
                    task_id,
                    ok: false,
                    output: crate::redact::redact(&format!("{e:#}")).0,
                    evidence: None,
                    patch: None,
                    refused: refused || model_refused.is_some(),
                    stopped: machine_stop.or_else(|| {
                        e.downcast_ref::<crate::github::PushRefused>().map(|e| {
                            format!("GitHub refused the push ({}) after retries", e.reason)
                        })
                    }),
                    model: None,
                    usage: None,
                    // A round in progress its requester stopped to move the step goes with it
                    // (#1600).
                    round: moved.map(Box::new),
                    model_refused,
                    quota,
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use iroh::SecretKey;

    use crate::agent::tests::local_peer;
    use crate::agent::{Agent, HOUR, RECENT_RESULTS, STEP_RETENTION};
    use crate::llm::Provider;

    /// Peer `peer` connected to `agent` as `conn_id`, a peer from before ranks (#1839) that
    /// serves Copilot tasks: what `agent` sends it.
    pub(in crate::agent) fn connected_peer(
        agent: &Agent,
        peer: EndpointId,
        conn_id: u64,
    ) -> mpsc::UnboundedReceiver<Message> {
        let (registered, sent) = register_task_peer(agent, peer, conn_id);
        assert!(matches!(registered, Registration::New));
        sent
    }

    fn register_task_peer(
        agent: &Agent,
        peer: EndpointId,
        conn_id: u64,
    ) -> (Registration, mpsc::UnboundedReceiver<Message>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let outcome = agent.inner.register(
            peer,
            PeerHandle {
                conn_id,
                name: "peer".into(),
                version: None,
                can_upgrade: false,
                advertised_upgrade: false,
                can_control: false,
                advertised_control: false,
                control_scope: Default::default(),
                advertised_scope: Default::default(),
                availability: None,
                legacy_control: None,
                sent_availability: None,
                sent_withheld_load: None,
                folders: None,
                standby_goodbye: false,
                addr: EndpointAddr::new(peer),
                capabilities: vec![Provider::Copilot],
                shares: Vec::new(),
                owner: None,
                role: None,
                display_name: None,
                agent: None,
                load: None,
                machine: None,
                housekeeping: None,
                models: Default::default(),
                offers: Default::default(),
                private_chat: false,
                exact_effort: false,
                chat_workiq: false,
                lead_turns: false,
                check_runs: false,
                repo_links: false,
                repo_connects: false,
                images: false,
                ranks: false,
                queue: Vec::new(),
                reviews: Vec::new(),
                context_conn: None,
                tx,
                close: Arc::new(Notify::new()),
            },
            agent.id() < peer,
        );
        (outcome, rx)
    }

    #[tokio::test]
    async fn an_old_disconnect_cannot_report_or_expire_a_newer_disconnect() {
        let (worker, _events) = Agent::bind(local_peer("worker")).await.unwrap();
        let inner = &worker.inner;
        let boss = SecretKey::generate().public();
        let register = |conn_id| register_task_peer(&worker, boss, conn_id).0;

        assert!(matches!(register(1), Registration::New));
        let key = (boss, 147);
        let task = LlmTask::new(Provider::Copilot, "still working");
        let mut stop = inner.begin_serving(1, key, &task, None).unwrap();

        assert!(inner.unregister(boss, 1).is_some());
        assert!(inner.report_disconnected(boss, 1, "boss"));
        assert!(matches!(register(2), Registration::New));
        assert!(matches!(register(3), Registration::Replaced));
        assert!(inner.begin_serving(3, key, &task, None).is_none());
        assert!(
            inner.unregister(boss, 2).is_none(),
            "late exit of the replaced reader"
        );
        assert!(inner.unregister(boss, 3).is_some());
        assert!(matches!(register(4), Registration::New));
        assert!(inner.unregister(boss, 4).is_some());

        // Two earlier timers resume while the latest outage is still in its grace.
        assert!(!inner.report_disconnected(boss, 3, "boss"));
        inner.expire_disconnect(boss, 1, false);
        assert!(matches!(
            stop.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(inner.report_disconnected(boss, 4, "boss"));
        inner.expire_disconnect(boss, 4, false);
        assert!(matches!(stop.try_recv(), Ok(TaskStop::RequesterGone)));
        assert!(matches!(register(5), Registration::New));
        assert!(
            inner.begin_serving(5, key, &task, None).is_none(),
            "still stopping"
        );
    }

    #[tokio::test]
    async fn a_replaced_connection_cannot_renew_a_plan_step() {
        let replay_grace = Duration::from_secs(2);
        let mut config = local_peer("worker");
        config.step_replay_grace = replay_grace;
        let (worker, _events) = Agent::bind(config).await.unwrap();
        let boss = SecretKey::generate().public();
        let (_, _messages) = register_task_peer(&worker, boss, 1);
        let key = (boss, 147);
        let task = LlmTask::new(Provider::Copilot, "still working");
        let origin = Origin {
            run: None,
            plan: None,
            step: Some("work".into()),
            task: None,
        };
        let inner = &worker.inner;
        let stop = inner.begin_serving(1, key, &task, Some(&origin)).unwrap();

        tokio::time::pause();
        let reconnected = tokio::time::Instant::now();
        let (registration, _messages) = register_task_peer(&worker, boss, 2);
        assert!(matches!(registration, Registration::Replaced));
        assert!(inner.begin_serving(1, key, &task, Some(&origin)).is_none());
        let reason = tokio::time::timeout(replay_grace + Duration::from_secs(1), stop)
            .await
            .expect("a step the current requester did not replay stops");
        assert!(matches!(reason, Ok(TaskStop::NotReplayed)));
        assert!(reconnected.elapsed() >= replay_grace);
    }

    /// A worker whose requester `boss` reconnected as connection 2, with two plan steps it
    /// served on connection 1: 147 (`named`) and 148 (`unnamed`).
    struct Reconnected {
        worker: Agent,
        boss: EndpointId,
        named: oneshot::Receiver<TaskStop>,
        unnamed: oneshot::Receiver<TaskStop>,
        task: LlmTask,
        origin: Origin,
        _sent: Vec<mpsc::UnboundedReceiver<Message>>,
    }

    async fn reconnected_worker(replay_grace: Duration, named_wait: Duration) -> Reconnected {
        let mut config = local_peer("worker");
        config.step_replay_grace = replay_grace;
        config.step_named_wait = named_wait;
        let (worker, _events) = Agent::bind(config).await.unwrap();
        let boss = SecretKey::generate().public();
        let (_, first) = register_task_peer(&worker, boss, 1);
        let task = LlmTask::new(Provider::Copilot, "still working");
        let origin = Origin {
            step: Some("ui".into()),
            ..Origin::default()
        };
        let inner = &worker.inner;
        let named = inner
            .begin_serving(1, (boss, 147), &task, Some(&origin))
            .unwrap();
        let unnamed = inner
            .begin_serving(1, (boss, 148), &task, Some(&origin))
            .unwrap();

        tokio::time::pause();
        let (registration, second) = register_task_peer(&worker, boss, 2);
        assert!(matches!(registration, Registration::Replaced));
        Reconnected {
            worker,
            boss,
            named,
            unnamed,
            task,
            origin,
            _sent: vec![first, second],
        }
    }

    #[tokio::test]
    async fn a_named_step_sent_again_after_the_replay_grace_keeps_running() {
        let (replay_grace, named_wait) = (Duration::from_secs(2), Duration::from_secs(60));
        let Reconnected {
            worker,
            boss,
            mut named,
            unnamed,
            task,
            origin,
            _sent,
        } = reconnected_worker(replay_grace, named_wait).await;
        let inner = &worker.inner;
        let connected = tokio::time::Instant::now();
        // The boss's kept runs wait for 147 there; 99 isn't running, and an old reader's names
        // count for nothing.
        inner.keep_named_steps(boss, 1, &[148]);
        inner.keep_named_steps(boss, 2, &[147, 99]);

        let reason = tokio::time::timeout(replay_grace + Duration::from_secs(1), unnamed)
            .await
            .expect("a step no kept run names stops after the grace");
        assert!(matches!(reason, Ok(TaskStop::NotReplayed)));
        assert!(connected.elapsed() >= replay_grace);

        // The boss's run sends it again well after the grace: it is the same task, still running.
        tokio::time::sleep(replay_grace * 5).await;
        assert!(matches!(
            named.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(connected.elapsed() > replay_grace * 5);
        assert!(
            inner
                .begin_serving(2, (boss, 147), &task, Some(&origin))
                .is_none()
        );
        assert!(
            inner
                .served
                .lock()
                .unwrap()
                .running
                .contains_key(&(boss, 147))
        );

        // And it isn't stopped once the named wait runs out either.
        tokio::time::sleep(named_wait).await;
        assert!(matches!(
            named.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
    }

    #[tokio::test]
    async fn a_named_step_never_sent_again_stops_once_its_wait_runs_out() {
        let (replay_grace, named_wait) = (Duration::from_secs(2), Duration::from_secs(60));
        let Reconnected {
            worker,
            boss,
            named,
            _sent,
            ..
        } = reconnected_worker(replay_grace, named_wait).await;
        let connected = tokio::time::Instant::now();
        worker.inner.keep_named_steps(boss, 2, &[147]);

        let reason = tokio::time::timeout(named_wait + Duration::from_secs(1), named)
            .await
            .expect("a named step its boss never sends again doesn't run forever");
        assert!(matches!(reason, Ok(TaskStop::NotReplayed)));
        assert!(connected.elapsed() >= named_wait);
    }

    #[tokio::test]
    async fn the_boss_names_its_kept_steps_to_each_peer_until_it_lets_go_of_them() {
        let worker = SecretKey::generate().public();
        let other = SecretKey::generate().public();
        let mut config = local_peer("boss");
        config.kept_steps = vec![(worker, 9), (other, 4), (worker, 3)];
        let (boss, _events) = Agent::bind(config).await.unwrap();
        let named = |peer| {
            let (tx, mut rx) = mpsc::unbounded_channel();
            boss.inner.name_kept_steps(peer, &tx);
            rx.try_recv().ok()
        };
        assert!(matches!(
            named(worker),
            Some(Message::KeptSteps { task_ids }) if task_ids == vec![3, 9]
        ));
        assert!(named(SecretKey::generate().public()).is_none());

        // A run that doesn't go on lets go of its steps: the connected peer is told to stop it.
        let mut sent = connected_peer(&boss, other, 1);
        assert_eq!(boss.release_kept_steps(&[4, 5]), vec![4]);
        assert!(
            std::iter::from_fn(|| sent.try_recv().ok())
                .any(|message| matches!(message, Message::TaskCancel { task_id: 4 }))
        );
        assert!(named(other).is_none());
        // One its run sends again isn't named on the next connection.
        let _ = boss.rejoin_task(worker, 9, LlmTask::new(Provider::Copilot, "ui"), None);
        assert!(matches!(
            named(worker),
            Some(Message::KeptSteps { task_ids }) if task_ids == vec![3]
        ));
    }

    #[tokio::test]
    async fn only_plan_steps_get_the_longer_awake_reconnect_grace() {
        let task_grace = Duration::from_secs(3);
        let step_task_grace = Duration::from_secs(8);
        let mut config = local_peer("boss");
        config.task_grace = task_grace;
        config.step_task_grace = step_task_grace;
        let (boss, _events) = Agent::bind(config).await.unwrap();
        let peer = SecretKey::generate().public();
        let (_, _requests) = register_task_peer(&boss, peer, 1);
        let task = LlmTask::new(Provider::Copilot, "pending");
        let mut ordinary = boss
            .send_task(
                peer,
                task.clone(),
                Some(Origin {
                    task: Some(1),
                    ..Origin::default()
                }),
            )
            .unwrap();
        let mut step = boss
            .send_task(
                peer,
                task.clone(),
                Some(Origin {
                    step: Some("work".into()),
                    ..Origin::default()
                }),
            )
            .unwrap();

        tokio::time::pause();
        let mut rejoined = boss.rejoin_task(
            SecretKey::generate().public(),
            147,
            task,
            Some(Origin {
                run: None,
                plan: None,
                step: Some("resumed".into()),
                task: None,
            }),
        );
        let disconnected = tokio::time::Instant::now();
        let reconnected = boss.inner.unregister(peer, 1).unwrap();
        tokio::spawn(
            boss.inner
                .clone()
                .watch_disconnect(peer, 1, "worker".into(), reconnected),
        );

        let error = tokio::time::timeout(task_grace + Duration::from_secs(1), &mut ordinary.reply)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error, "peer disconnected before returning a result");
        assert!(disconnected.elapsed() >= task_grace);
        let reconnecting = step.progress.try_recv().unwrap();
        assert_eq!(reconnecting.phase, Phase::Reconnecting);
        assert_eq!(
            reconnecting.text,
            "lost the connection to worker; waiting up to 8 s for it to come back"
        );
        for reply in [&mut step.reply, &mut rejoined.reply] {
            assert!(matches!(
                reply.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
        }

        // A suspension longer than either grace must not expire either plan step.
        tokio::time::advance(HOUR).await;
        tokio::task::yield_now().await;
        for reply in [&mut step.reply, &mut rejoined.reply] {
            assert!(matches!(
                reply.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
        }
        let awake = tokio::time::Instant::now();
        for (reply, reason) in [
            (
                &mut step.reply,
                "peer disconnected before returning a result",
            ),
            (
                &mut rejoined.reply,
                "it didn't come back after this agent restarted",
            ),
        ] {
            let error = tokio::time::timeout(step_task_grace + Duration::from_secs(1), reply)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert!(awake.elapsed() >= step_task_grace - task_grace);
            assert_eq!(error, reason);
        }
    }

    #[tokio::test]
    async fn plan_step_results_outlast_the_ordinary_cache_and_expire_after_a_day() {
        let (worker, _events) = Agent::bind(local_peer("worker")).await.unwrap();
        let inner = &worker.inner;
        let peer = SecretKey::generate().public();
        let (_, mut answers) = register_task_peer(&worker, peer, 1);
        let task = LlmTask::new(Provider::Copilot, "completed work");
        let origin = Origin {
            step: Some("answer".into()),
            ..Origin::default()
        };
        tokio::time::pause();
        for (task_id, origin) in [(1, None), (2, Some(&origin))] {
            let key = (peer, task_id);
            let _stop = inner.begin_serving(1, key, &task, origin).unwrap();
            inner.finish_serving(
                key,
                task.clone(),
                Message::TaskResult {
                    task_id,
                    ok: true,
                    output: "cached answer".into(),
                    evidence: None,
                    patch: None,
                    refused: false,
                    stopped: None,
                    model: None,
                    usage: None,
                    round: None,
                    model_refused: None,
                    quota: None,
                },
            );
        }

        tokio::time::advance(RECENT_RESULTS).await;
        assert!(inner.begin_serving(1, (peer, 1), &task, None).is_some());
        inner.unregister(peer, 1).unwrap();
        inner.expire_disconnect(peer, 1, false);
        assert!(answers.try_recv().is_err());
        let (_, mut answers) = register_task_peer(&worker, peer, 2);
        assert!(
            inner
                .begin_serving(2, (peer, 2), &task, Some(&origin))
                .is_none()
        );
        assert!(matches!(
            answers.try_recv().unwrap(),
            Message::TaskResult { task_id: 2, output, .. } if output == "cached answer"
        ));

        tokio::time::advance(STEP_RETENTION - RECENT_RESULTS).await;
        assert!(
            inner
                .begin_serving(2, (peer, 2), &task, Some(&origin))
                .is_some()
        );
    }

    /// #1614: housekeeping keeps what this agent's running and resumable work uses: the model
    /// sessions of its running tasks and the branch a running pull request step follows; once
    /// they end, the sessions of a plan step's result waiting for its requester and the
    /// branches it names, until the step's retention ends. An ordinary task's result keeps
    /// nothing.
    #[tokio::test]
    async fn housekeeping_keeps_what_running_tasks_and_waiting_plan_step_results_use() {
        use crate::evidence::{Evidence, EvidenceKind, GitCommit};
        use crate::housekeeping::InUse;
        use std::collections::{BTreeMap, BTreeSet};

        let (worker, _events) = Agent::bind(local_peer("worker")).await.unwrap();
        let inner = &worker.inner;
        let peer = SecretKey::generate().public();
        let (_, _answers) = register_task_peer(&worker, peer, 1);
        let step = Origin {
            step: Some("docs".into()),
            ..Origin::default()
        };
        let (followed, made) = ("p2p/boss/1-1796000000", "p2p/boss/2-1796000100");
        let mut pull = LlmTask::new(Provider::Copilot, "follow the pull request");
        pull.pull_request = Some(Box::new(
            serde_json::from_value(serde_json::json!({
                "branch": followed, "commit": "c0ffee", "title": "Add the page",
            }))
            .unwrap(),
        ));
        let edit = LlmTask::new(Provider::Copilot, "write the docs");
        let ask = LlmTask::new(Provider::Copilot, "what changed?");
        tokio::time::pause();
        for (task_id, task, origin) in [
            (1, &pull, Some(&step)),
            (2, &edit, Some(&step)),
            (3, &ask, None),
        ] {
            let _stop = inner
                .begin_serving(1, (peer, task_id), task, origin)
                .unwrap();
            let session = format!("session-{task_id}");
            inner.task_sessions(&peer, task_id).unwrap().add(&session);
        }
        let sessions = |ids: &[u64]| -> BTreeSet<String> {
            ids.iter().map(|id| format!("session-{id}")).collect()
        };
        assert_eq!(
            inner.in_use(),
            InUse {
                sessions: sessions(&[1, 2, 3]),
                branches: BTreeMap::from([(
                    followed.to_owned(),
                    "a running pull request step follows it".to_owned(),
                )]),
            }
        );

        let key = SecretKey::generate();
        let result = |task_id: u64, branch: &str| {
            let mut evidence =
                Evidence::new(EvidenceKind::Task, "worker", key.public(), peer, task_id);
            evidence.git = Some(GitCommit {
                branch: branch.to_owned(),
                base: "main".into(),
                commit: Some("c0ffee".into()),
                files: vec!["docs/page.md".into()],
                patch_sha256: None,
                merged: None,
                left_out: Vec::new(),
            });
            Message::TaskResult {
                task_id,
                ok: true,
                output: "done".into(),
                evidence: Some(Box::new(evidence)),
                patch: None,
                refused: false,
                stopped: None,
                model: None,
                usage: None,
                round: None,
                model_refused: None,
                quota: None,
            }
        };
        inner.finish_serving((peer, 1), pull.clone(), result(1, followed));
        inner.finish_serving((peer, 2), edit.clone(), result(2, made));
        inner.finish_serving((peer, 3), ask.clone(), result(3, "p2p/boss/3-1796000200"));
        let waits = "a plan step's result names it, waiting for its requester to resume";
        assert_eq!(
            inner.in_use(),
            InUse {
                sessions: sessions(&[1, 2]),
                branches: BTreeMap::from([
                    (followed.to_owned(), waits.to_owned()),
                    (made.to_owned(), waits.to_owned()),
                ]),
            }
        );

        tokio::time::advance(STEP_RETENTION).await;
        assert_eq!(
            inner.in_use(),
            InUse::default(),
            "not once the step's retention ends"
        );
    }
}
