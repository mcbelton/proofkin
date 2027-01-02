use std::collections::HashMap;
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
use super::delegation::LeftWork;
use super::devbox_wakes::Hold;
use super::tasks::clean_stop_reason;
use super::{
    DISCONNECT_GRACE, Delivered, Departure, Event, HELLO_WAIT, HOLD_ALERTS_FOR, HandedOn, Inner,
    Outage, PauseSource, PeerHandle, PeerLoad, PullAsks, REPAIR_WAIT, RecentResult, SETTLE_WAIT,
    Served, ServedTask, TaskKey, TaskStop, is_plan_step, is_repair, lead, peer_control,
    peer_reviews, peer_upgrade, refusals, stopped_on_purpose,
};
use crate::check_slots::machine_id;
use crate::evidence::sha256_hex;
use crate::llm::policy::tools::no_powershell;
use crate::llm::{LlmTask, Usage};
use crate::machine_link::link;
use crate::protocol::{ALPN, Message, Origin, Phase, Progress, write_message};
use crate::pulls::reviews::Ask;

#[cfg(doc)]
use super::{Agent, AgentConfig};

/// How often a peer's outage counts its awake time toward the grace of the plan steps that
/// wait for it (#2260).
const AWAY_TICK: Duration = Duration::from_secs(1);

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
        // Removed from the allowlist while this connection was in its handshake, it isn't back
        // until it is allowed again (#2260).
        let removed = self
            .departed
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|(_, departure)| departure.removed);
        if removed && trust.get(&id).is_none() {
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
                // Back on a newer release before its old connection was seen to drop, it
                // restarted onto an upgrade: its plan steps waited through a lost connection,
                // which its old connection, replaced, no longer says (#3219).
                if upgraded_from(old.version.as_deref(), &handle).is_some() {
                    self.steps_lost(id, old);
                }
                old.close.notify_one();
                Registration::Replaced
            }
        };
        self.left.lock().unwrap().remove(&id);
        // A peer gone on purpose that connects again is back (#1309).
        self.departed.lock().unwrap().remove(&id);
        // So is one that restarted onto an upgrade (#2111).
        self.upgrades.holds.connected(id);
        // Its Dev Box runs (#886).
        self.wakes.connected(&id);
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

    pub(super) fn unregister(
        self: &Arc<Self>,
        id: EndpointId,
        conn_id: u64,
    ) -> Option<oneshot::Receiver<()>> {
        let mut peers = self.peers.lock().unwrap();
        peers.get(&id).filter(|p| p.conn_id == conn_id)?;
        let handle = peers.remove(&id).expect("connection is still registered");
        let (end, ended) = oneshot::channel();
        self.left
            .lock()
            .unwrap()
            .insert(id, Outage { conn_id, _end: end });
        // Its plan steps wait for it to come back, and are looked at again when it does
        // (#2260).
        self.steps_lost(id, &handle);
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

    /// Peer `id`'s plan steps lost its connection `handle`, on the release it ran then.
    fn steps_lost(&self, id: EndpointId, handle: &PeerHandle) {
        for task in self.pending.lock().unwrap().values_mut() {
            if task.peer == id && task.is_plan_step() {
                task.outages.lost = true;
                task.outages.count += 1;
                task.outages.release = handle.version.clone();
                // It didn't stay back the whole grace (see `Self::renew_grace`).
                task.outages.back_on = None;
            }
        }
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

    pub(super) async fn watch_disconnect(
        self: Arc<Self>,
        id: EndpointId,
        conn_id: u64,
        name: String,
        reconnected: oneshot::Receiver<()>,
    ) {
        let mut shutdown = self.shutdown.subscribe();
        // A plan step it ran waits for it: its Dev Box is woken, if it is one to wake (#886).
        self.wake_for_steps(id);
        tokio::select! {
            _ = shutdown.wait_for(|stopping| *stopping) => {},
            _ = reconnected => {},
            () = async {
                tokio::join!(
                    self.wait_task_grace(id, conn_id, &name),
                    // The plan step's grace starts at the loss, not at the
                    // announcement that waits out a reconnecting handshake.
                    self.wait_out_steps(id, conn_id),
                    async {
                        tokio::time::sleep(self.step_retention).await;
                        self.expire_requester_absence(id, conn_id, false);
                    },
                    // Its lessons repairs wait for it as long as it waits for their worker.
                    async {
                        tokio::time::sleep(REPAIR_WAIT).await;
                        self.expire_requester_absence(id, conn_id, true);
                    },
                    // And the repairs this agent gave it wait as long as it keeps them.
                    async {
                        tokio::time::sleep(self.repair_grace()).await;
                        self.fail_absent_repairs(id, conn_id);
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
        self.expire_disconnect(id, conn_id);
    }

    /// While `peer`'s outage since it was on connection `conn_id` lasts, its awake time counts
    /// toward the grace of each plan step this agent gave `peer` (#2260): a step whose peer was
    /// away [`AgentConfig::step_task_grace`] in all, over the outages of its peer that came
    /// close together while it waited, fails, so its plan moves it. Its peer coming back ends
    /// the outage, not what it used of the grace, until its peer stays back the whole grace
    /// (see [`Self::renew_grace`]): a peer that drops and comes back over and over doesn't hold
    /// a step forever, but one back that long that drops again gets the whole grace again.
    /// While its Dev Box is being woken (#886), its time away doesn't count until it runs, and
    /// counts after all if its start fails (see [`super::devbox_wakes`]).
    /// Ends once no step waits for `peer`, or with the outage.
    async fn wait_out_steps(&self, peer: EndpointId, conn_id: u64) {
        loop {
            let start = tokio::time::Instant::now();
            tokio::time::sleep(AWAY_TICK).await;
            // Time the machine slept doesn't count (see [`crate::awake`]).
            let awake = crate::awake::counted(AWAY_TICK, start.elapsed());
            if !self.count_away(peer, conn_id, awake) {
                return;
            }
        }
    }

    /// Counts `awake` time of `peer`'s outage since connection `conn_id` toward the grace of
    /// its plan steps, failing those whose peer was away as long as the grace in all (see
    /// [`Self::wait_out_steps`]). Whether any still waits.
    fn count_away(&self, peer: EndpointId, conn_id: u64, awake: Duration) -> bool {
        // Held through its effects, so a reconnect can't slip in between.
        let left = self.left.lock().unwrap();
        if left.get(&peer).map(|outage| outage.conn_id) != Some(conn_id) {
            return false;
        }
        let grace = self.step_task_grace;
        // While its Dev Box is woken, its away time waits to count until the start ends (#886).
        let hold = self.wakes.hold(&peer);
        let mut waiting = false;
        let over: Vec<(u64, super::PendingTask)> = self
            .pending
            .lock()
            .unwrap()
            .extract_if(|_, task| {
                if task.peer != peer || !task.is_plan_step() {
                    return false;
                }
                match hold {
                    Hold::Waking => {
                        task.outages.held += awake;
                        waiting = true;
                        return false;
                    }
                    Hold::Failed => task.outages.away += std::mem::take(&mut task.outages.held),
                    Hold::None => task.outages.held = Duration::ZERO,
                }
                task.outages.away += awake;
                let over = task.outages.away >= grace;
                waiting |= !over;
                over
            })
            .collect();
        for (task_id, task) in over {
            self.kept.lock().unwrap().remove(&task_id);
            let _ = task.reply.send(Err(task.outages.gave_up(grace)));
        }
        waiting
    }

    /// Makes the grace of the plan steps `peer` came back on connection `conn_id` with whole
    /// again once it has stayed back [`AgentConfig::step_task_grace`] of awake time without
    /// dropping (#2260): its next drop is then waited for as its first was. A drop before
    /// that adds up with the earlier ones (see [`Self::wait_out_steps`]).
    fn renew_grace(self: &Arc<Self>, peer: EndpointId, conn_id: u64) {
        let inner = Arc::downgrade(self);
        let grace = self.step_task_grace;
        tokio::spawn(async move {
            // Time the machine slept doesn't count (see [`crate::awake`]).
            crate::awake::sleep(grace).await;
            let Some(inner) = inner.upgrade() else {
                return;
            };
            for task in inner.pending.lock().unwrap().values_mut() {
                // A drop since it came back cleared it (see `Self::unregister`).
                if task.peer == peer && task.outages.back_on == Some(conn_id) {
                    task.outages.back_on = None;
                    task.outages.count = 0;
                    task.outages.away = Duration::ZERO;
                    task.outages.held = Duration::ZERO;
                }
            }
        });
    }

    /// Gives up on this outage only, not a peer that came back (even if it left again): its
    /// ordinary tasks fail, and the tasks and approval requests it asked of this agent stop.
    /// Its plan steps have a grace of their own (see [`Self::wait_out_steps`]).
    fn expire_disconnect(&self, id: EndpointId, conn_id: u64) {
        let left = self.left.lock().unwrap();
        if left.get(&id).map(|outage| outage.conn_id) != Some(conn_id) {
            return;
        }
        self.fail_pending(&id);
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

    /// Fails the ordinary tasks whose grace for `peer` has elapsed. Its lessons repairs (#2848)
    /// wait longer (see [`Self::fail_absent_repairs`]).
    fn fail_pending(&self, peer: &EndpointId) {
        let mut pending = self.pending.lock().unwrap();
        for (id, task) in pending
            .extract_if(|_, task| &task.peer == peer && !task.is_plan_step() && !task.is_repair())
        {
            self.kept.lock().unwrap().remove(&id);
            let _ = task
                .reply
                .send(Err("peer disconnected before returning a result".into()));
        }
    }

    /// How long a lessons repair (#2848) waits for its worker to come back: as long as its
    /// worker keeps it for this agent ([`REPAIR_WAIT`]), and the task grace more, so its worker
    /// has stopped it before this agent gives up on it.
    fn repair_grace(&self) -> Duration {
        REPAIR_WAIT + self.task_grace
    }

    /// Fails the lessons repairs (#2848) this agent gave `peer` once it has been away since
    /// connection `conn_id` as long as they wait for it (see [`Self::repair_grace`]).
    fn fail_absent_repairs(&self, peer: EndpointId, conn_id: u64) {
        let left = self.left.lock().unwrap();
        if left.get(&peer).map(|outage| outage.conn_id) != Some(conn_id) {
            return;
        }
        let mut pending = self.pending.lock().unwrap();
        for (id, task) in pending.extract_if(|_, task| task.peer == peer && task.is_repair()) {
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
        let left = |patch| LeftWork::answered(patch, false);
        self.complete_or_take_left(peer, task_id, result, left);
    }

    /// [`Inner::complete_pending`], from a peer whose answer to a stop hands on the work `left`
    /// makes of its patch (#4837).
    fn complete_or_take_left(
        &self,
        peer: &EndpointId,
        task_id: u64,
        result: Result<Delivered, String>,
        left: impl FnOnce(Option<String>) -> LeftWork,
    ) {
        let mut pending = self.pending.lock().unwrap();
        // Only the peer the task was sent to may answer it.
        if pending.get(&task_id).is_some_and(|p| &p.peer == peer)
            && let Some(task) = pending.remove(&task_id)
        {
            self.kept.lock().unwrap().remove(&task_id);
            let _ = task.reply.send(result);
            return;
        }
        drop(pending);
        // The answer to a task this agent told to stop says that it has (#2620), and hands on the
        // work it kept (#4837).
        let patch = result.ok().and_then(|delivered| delivered.patch);
        self.stop_answered(peer, task_id, left(patch));
    }

    /// What `peer` says of task `task_id`, which this agent gave it: for the task's
    /// [`super::Delegation`], and whether it waits in `peer`'s queue (#1839).
    pub(super) fn progress_from(&self, peer: EndpointId, task_id: u64, mut progress: Progress) {
        let mut holds_changed = false;
        let mut runs_changed = false;
        // A pull request step's round's sign-in is taken in before its run hears of the wait,
        // so what the run then does leaves its peer out (#4476).
        if let Some((sign_in, first)) = self.new_round_sign_in(peer, task_id, &progress) {
            self.round_sign_in(peer, &sign_in, first);
        }
        if let Some(task) = self.pending.lock().unwrap().get_mut(&task_id)
            && task.peer == peer
            && let Some(tx) = &task.progress
        {
            // A step sent to it again reached it (#3219).
            task.outages.reached = true;
            let queued = std::mem::replace(&mut task.queued, progress.phase == Phase::Queued);
            // What holds its peer's upgrade off: its pull request's round in progress (#2898).
            holds_changed = task.pull.saw(&progress);
            runs_changed = holds_changed || queued != task.queued;
            // Only a question's answer reports its tool calls (#2757), and only as counts.
            let question = matches!(
                &task.request,
                Some(Message::TaskRequest { task, .. }) if task.question_only
            );
            progress.tools = progress
                .tools
                .filter(|_| question)
                .map(crate::tool_progress::ToolSummary::checked);
            let _ = tx.send(progress);
        }
        if runs_changed {
            self.upgrade_steps_changed(peer);
        }
        // Its peer's card and Settings show what holds its upgrade off now, without waiting
        // for an unrelated change to the peer (#2898).
        if holds_changed {
            let _ = self.events.send(Event::PeerBusy { id: peer });
        }
    }

    /// The tasks of `peer`'s this agent holds, as its hello tells `peer` (#2260): it runs them
    /// or has them queued, or keeps their results for `peer` to ask again.
    fn held_tasks(&self, peer: &EndpointId) -> Vec<u64> {
        let served = self.served.lock().unwrap();
        let kept = served
            .recent
            .iter()
            .filter(|(_, result)| result.is_recent(self.step_retention))
            .map(|(key, _)| key);
        let mut ids: Vec<u64> = served
            .running
            .keys()
            .chain(kept)
            .filter(|(requester, _)| requester == peer)
            .map(|(_, task_id)| *task_id)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Sends `peer`, connected again as `conn_id`, the requests still waiting for it: one
    /// queued on a connection that was then replaced would otherwise be lost, and the peer
    /// ignores those it already has. One it no longer takes as it was sent (`as_sent`: it came
    /// back on an older release) fails rather than run with other settings.
    ///
    /// A plan step that waited while `peer`'s connection was lost goes by `held`, the tasks of
    /// this agent's `peer` says it holds (none from an older peer, which is sent them all
    /// again, as before), and its card says what became of it (#2260): one `peer` still has
    /// goes on. One it came back without, its agent restarted, is sent to it again, once, if
    /// it can still take it; else the step fails, so its plan moves it. The feed says which,
    /// and why when `peer` came back on a newer release: it restarted onto an upgrade (#3219).
    /// A sending lost with its connection before `peer` said anything of the step doesn't
    /// count as that once (see `Outages::reached`). One taken up again after this agent
    /// restarted that `peer` came back without too starts anew there, and so does its timeout
    /// (#4360).
    /// The grace of one that goes on is whole again once `peer` stays back that long (see
    /// [`Self::renew_grace`]).
    ///
    /// One that may no longer go to `peer` (see `PendingTask::resend`) fails, saying why, and
    /// `peer` is told to stop it.
    fn send_pending_again(
        self: &Arc<Self>,
        peer: EndpointId,
        conn_id: u64,
        held: Option<&[u64]>,
        as_sent: impl Fn(&LlmTask) -> bool,
    ) {
        let trust = self.trust.lock().unwrap();
        let peers = self.peers.lock().unwrap();
        // A newer connection sends them.
        let Some(handle) = peers.get(&peer).filter(|handle| handle.conn_id == conn_id) else {
            return;
        };
        let mut failing = HashMap::new();
        let mut back = false;
        // Queued before a concurrent CancelOnDrop can remove and cancel one.
        let gone: Vec<(u64, super::PendingTask)> = self
            .pending
            .lock()
            .unwrap()
            .extract_if(|task_id, pending| {
                if pending.peer != peer {
                    return false;
                }
                // A handover is waiting for the old worker's cancellation receipt.
                // Repeat the stop, never the request that was waiting for a slot, unless `peer`
                // says it has it.
                if pending.pull.handed {
                    // One that starts again on `peer` waits for its answer with no limit
                    // (#4360). Asked again first, `peer` sends a result it kept, which its lost
                    // connection may not have carried. A peer back without it has nothing to
                    // stop, so nothing to answer; an older one that doesn't say may have it.
                    let mut ends = pending.pull.stops_first;
                    if ends
                        && held.is_none_or(|held| held.contains(task_id))
                        && pending
                            .resend
                            .as_ref()
                            .is_none_or(|check| check(&trust).is_none())
                        && let Some(request) = pending.request.clone()
                    {
                        let _ = handle.tx.send(request);
                        ends = false;
                    }
                    let _ = handle.tx.send(Message::TaskCancel { task_id: *task_id });
                    if ends {
                        let why = format!("{} came back without it", handle.name);
                        failing.insert(*task_id, why);
                    }
                    return ends;
                }
                let lost = std::mem::take(&mut pending.outages.lost);
                let Some(request) = pending.request.clone() else {
                    return false;
                };
                if let Some(why) = pending.resend.as_ref().and_then(|check| check(&trust)) {
                    let _ = handle.tx.send(Message::TaskCancel { task_id: *task_id });
                    failing.insert(*task_id, why);
                    return true;
                }
                if let Message::TaskRequest { task, origin, .. } = &request {
                    if task.question_only
                        && !task.m365.is_empty()
                        && let Err(why) =
                            self.check_chat_quote(&trust, peer, Some(handle), &task.m365)
                    {
                        failing.insert(*task_id, why.to_owned());
                        return true;
                    }
                    if !as_sent(task) {
                        // Closing the reply fails the request rather than running it with
                        // different settings after a reconnect to an older version.
                        return true;
                    }
                    if lost
                        && pending.is_plan_step()
                        && !pending.rejoining
                        && let Some(held) = held
                        && let Err(why) = self.step_back(
                            handle,
                            held.contains(task_id),
                            pending,
                            task,
                            origin.as_ref(),
                        )
                    {
                        failing.insert(*task_id, why);
                        return true;
                    }
                }
                if pending.rejoining {
                    pending.tell_if_anew(&handle.name, *task_id, held);
                }
                // Only a plan step is lost (see `Self::unregister`): it goes on with its peer.
                if lost {
                    pending.outages.back_on = Some(conn_id);
                    back = true;
                }
                if handle.tx.send(request).is_ok() {
                    pending.rejoining = false;
                }
                false
            })
            .collect();
        drop(peers);
        drop(trust);
        if back {
            self.renew_grace(peer, conn_id);
        }
        for (task_id, task) in gone {
            if let Some(why) = failing.remove(&task_id) {
                self.kept.lock().unwrap().remove(&task_id);
                let _ = task.reply.send(Err(why));
            }
        }
    }

    /// What becomes of plan step `pending` (its task `task`, part of `origin`) now that its
    /// peer `handle` is back from a lost connection (#2260), holding it (`held`) or not: its
    /// agent restarted, or the task never reached it. Held, it goes on, its card saying so.
    /// Not, it is sent to its peer again once, if its peer can still take it, its card and the
    /// feed saying so. Err: why it isn't, which the feed says too.
    fn step_back(
        &self,
        handle: &PeerHandle,
        held: bool,
        pending: &mut super::PendingTask,
        task: &LlmTask,
        origin: Option<&Origin>,
    ) -> Result<(), String> {
        let name = &handle.name;
        if held {
            // A sending again that it holds reached it (#3219).
            pending.outages.reached = true;
            let text = format!("{name} is back and still has it");
            pending.tell(Progress::new(Phase::Reconnecting, text));
            return Ok(());
        }
        let step = step_named(origin);
        // Back on a newer release, it restarted onto an upgrade before the step's result
        // reached this agent (#3219).
        if let Some(release) = upgraded_from(pending.outages.release.as_deref(), handle) {
            let _ = self.events.send(Event::LostStep {
                warn: true,
                text: restarted_to_upgrade(origin, name, release),
            });
        }
        // A sending that didn't reach it, its connection lost before it said anything of the
        // step, isn't a time it came back without it (#3219), up to a limit.
        let outages = &pending.outages;
        let refused = if outages.resends > 0 && (outages.reached || outages.resends >= MOST_RESENDS)
        {
            Some((
                format!("{name} came back without it a second time"),
                format!(
                    "{step} not sent again to {name}, which came back without it a second time"
                ),
            ))
        } else {
            cannot_take(handle, task).map(|why| {
                (
                    format!("{name} came back without it and can't take it again: {why}"),
                    format!("{step} not sent again to {name}, which came back without it: {why}"),
                )
            })
        };
        if let Some((why, said)) = refused {
            let _ = self.events.send(Event::LostStep {
                warn: true,
                text: said,
            });
            return Err(why);
        }
        pending.outages.resends += 1;
        pending.outages.reached = false;
        let text = format!("sent again to {name}, which came back without it");
        pending.tell(Progress::new(Phase::Queued, text.clone()));
        let _ = self.events.send(Event::LostStep {
            warn: false,
            text: format!("{step} {text}"),
        });
        Ok(())
    }

    /// [`Self::begin_serving_or_answer`], without the wait for a kept result it sends again.
    #[cfg(test)]
    fn begin_serving(
        &self,
        conn_id: u64,
        key: TaskKey,
        task: &LlmTask,
        origin: Option<&Origin>,
    ) -> Option<oneshot::Receiver<TaskStop>> {
        self.begin_serving_or_answer(conn_id, key, task, origin)
            .ok()
    }

    /// Reserves a task for one reader, or answers the re-sent request with its latest
    /// progress or result. No reader can replace a running task's cancellation sender.
    /// Err: it isn't served, with, for a result it kept and sends again, a wait that ends once
    /// that has been written and flushed, or its connection has closed (#3219).
    fn begin_serving_or_answer(
        &self,
        conn_id: u64,
        key: TaskKey,
        task: &LlmTask,
        origin: Option<&Origin>,
    ) -> Result<oneshot::Receiver<TaskStop>, Option<oneshot::Receiver<()>>> {
        let peers = self.peers.lock().unwrap();
        // An old reader cannot renew a step on behalf of the current connection.
        let handle = peers
            .get(&key.0)
            .filter(|handle| handle.conn_id == conn_id)
            .ok_or(None)?;
        if self.controls.is_standby() {
            let _ = handle
                .tx
                .send(refused_task(key.1, peer_control::STANDBY.into()));
            return Err(None);
        }
        let mut served = self.served.lock().unwrap();
        if *self.shutdown.borrow() {
            return Err(None);
        }
        if let Some(running) = served.running.get_mut(&key) {
            running.awaiting_replay = None;
            running.named = None;
            let last = self.last_progress.lock().unwrap().get(&key).cloned();
            if let Some(progress) = last {
                handle.send_progress(key.1, progress);
            }
            return Err(None);
        }
        if let Some(result) = served.recent.get_mut(&key)
            && &result.task == task
            && result.is_recent(self.step_retention)
        {
            result.awaiting_replay = None;
            let refusal = result.refusal.iter();
            let msgs: Vec<Message> = refusal.chain([&result.message]).cloned().collect();
            return Err(handle.send_written(&msgs));
        }
        if self.paused.load(Ordering::Relaxed) {
            let why = format!("{} is {}", self.name, PauseSource::Owner.reason());
            let _ = handle.tx.send(refused_task(key.1, why));
            return Err(None);
        }
        let (cancel, stop) = oneshot::channel();
        served.running.insert(
            key,
            ServedTask {
                cancel: Some(cancel),
                plan_step: is_plan_step(origin),
                repair: is_repair(task, origin),
                label: origin
                    .and_then(Origin::describe)
                    .map(|label| peer_control::clean_label(&label)),
                awaiting_replay: None,
                named: None,
                branch: task.pull_request.as_ref().map(|ask| ask.branch.clone()),
                sessions: crate::housekeeping::SessionIds::default(),
                work: peer_upgrade::WorkSlot::default(),
                checks_tool: None,
                opening_warning: None,
                conflicts: None,
                patch_refused: None,
                withdrawn: false,
                log: None,
                reporter: Default::default(),
                time_left: None,
            },
        );
        Ok(stop)
    }

    fn finish_serving(&self, key: TaskKey, task: LlmTask, result: Message) {
        let mut served = self.served.lock().unwrap();
        let running = served.running.remove(&key).expect("reserved task");
        let refusal = running.refusal(key.1);
        served
            .recent
            .retain(|_, result| result.is_recent(self.step_retention));
        served.recent.insert(
            key,
            RecentResult {
                task,
                message: result,
                refusal,
                at: tokio::time::Instant::now(),
                plan_step: running.plan_step,
                repair: running.repair,
                // A repair ending while its requester has yet to ask again still waits for it.
                awaiting_replay: running.awaiting_replay,
                named: running.named,
                sessions: running.sessions,
            },
        );
        served.pulls.remove(&key);
        served.paused_pulls.remove(&key);
        self.served_finished.notify_waiters();
    }

    /// Answers `peer`'s served task `key`, `task`, with its result `msg`, and waits until that
    /// has been written and flushed to `peer`'s connection, or that connection has closed and
    /// `peer` didn't connect again soon: the task holds this agent busy until then (#3219).
    async fn answer_served(&self, peer: EndpointId, key: TaskKey, task: LlmTask, msg: Message) {
        let refusal = {
            let served = self.served.lock().unwrap();
            let running = served.running.get(&key);
            running.and_then(|running| running.refusal(key.1))
        };
        let msgs: Vec<Message> = refusal.into_iter().chain([msg.clone()]).collect();
        let written = {
            // Queue the real result before another thread sees this task as finished and
            // closes the connection (e.g. on standby).
            let peers = self.peers.lock().unwrap();
            let written = peers
                .get(&peer)
                .and_then(|handle| Some((handle.conn_id, handle.send_written(&msgs)?)));
            self.finish_serving(key, task, msg);
            written
        };
        self.forget_rank(&key);
        // Answered once written. A requester that stays connected but doesn't read holds this
        // agent busy only so long.
        let deadline = tokio::time::Instant::now() + RESULT_WRITE_LIMIT;
        let (mut written, mut closed) = (written, None);
        loop {
            let (conn, wait) = match written.take() {
                Some(written) => written,
                // A connection that closed first doesn't take it to its requester, a reconnect
                // that comes soon does: the result isn't only in this agent's memory meanwhile,
                // for a restart to lose.
                None => match self.deliver_written(peer, &msgs, closed).await {
                    Some(written) => written,
                    None => return,
                },
            };
            match tokio::time::timeout_at(deadline, wait).await {
                Ok(Err(_closed)) => closed = Some(conn),
                Ok(Ok(())) | Err(_) => return,
            }
        }
    }

    /// Whether this agent stops for a restart (an upgrade, or one its owner asked for) or for
    /// its owner taking it offline: what its connections still carry, such as a task's result,
    /// reaches its peers before they close (#3219).
    pub(super) fn drains_on_stop(&self) -> bool {
        *self.upgrades.restarting.borrow() || *self.controls.worker_stopping.borrow()
    }

    /// How long a connection's writer, having said goodbye and ended its stream, waits for its
    /// peer to have received all it sent before the connection closes: long enough for older
    /// peers to see the end. Stopping for a restart, or going offline, it waits until its peer
    /// has received it all, such as a task's result (#3219): a worker that goes offline when
    /// idle and stays up in standby (a service's, or one a peer other than its owner takes
    /// offline) closes its connections to the peers that don't control it this way only.
    pub(super) fn goodbye_wait(&self) -> Duration {
        if self.drains_on_stop() || self.controls.is_standby() {
            RESULT_DRAIN
        } else {
            Duration::from_millis(200)
        }
    }

    /// Says goodbye on every connection, and waits, up to [`RESULT_DRAIN`], for each to close:
    /// its writer sends all that was queued before, finishes its stream and waits for its peer
    /// to have received it all (#3219). Closing a connection at once drops what its peer
    /// hasn't acknowledged yet, such as the end of a large result on a slow connection.
    pub(super) async fn drain_connections(&self) {
        let open: Vec<(EndpointId, u64)> = self
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, handle)| handle.tx.send(Message::Goodbye).is_ok())
            .map(|(id, handle)| (*id, handle.conn_id))
            .collect();
        let deadline = Instant::now() + RESULT_DRAIN;
        while Instant::now() < deadline {
            let draining = {
                let peers = self.peers.lock().unwrap();
                open.iter()
                    .any(|(id, conn)| peers.get(id).is_some_and(|h| h.conn_id == *conn))
            };
            if !draining {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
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

    /// Stops ordinary tasks when their requester's task grace expired, and drops their results.
    /// Plan steps and lessons repairs (#2848) go on, for their requester to come back to.
    fn cancel_served(&self, peer: &EndpointId) {
        let mut served = self.served.lock().unwrap();
        for ((p, _), task) in &mut served.running {
            if p == peer && !task.plan_step && !task.repair {
                task.stop(TaskStop::RequesterGone);
            }
        }
        served
            .recent
            .retain(|(p, _), result| p != peer || result.plan_step || result.repair);
    }

    /// Stops `peer`'s plan steps, or with `repairs` its lessons repairs (#2848), once it has been
    /// away since connection `conn_id` as long as they wait for it.
    fn expire_requester_absence(&self, peer: EndpointId, conn_id: u64, repairs: bool) {
        let left = self.left.lock().unwrap();
        if left.get(&peer).map(|outage| outage.conn_id) != Some(conn_id) {
            return;
        }
        for ((p, _), task) in &mut self.served.lock().unwrap().running {
            if *p != peer {
                continue;
            }
            if repairs && task.repair {
                // Its result is an ordinary one: no one comes back for it.
                task.repair = false;
                task.stop(TaskStop::RequesterAbsent);
            } else if !repairs && task.plan_step {
                task.stop(TaskStop::RequesterAbsent);
            }
        }
    }

    /// Gives a reconnected peer time to ask again, without affecting steps it re-sends.
    /// Called with `peers` locked so replay cannot race marking the tasks. A step the peer
    /// names as one its kept runs still wait for waits longer (see [`Self::keep_named_steps`]).
    /// So do its lessons repairs (#2848), running or ended: one it doesn't name, or send again,
    /// within [`AgentConfig::task_grace`] stops, and its result is dropped.
    fn wait_for_step_replays(self: &Arc<Self>, peer: EndpointId, conn_id: u64) {
        let (mut steps, mut repairs) = (false, false);
        let mut served = self.served.lock().unwrap();
        for ((p, _), task) in &mut served.running {
            if *p == peer && (task.plan_step || task.repair) && task.cancel.is_some() {
                task.awaiting_replay = Some(conn_id);
                steps |= task.plan_step;
                repairs |= task.repair;
            }
        }
        for ((p, _), result) in &mut served.recent {
            if *p == peer && result.repair {
                result.awaiting_replay = Some(conn_id);
                repairs = true;
            }
        }
        drop(served);
        if steps {
            self.stop_unreplayed(peer, conn_id, self.step_replay_grace, false, false);
        }
        if repairs {
            self.stop_unreplayed(peer, conn_id, self.task_grace, false, true);
        }
    }

    /// Keeps the plan steps `peer` names on connection `conn_id` as ones its kept runs still
    /// wait for (#1991) past the grace it has to ask again, up to
    /// [`AgentConfig::step_named_wait`]: its restart may take longer than the grace before its
    /// runs go on. Each one still stops once that wait runs out unless the peer sends it again
    /// or stops it. Steps it doesn't name stop after the grace, as before. So with the lessons
    /// repairs it names, `repairs` (#2848), up to [`REPAIR_WAIT`], and their results.
    pub(super) fn keep_named_steps(
        self: &Arc<Self>,
        peer: EndpointId,
        conn_id: u64,
        ids: &[u64],
        repairs: &[u64],
    ) {
        let peers = self.peers.lock().unwrap();
        // An old reader cannot name steps on behalf of the current connection.
        if peers.get(&peer).map(|handle| handle.conn_id) != Some(conn_id) {
            return;
        }
        let (mut steps, mut named_repairs) = (false, false);
        let mut served = self.served.lock().unwrap();
        for ((p, task_id), task) in &mut served.running {
            if *p != peer || task.awaiting_replay != Some(conn_id) {
                continue;
            }
            let named = if task.repair { repairs } else { ids };
            if named.contains(task_id) {
                task.named = Some(conn_id);
                steps |= !task.repair;
                named_repairs |= task.repair;
            }
        }
        let retention = self.step_retention;
        for ((p, task_id), result) in &mut served.recent {
            if *p == peer
                && result.awaiting_replay == Some(conn_id)
                && repairs.contains(task_id)
                && result.is_recent(retention)
            {
                result.named = Some(conn_id);
                // It lasts through the wait for it to be asked again.
                result.at = tokio::time::Instant::now();
            }
        }
        drop(served);
        drop(peers);
        if steps {
            self.stop_unreplayed(peer, conn_id, self.step_named_wait, true, false);
        }
        if named_repairs {
            self.stop_unreplayed(peer, conn_id, REPAIR_WAIT, true, true);
        }
    }

    /// Once `wait` has passed, stops `peer`'s plan steps, or with `repairs` its lessons repairs,
    /// still waiting since connection `conn_id` for it to ask again: those it named (`named`),
    /// or those it didn't. The results of the repairs it didn't name are dropped.
    fn stop_unreplayed(
        self: &Arc<Self>,
        peer: EndpointId,
        conn_id: u64,
        wait: Duration,
        named: bool,
        repairs: bool,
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
            let mut served = inner.served.lock().unwrap();
            for ((p, _), task) in &mut served.running {
                if *p == peer
                    && task.repair == repairs
                    && task.awaiting_replay == Some(conn_id)
                    && (task.named == Some(conn_id)) == named
                {
                    if repairs && !named {
                        // No longer kept: its result is an ordinary one.
                        task.repair = false;
                    }
                    task.stop(TaskStop::NotReplayed);
                }
            }
            if repairs && !named {
                served.recent.retain(|(p, _), result| {
                    *p != peer
                        || !result.repair
                        || result.awaiting_replay != Some(conn_id)
                        || result.named == Some(conn_id)
                });
            }
        });
    }

    /// Names to `peer`, as it connects, the plan steps this agent's kept runs still wait for
    /// there and haven't sent again (#1991), and the lessons repair rounds its lessons pull
    /// requests still wait for there and haven't rejoined (#2848), so it keeps them past its
    /// grace.
    pub(super) fn name_kept_steps(&self, peer: EndpointId, tx: &mpsc::UnboundedSender<Message>) {
        let at = |named: &std::sync::Mutex<HashMap<u64, EndpointId>>| {
            let mut ids: Vec<u64> = named
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, p)| **p == peer)
                .map(|(task_id, _)| *task_id)
                .collect();
            ids.sort_unstable();
            ids
        };
        let task_ids = at(&self.named_steps);
        let repairs = at(&self.named_repairs);
        if task_ids.is_empty() && repairs.is_empty() {
            return;
        }
        let _ = tx.send(Message::KeptSteps {
            task_ids,
            repairs,
            branches: Vec::new(),
        });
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

    /// Starts the activity log of task `task_id`'s next attempt (#2783), of its pull request
    /// step's `round` if it is one: what it reports from now on carries it. The attempt before
    /// it reports its log as it ended first, so the events it logged since its last progress,
    /// such as its last check, aren't lost.
    pub(super) fn start_log(
        &self,
        peer: &EndpointId,
        task_id: u64,
        round: Option<&str>,
        attempt: Option<u32>,
    ) -> crate::step_activity::AttemptLog {
        let log = crate::step_activity::AttemptLog::new(round.map(str::to_owned), attempt);
        let before = self
            .served
            .lock()
            .unwrap()
            .running
            .get_mut(&(*peer, task_id))
            .and_then(|task| task.log.replace(log.clone()));
        if let Some(before) = before {
            self.resend_with(peer, task_id, Some(Box::new(before.snapshot())));
        }
        log
    }

    /// Logs an event of `kind` that ended `ok` in the activity log of task `task_id`'s current
    /// attempt, if it keeps one (#2783), and reports it at once: the attempt may end, or the
    /// next one start, before it reports anything else.
    pub(super) fn log_event(
        &self,
        peer: &EndpointId,
        task_id: u64,
        kind: crate::step_activity::EventKind,
        ok: Option<bool>,
        text: &str,
    ) {
        self.with_log(peer, task_id, |log| log.push(kind, ok, text));
    }

    pub(super) fn with_log(
        &self,
        peer: &EndpointId,
        task_id: u64,
        add: impl FnOnce(&crate::step_activity::AttemptLog),
    ) {
        let log = self
            .served
            .lock()
            .unwrap()
            .running
            .get(&(*peer, task_id))
            .and_then(|task| task.log.clone());
        if let Some(log) = log {
            add(&log);
            self.resend_with(peer, task_id, None);
        }
    }

    /// Has the sleeps of the machine while task `task_id` runs count in `reporter`, its current
    /// attempt's; none: in a total of their own, as between a pull request step's rounds.
    pub(super) fn report_sleeps_to(
        &self,
        peer: &EndpointId,
        task_id: u64,
        reporter: Option<crate::llm::ActivityReporter>,
    ) {
        let mut served = self.served.lock().unwrap();
        if let Some(task) = served.running.get_mut(&(*peer, task_id)) {
            task.reporter = reporter.unwrap_or_default();
        }
    }

    /// Adds each sleep of the machine to the time asleep of task `task_id`'s attempt, and
    /// reports it at once (#4360), whatever the task does then: its requester leaves the sleep
    /// out of the step's timeout.
    pub(super) async fn count_sleeps(
        &self,
        peer: &EndpointId,
        task_id: u64,
    ) -> std::convert::Infallible {
        let key = (*peer, task_id);
        loop {
            tokio::time::sleep(crate::awake::TICK).await;
            let reporter =
                (self.served.lock().unwrap().running.get(&key)).map(|task| task.reporter.clone());
            let Some(reporter) = reporter.filter(|reporter| reporter.look()) else {
                continue;
            };
            let last = self.last_progress.lock().unwrap().get(&key).cloned();
            if let Some(last) = last {
                let progress = Progress {
                    activity: Some(reporter.summary()),
                    log: None,
                    ..last
                };
                self.send_progress(peer, task_id, progress);
            }
        }
    }

    /// Logs that task `task_id`'s round pushed `commit` to `branch` (#2783).
    pub(super) fn log_push(&self, peer: &EndpointId, task_id: u64, commit: &str, branch: &str) {
        let short: String = commit.chars().take(12).collect();
        self.log_event(
            peer,
            task_id,
            crate::step_activity::EventKind::Push,
            Some(true),
            &format!("pushed {short} to {branch}"),
        );
    }

    /// Logs that task `task_id`'s round couldn't push its work on the pull request's `head`.
    pub(super) fn log_failed_push(
        &self,
        peer: &EndpointId,
        task_id: u64,
        head: &str,
        error: &anyhow::Error,
    ) {
        self.with_log(peer, task_id, |log| {
            log.failed_push(head, &format!("{error:#}"));
        });
    }

    /// Says task `task_id`'s pull request step, whose asks are `asks`, read that its CI ran
    /// rustc `version` with no CI fix left to say so (#3935): sent at once as the step may
    /// have nothing else new to report.
    pub(super) fn report_ci_rustc(
        &self,
        peer: &EndpointId,
        task_id: u64,
        asks: &PullAsks,
        version: &str,
    ) {
        {
            let mut kept = asks.ci_rustc.lock().unwrap();
            if kept.as_deref() == Some(version) {
                return;
            }
            *kept = Some(version.into());
        }
        self.resend_with(peer, task_id, None);
    }

    /// Reports task `task_id`'s current attempt's activity log once more if it logged anything
    /// since its last progress (#2783), such as its model's last edits, which its live report
    /// holds back for a while: before its task ends, stopped or not.
    pub(super) fn flush_log(&self, peer: &EndpointId, task_id: u64) {
        let now = self
            .served
            .lock()
            .unwrap()
            .running
            .get(&(*peer, task_id))
            .and_then(|task| task.log.as_ref())
            .map(crate::step_activity::AttemptLog::snapshot);
        let Some(now) = now else {
            return;
        };
        let sent = self
            .last_progress
            .lock()
            .unwrap()
            .get(&(*peer, task_id))
            .and_then(|last| last.log.clone());
        if sent.as_deref() != Some(&now) {
            self.resend_with(peer, task_id, Some(Box::new(now)));
        }
    }

    /// Reports task `task_id`'s last progress again with activity log `log`, else its current
    /// attempt's as it is now (#2783): for an event logged after it, such as its commit.
    fn resend_with(
        &self,
        peer: &EndpointId,
        task_id: u64,
        log: Option<Box<crate::step_activity::RoundLog>>,
    ) {
        let last = self
            .last_progress
            .lock()
            .unwrap()
            .get(&(*peer, task_id))
            .cloned();
        if let Some(last) = last {
            let log_only = true;
            self.send_progress(
                peer,
                task_id,
                Progress {
                    log,
                    log_only,
                    ..last
                },
            );
        }
    }

    /// Reports progress to the requester and keeps the last live update for a reconnect. A
    /// pull request step's progress names its pull request and how CI stands on its head.
    pub(super) fn send_progress(&self, peer: &EndpointId, task_id: u64, mut progress: Progress) {
        // A progress sent again says what waited when it was made.
        progress.asked_round = None;
        {
            let served = self.served.lock().unwrap();
            if let Some((pull, _, asks)) = served.pulls.get(&(*peer, task_id)) {
                progress.asked_round = *asks.pending_round.lock().unwrap();
                progress.sign_in = asks.sign_in.lock().unwrap().clone().map(Box::new);
                if progress.pull.is_none() {
                    progress.pull = Some(pull.clone());
                }
                if progress.ci.is_none() {
                    progress.ci = *asks.ci.lock().unwrap();
                }
                if asks.fixing_ci.load(Ordering::SeqCst) && progress.waiting.is_none() {
                    progress.retry_state = Some(crate::protocol::PullRetryState::Running);
                }
                progress.pull_answer = Some(asks.answered.load(Ordering::SeqCst));
                let approval = asks.approval.lock().unwrap().clone();
                asks.approval_sent.lock().unwrap().clone_from(&approval);
                progress.approval = Some(Box::new(approval));
                // And its pull request's head, as of its last poll, never an older one's.
                if let Some(head) = asks.head.lock().unwrap().clone() {
                    progress.head = Some(head);
                }
                progress.skill_sizes = asks.skill_sizes.lock().unwrap().clone();
                // Its log is still its latest round's, which can name an older release.
                if let Some(version) = asks.ci_rustc.lock().unwrap().clone() {
                    progress.ci_rustc = Some(version);
                }
                // A round merging its base branch in says so all along (#1943).
                progress.merging |= asks.merging.load(Ordering::SeqCst);
                // And its latest round's model's missing checks tool, until the next (#2781).
                if progress.checks_tool.is_none() {
                    progress.checks_tool =
                        asks.checks_tool.lock().unwrap().as_deref().map(Into::into);
                }
            }
            // Before a step's first look nothing is known to need an approval; saying so tells
            // its boss that this agent reports it (#4783).
            if progress.pull.is_some() && progress.approval.is_none() {
                progress.approval = Some(Box::default());
            }
            // A step's model's missing checks tool, in all it reports after it too (#2781).
            if progress.checks_tool.is_none() {
                progress.checks_tool = served
                    .running
                    .get(&(*peer, task_id))
                    .and_then(|task| task.checks_tool.clone());
            }
            // And the checks its pull request left to CI as it opened (#3833).
            if progress.opening_warning.is_none() {
                progress.opening_warning = served
                    .running
                    .get(&(*peer, task_id))
                    .and_then(|task| task.opening_warning.clone());
            }
            // And how many files a fan-in's merge left conflicted (#3830).
            if progress.conflicts.is_none() {
                progress.conflicts = served
                    .running
                    .get(&(*peer, task_id))
                    .and_then(|task| task.conflicts);
            }
            // And that it starts over without the work it was handed (#4837).
            if progress.patch_refused.is_none() {
                progress.patch_refused = served
                    .running
                    .get(&(*peer, task_id))
                    .and_then(|task| task.patch_refused.clone());
            }
            // And the activity log of its attempt or round, as it is now (#2783).
            if progress.log.is_none() {
                progress.log = served
                    .running
                    .get(&(*peer, task_id))
                    .and_then(|task| task.log.as_ref())
                    .map(|log| Box::new(log.snapshot()));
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
                // A reconnect gets it as a report of its own.
                log_only: false,
                ..progress.clone()
            };
            self.last_progress
                .lock()
                .unwrap()
                .insert((*peer, task_id), kept);
        }
        if let Some(handle) = self.peers.lock().unwrap().get(peer) {
            handle.send_progress(task_id, progress);
        }
    }

    /// Tells the tasks waiting for `peer` that it dropped and they wait for it: a plan step
    /// for what is left of its grace, after its peer's earlier outages (#2260).
    fn report_reconnecting(&self, peer: &EndpointId, name: &str) {
        // Its Dev Box is being woken, or was (#886).
        let wake = self.wakes.current(peer);
        for task in self.pending.lock().unwrap().values() {
            if &task.peer == peer
                && let Some(progress) = &task.progress
            {
                let grace = if task.is_plan_step() {
                    self.step_task_grace
                } else if task.is_repair() {
                    self.repair_grace()
                } else {
                    self.task_grace
                };
                let text = if let Some(wake) = wake.as_ref().filter(|_| task.is_plan_step()) {
                    self.waking_text(name, task, wake)
                } else if task.outages.count > 1 {
                    let left = grace.saturating_sub(task.outages.away);
                    format!(
                        "lost the connection to {name} again; waiting up to {} s more for it to \
                         come back, {} s in all",
                        left.as_secs(),
                        grace.as_secs()
                    )
                } else {
                    format!(
                        "lost the connection to {name}; waiting up to {} s for it to come back",
                        grace.as_secs()
                    )
                };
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

/// How many times a plan step is sent again to a peer that came back without it while none
/// of those sendings reached it (see `Outages::reached`, #3219): it is then given up as one its
/// peer came back without a second time.
const MOST_RESENDS: u32 = 3;

/// How long a served task's result may take to be written to its requester's connection
/// while the task holds this agent busy (#3219): a requester that is gone closes its
/// connection sooner, which ends the wait.
const RESULT_WRITE_LIMIT: Duration = Duration::from_secs(10 * 60);

/// How long a stop for a restart, or for going offline, waits for its peers to have received
/// what its connections still carry (#3219).
pub(super) const RESULT_DRAIN: Duration = Duration::from_secs(30);

/// The release peer `handle` came back on, if newer than `before`, the one it ran when its
/// connection was lost: it restarted onto an upgrade meanwhile (#3219).
fn upgraded_from<'a>(before: Option<&str>, handle: &'a PeerHandle) -> Option<&'a str> {
    let now = handle.version.as_deref()?;
    let newer = peer_upgrade::version(now)? > peer_upgrade::version(before?)?;
    newer.then_some(now)
}

/// The feed's line for a plan step (`origin`) whose peer `name` restarted onto `release`
/// before the step's result reached this agent (#3219).
fn restarted_to_upgrade(origin: Option<&Origin>, name: &str, release: &str) -> String {
    let step = origin.and_then(|o| o.step.as_deref()).unwrap_or_default();
    let lost = format!(
        "{name} restarted to upgrade to v{release} before step {step}'s result reached the boss"
    );
    match origin.and_then(|o| o.run.as_deref()) {
        Some(run) => format!("Plan run {run}: {lost}"),
        None => lost,
    }
}

/// How the feed names the plan step a task is part of (`origin`): "Plan run R: step S".
fn step_named(origin: Option<&Origin>) -> String {
    let step = origin.and_then(|o| o.step.as_deref()).unwrap_or_default();
    match origin.and_then(|o| o.run.as_deref()) {
        Some(run) => format!("Plan run {run}: step {step}"),
        None => format!("Step {step}"),
    }
}

/// Why peer `handle` can't take `task` again, which it came back without (#2260): it no
/// longer serves the task's provider, or no longer shares its folder.
fn cannot_take(handle: &PeerHandle, task: &LlmTask) -> Option<String> {
    let name = &handle.name;
    if task.runs_model() && !handle.capabilities.contains(&task.provider) {
        return Some(format!("{name} doesn't serve {}", task.provider));
    }
    let folder = task.share.as_deref()?;
    (!handle.shares.iter().any(|share| share.name == folder))
        .then(|| format!("{name} shares no folder '{folder}' with you"))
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
    let own_facts = inner.device_for(&peer_id);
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
        relays_events: inner.github_events.is_some(),
        confirms_stops: true,
        withdraws: true,
        recovery: inner.recovery,
        os: Some(std::env::consts::OS.to_owned()),
        display_name: inner.display_name.lock().unwrap().clone(),
        tasks: Some(inner.held_tasks(&peer_id)),
        device: own_facts.device,
        devbox: own_facts.devbox,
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
        relays_events,
        confirms_stops,
        withdraws,
        recovery,
        os,
        display_name,
        tasks,
        device,
        devbox,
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
    // What it tells of its machine replaces what it told before: an older peer's hello tells
    // nothing, which leaves it unknown and with no Dev Box (#2311, #886).
    inner.remember_device(peer_id, crate::device::Facts { device, devbox });

    let (tx, mut rx) = mpsc::unbounded_channel();
    let (written, mut written_rx) = mpsc::unbounded_channel::<oneshot::Sender<()>>();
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
        tools: None,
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
        relays_events,
        confirms_stops,
        withdraws,
        queue: Vec::new(),
        queue_holds: Vec::new(),
        check_holds: Vec::new(),
        reviews: peer_reviews::clean_reviews(reviews),
        lessons_tended: Default::default(),
        told_lessons_tended: Default::default(),
        lessons_compactions: None,
        told_lessons_compactions: None,
        review_standings: None,
        context_conn: chat_context.then(|| conn.clone()),
        held: tasks.clone(),
        tx: tx.clone(),
        written,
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
    // What it makes of the reviews the hello offers (#4770).
    inner.answer_reviews(&peer_id);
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
        let mut waits = WriteWaits::default();
        loop {
            while let Ok(done) = written_rx.try_recv() {
                waits.add(rx.len(), done);
            }
            let msg = tokio::select! {
                biased;
                msg = rx.recv() => match msg {
                    Some(msg) => msg,
                    None => break,
                },
                Some(done) = written_rx.recv() => {
                    waits.add(rx.len(), done);
                    continue;
                }
            };
            let skip = matches!(msg, Message::Chat { .. } | Message::PrivateChat { .. })
                && !writer.with_chat_allowlist(|allowed| allowed(&peer_id));
            if !skip && write_message(&mut send, &msg).await.is_err() {
                break;
            }
            waits.wrote();
            if skip {
                continue;
            }
            if matches!(msg, Message::Goodbye) {
                let _ = send.finish();
                let _ = tokio::time::timeout(writer.goodbye_wait(), send.stopped()).await;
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
    // Requests still waiting for this peer may have been queued on a connection that was
    // replaced, or waited while its connection was lost: they are sent again, as the
    // tasks its hello says it holds tell (#2260).
    inner.send_pending_again(peer_id, conn_id, tasks.as_deref(), |task| {
        !((task.exact_effort && !exact_effort)
            || (task.question_only && !chat_context)
            || (task.lead.is_some() && !lead_turns)
            || (task.check_run.is_some() && !check_runs)
            || (!task.images.is_empty() && !images))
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
                        // A machine stop: a plan step waits for this agent to come back (#1264),
                        // and goes on with the round it came with (#4476).
                        let carried = task
                            .pull_request
                            .as_ref()
                            .and_then(|ask| ask.carried_round())
                            .cloned();
                        let _ = tx.send(Message::TaskResult {
                            task_id,
                            ok: false,
                            output: peer_upgrade::UPGRADING.into(),
                            evidence: None,
                            patch: None,
                            patch_too_large: false,
                            patch_undone: false,
                            patch_may_lack: false,
                            refused: true,
                            stopped: Some(peer_upgrade::UPGRADING.into()),
                            model: None,
                            usage: None,
                            round: carried.map(Box::new),
                            model_refused: None,
                            failed_sign_ins: None,
                            quota: inner.answer_quota(&peer_id, None),
                            timing: None,
                            answer: None,
                        });
                        continue;
                    };
                    let cancel_rx = match inner.begin_serving_or_answer(
                        conn_id,
                        key,
                        &task,
                        origin.as_ref(),
                    ) {
                        Ok(cancel_rx) => cancel_rx,
                        Err(written) => {
                            // Sent again on a new connection, it waits at the rank its requester
                            // gives it now (#1839).
                            inner.rerank(key, rank);
                            // A result it kept, sent again, holds this agent busy until written,
                            // as when it was first sent (#3219).
                            if let Some(written) = written {
                                tokio::spawn(async move {
                                    let _ = tokio::time::timeout(RESULT_WRITE_LIMIT, written).await;
                                    drop(work);
                                });
                            }
                            continue;
                        }
                    };
                    inner.rank_served(key, rank);
                    // A pull request step sets its work aside between its looks (#2782).
                    let work = peer_upgrade::WorkSlot::new(work);
                    if let Some(running) = inner.served.lock().unwrap().running.get_mut(&key) {
                        running.work = work.clone();
                    }
                    let (inner, from) = (inner.clone(), name.clone());
                    let original = task.clone();
                    tokio::spawn(async move {
                        let serving = Box::pin(
                            inner.serve_task(&peer_id, &from, task_id, task, origin, cancel_rx),
                        );
                        let (result, refused, machine_stop, moved) = tokio::select! {
                            biased;
                            served = serving => served,
                            never = inner.count_sleeps(&peer_id, task_id) => match never {},
                        };
                        let msg =
                            inner.task_answer(&peer_id, task_id, result, refused, machine_stop, moved);
                        // A pull request step stopped between its looks holds this agent busy
                        // again while it answers, unless an upgrade or a restart already holds
                        // it idle, whose stop waits for what its connections carry (#3219).
                        inner.upgrades.try_take_up(&work);
                        inner.answer_served(peer_id, key, original, msg).await;
                        // Only once its result has reached its requester's connection, or that
                        // connection is gone, does an upgrade or a restart when idle find this
                        // agent idle: restarting earlier would lose the result (#3219).
                        drop(work);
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
                            patch_too_large: false,
                            patch_undone: false,
                            patch_may_lack: false,
                            refused: true,
                            stopped: None,
                            model: None,
                            usage: None,
                            round: None,
                            model_refused: None,
                            failed_sign_ins: None,
                            quota: None,
                            timing: None,
                            answer: None,
                        };
                        let _ = tx.send(msg);
                    }
                }
                message @ (Message::TaskTimedOut { task_id } | Message::TaskCancel { task_id }) => {
                    // A timeout's `TaskCancel` comes after it, and finds the task stopping.
                    let why = if matches!(message, Message::TaskTimedOut { .. }) {
                        TaskStop::TimedOut
                    } else {
                        TaskStop::Requested
                    };
                    inner.withdraw_approval(&peer_id, task_id);
                    let key = (peer_id, task_id);
                    let mut served = inner.served.lock().unwrap();
                    // A pull request step's review or CI-fix round in progress hands on what
                    // it changed and hadn't committed, for where its requester moves it (#1600).
                    if let Some((_, _, asks)) = served.pulls.get(&key) {
                        asks.hand_on_round();
                    }
                    if let Some(task) = served.running.get_mut(&key) {
                        task.stop(why);
                    }
                }
                // Its requester's plan is held: it gives the task back if it never started.
                Message::TaskWithdraw { task_id } => inner.give_back((peer_id, task_id)),
                // Its requester's kept runs still wait for these steps (#1991), and it for
                // these lessons repairs (#2848).
                Message::KeptSteps {
                    task_ids,
                    repairs,
                    branches,
                } => {
                    inner.keep_named_steps(peer_id, conn_id, &task_ids, &repairs);
                    // And what its runs still need of its tasks' branches here (#4182).
                    inner.hear_branch_needs(peer_id, conn_id, branches);
                }
                // Its requester changed where its task waits in the queue (#1839).
                Message::TaskRank { task_id, rank } => inner.rerank((peer_id, task_id), rank),
                Message::AnswerAccepted { task_id } => inner.answer_accepted(&peer_id, task_id),
                Message::PullRetry { task_id, offer } => {
                    if let Some((_, signal, asks)) =
                        inner.served.lock().unwrap().pulls.get(&(peer_id, task_id))
                        && asks.ask(Ask::Retry, offer)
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
                Message::PullTimeLeft {
                    task_id,
                    secs,
                    merging_secs,
                } => inner.hear_time_left((peer_id, task_id), secs, merging_secs),
                Message::PullUpdate { task_id } => {
                    if let Some((_, _, asks)) =
                        inner.served.lock().unwrap().pulls.get(&(peer_id, task_id))
                    {
                        asks.update.store(true, Ordering::SeqCst);
                        asks.wake.notify_one();
                    }
                }
                Message::PullSignedIn { task_id, at } => {
                    if let Some((_, _, asks)) =
                        inner.served.lock().unwrap().pulls.get(&(peer_id, task_id))
                    {
                        asks.sign_in_works(at);
                    }
                }
                Message::PullPeerReviews {
                    task_id,
                    reviews,
                    checkers,
                } => {
                    if let Some((_, _, asks)) =
                        inner.served.lock().unwrap().pulls.get(&(peer_id, task_id))
                    {
                        asks.hear_peer_reviews(reviews);
                        asks.hear_fix_checkers(checkers);
                    }
                }
                Message::PullRunCi { task_id, offer } => {
                    if let Some((_, signal, asks)) =
                        inner.served.lock().unwrap().pulls.get(&(peer_id, task_id))
                        && asks.ask(Ask::RunCi, offer)
                    {
                        signal.notify_one();
                    }
                }
                Message::PullAddressReviews { task_id, grant } => {
                    if let Some((pull, _, asks)) =
                        inner.served.lock().unwrap().pulls.get(&(peer_id, task_id))
                        && grant.as_ref().is_none_or(|grant| grant.pull == *pull)
                    {
                        *asks.address_reviews.lock().unwrap() =
                            Some(grant.map(|grant| grant.allow).unwrap_or_default());
                        asks.wake.notify_one();
                    }
                }
                Message::PullEvents {
                    task_id,
                    listening,
                    events,
                    reread,
                } => {
                    let asks = (inner.served.lock().unwrap().pulls.get(&(peer_id, task_id)))
                        .map(|(_, _, asks)| asks.clone());
                    if let Some(asks) = asks {
                        asks.relay.heard(listening, &events, reread);
                    }
                }
                Message::TaskResult {
                    task_id,
                    ok,
                    output,
                    evidence,
                    patch,
                    patch_too_large,
                    patch_undone,
                    patch_may_lack,
                    refused,
                    stopped,
                    model,
                    usage,
                    round,
                    model_refused,
                    failed_sign_ins,
                    quota,
                    timing,
                    answer,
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
                    // Its provider's sign-in failed there (#4476): like a refused model, for
                    // all of the provider's, until a task of the provider's succeeds.
                    let model_refused = model_refused.or_else(|| {
                        let answer = refusals::Answer {
                            ok,
                            output: &output,
                            stopped: stopped.as_deref(),
                            ran: evidence.is_some() || answer.is_some(),
                            model: model.is_some(),
                            fallback: evidence
                                .as_ref()
                                .filter(|_| verified)
                                .and_then(|e| e.fallback.as_ref()),
                            failed_sign_ins: failed_sign_ins.as_deref(),
                        };
                        (ok || !refused)
                            .then(|| inner.sign_in_answered(peer_id, &name, task_id, &answer))
                            .flatten()
                    });
                    inner.complete_or_take_left(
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
                            // A peer's word, kept within bounds.
                            timing: timing
                                .unwrap_or_default()
                                .into_iter()
                                .take(MAX_TIMED_ATTEMPTS)
                                .map(crate::llm::timing::AttemptTiming::checked)
                                .collect(),
                            answer,
                        }),
                        |patch| match patch_undone {
                            true => LeftWork::Undone,
                            false => LeftWork::answered(patch, patch_too_large)
                                .lacking(patch_may_lack),
                        },
                    );
                    inner.upgrade_steps_changed(peer_id);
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
                    queue_holds,
                    check_holds,
                    quota,
                    tools,
                } => {
                    let tools = tools.map(crate::tool_check::cleaned);
                    let mut moved = false;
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
                        // Where this agent's tasks wait in its queue (#1839), and what its machine
                        // holds that queue and its checks for (#4247).
                        let requeued = handle.queue != queue
                            || handle.queue_holds != queue_holds
                            || handle.check_holds != check_holds;
                        handle.queue = queue;
                        handle.queue_holds = queue_holds;
                        handle.check_holds = check_holds;
                        let reported = requeued
                            || handle.housekeeping != housekeeping
                            || handle.tools != tools;
                        let no_powershell = no_powershell(tools.as_deref());
                        handle.housekeeping = housekeeping;
                        handle.tools = tools;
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
                            no_powershell,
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
                        moved = handle.machine.as_ref().map(link) != machine.as_ref().map(link);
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
                    // Its machine is kept for when it is offline (#4448), not on every report.
                    if moved {
                        let inner = inner.clone();
                        super::Agent { inner }.keep_machines();
                    }
                    inner.upgrade_steps_changed(peer_id);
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
                    // Also for the same offers again: its owner may ask what became of them.
                    inner.answer_reviews(&peer_id);
                }
                Message::ReviewStandings { standings } => {
                    let standings = peer_reviews::clean_standings(standings);
                    if let Some(handle) = inner.peers.lock().unwrap().get_mut(&peer_id)
                        && handle.conn_id == conn_id
                    {
                        handle.review_standings = Some(standings);
                    }
                }
                Message::LessonsTended { repos, left } => {
                    inner.hear_lessons_tended(peer_id, conn_id, repos, left);
                }
                Message::LessonsCompactions { opened, followed } => {
                    inner.hear_lessons_compactions(peer_id, conn_id, opened, followed);
                }
                Message::ReviewRequest { request_id, ask } => {
                    let (inner, tx) = (inner.clone(), tx.clone());
                    tokio::spawn(async move {
                        let took = tx.clone();
                        let taken = Box::new(move || {
                            let _ = took.send(Message::ReviewTaken { request_id });
                        });
                        let answer = inner.review_for(peer_id, *ask, taken).await;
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
                Message::ReviewTaken { request_id } => {
                    // Only the peer it was asked of takes it.
                    let taken = (inner.review_waits.lock().unwrap().get_mut(&request_id))
                        .filter(|w| w.peer == peer_id)
                        .and_then(|w| w.taken.take());
                    if let Some(taken) = taken {
                        taken();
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

impl PeerHandle {
    pub(super) fn supports_review_permissions(&self) -> bool {
        crate::pulls::retry::supports_review_permissions(self.version.as_deref())
    }

    /// An older boss would judge policy refusals as ordinary declines. Filter at send
    /// time, including on replay: the new connection can be on a different release.
    fn send_progress(&self, task_id: u64, mut progress: Progress) {
        if !progress.declined_reviews.is_empty() && !self.supports_review_permissions() {
            progress.declined_reviews.retain(|d| d.refusal.is_none());
        }
        let _ = self.tx.send(Message::TaskProgress { task_id, progress });
    }

    /// Queues `msgs` for this connection, in order, with a wait that ends once they have been
    /// written and flushed, or the connection has closed (#3219); none if the connection is gone.
    pub(super) fn send_written(&self, msgs: &[Message]) -> Option<oneshot::Receiver<()>> {
        for msg in msgs {
            self.tx.send(msg.clone()).ok()?;
        }
        let (done, written) = oneshot::channel();
        // A writer that is gone drops `done`, which ends the wait.
        let _ = self.written.send(done);
        Some(written)
    }
}

/// A connection writer's waits for what was queued before each to be written and flushed
/// (#3219), with how many queued messages each has left to write. A wait's message was queued
/// before the wait, so it is among those still queued when the wait arrives, or already
/// written: what is queued after that doesn't hold the wait.
#[derive(Default)]
struct WriteWaits(Vec<(usize, oneshot::Sender<()>)>);

impl WriteWaits {
    /// A wait that arrived while `queued` messages were still queued to write.
    fn add(&mut self, queued: usize, done: oneshot::Sender<()>) {
        match queued {
            0 => {
                let _ = done.send(());
            }
            left => self.0.push((left, done)),
        }
    }

    /// One more queued message was written and flushed: the waits it was the last for end.
    fn wrote(&mut self) {
        for (left, _) in &mut self.0 {
            *left -= 1;
        }
        for (_, done) in self.0.extract_if(.., |(left, _)| *left == 0) {
            let _ = done.send(());
        }
    }
}

pub(super) fn refused_task(task_id: u64, output: String) -> Message {
    Message::TaskResult {
        task_id,
        ok: false,
        output,
        evidence: None,
        patch: None,
        patch_too_large: false,
        patch_undone: false,
        patch_may_lack: false,
        refused: true,
        stopped: None,
        model: None,
        usage: None,
        round: None,
        model_refused: None,
        failed_sign_ins: None,
        quota: None,
        timing: None,
        answer: None,
    }
}

/// The most attempts a peer's task result is kept timing for (see [`Delivered::timing`]).
const MAX_TIMED_ATTEMPTS: usize = 50;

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
        handed: Option<HandedOn>,
    ) -> Message {
        let quota = self.answer_quota(peer, result.as_ref().err());
        match result {
            Ok(served) => Message::TaskResult {
                task_id,
                ok: served.ok,
                output: served.output,
                evidence: Some(Box::new(served.evidence)),
                patch: served.patch,
                patch_too_large: false,
                patch_undone: false,
                patch_may_lack: false,
                refused: false,
                stopped: served.stopped,
                model: served.model,
                usage: served.usage,
                round: None,
                model_refused: None,
                failed_sign_ins: served.failed_sign_ins.map(Box::new),
                quota,
                timing: (!served.timing.is_empty()).then_some(served.timing),
                answer: served.answer,
            },
            Err(e) => {
                // Its provider refused the model at session start (#1963): the task never ran,
                // and its requester learns which model.
                let model_refused = e
                    .downcast_ref::<crate::model_refusals::ModelRefused>()
                    .cloned()
                    .map(crate::model_refusals::ModelRefused::cleaned);
                let output = crate::redact::redact(&format!("{e:#}")).0;
                let answer = e
                    .downcast_ref::<super::tasks::GaveUp>()
                    .and_then(|gave_up| gave_up.answer(&output));
                // A round in progress its requester stopped to move the step goes with it
                // (#1600), and so does the work another stopped step keeps (#4837).
                let (moved, left) = match handed {
                    Some(HandedOn::Round(moved)) => (Some(moved), LeftWork::None),
                    Some(HandedOn::Work(left)) => (None, left),
                    None => (None, LeftWork::None),
                };
                let (left, patch_may_lack) = left.whole();
                let patch_too_large = left == LeftWork::TooLarge;
                let patch_undone = left == LeftWork::Undone;
                let patch = match left {
                    LeftWork::Patch(patch) => Some(patch),
                    // An empty patch says so; earlier releases take it for none.
                    LeftWork::Nothing | LeftWork::Undone => Some(String::new()),
                    LeftWork::None | LeftWork::TooLarge | LeftWork::MayLack(_) => None,
                };
                Message::TaskResult {
                    task_id,
                    ok: false,
                    output,
                    evidence: None,
                    patch,
                    patch_too_large,
                    patch_undone,
                    patch_may_lack,
                    refused: refused || model_refused.is_some(),
                    stopped: machine_stop.or_else(|| {
                        e.downcast_ref::<crate::github::PushRefused>()
                            .map(crate::github::PushRefused::stop)
                    }),
                    model: None,
                    usage: None,
                    round: moved.map(Box::new),
                    model_refused,
                    failed_sign_ins: None,
                    quota,
                    timing: None,
                    answer,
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
        register_peer_on(agent, peer, conn_id, None)
    }

    /// [`register_task_peer`], a peer on release `version`.
    fn register_peer_on(
        agent: &Agent,
        peer: EndpointId,
        conn_id: u64,
        version: Option<&str>,
    ) -> (Registration, mpsc::UnboundedReceiver<Message>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let outcome = agent.inner.register(
            peer,
            PeerHandle {
                conn_id,
                name: "peer".into(),
                version: version.map(str::to_owned),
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
                tools: None,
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
                relays_events: false,
                confirms_stops: false,
                withdraws: false,
                queue: Vec::new(),
                queue_holds: Vec::new(),
                check_holds: Vec::new(),
                reviews: Vec::new(),
                lessons_tended: Default::default(),
                told_lessons_tended: Default::default(),
                lessons_compactions: None,
                told_lessons_compactions: None,
                review_standings: None,
                context_conn: None,
                held: None,
                tx,
                // No writer: a wait for what it sent ends at once.
                written: mpsc::unbounded_channel().0,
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
        inner.expire_disconnect(boss, 1);
        assert!(matches!(
            stop.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(inner.report_disconnected(boss, 4, "boss"));
        inner.expire_disconnect(boss, 4);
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
            repair: None,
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
        inner.keep_named_steps(boss, 1, &[148], &[]);
        inner.keep_named_steps(boss, 2, &[147, 99], &[]);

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
        worker.inner.keep_named_steps(boss, 2, &[147], &[]);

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
            Some(Message::KeptSteps { task_ids, .. }) if task_ids == vec![3, 9]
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
            Some(Message::KeptSteps { task_ids, .. }) if task_ids == vec![3]
        ));
    }

    #[tokio::test]
    async fn the_boss_names_its_waited_lessons_repairs_to_their_worker_until_it_rejoins_or_releases_them()
     {
        let worker = SecretKey::generate().public();
        let other = SecretKey::generate().public();
        let mut config = local_peer("boss");
        config.kept_steps = vec![(other, 4)];
        config.kept_repairs = vec![(worker, 12), (other, 7), (worker, 11)];
        let (boss, _events) = Agent::bind(config).await.unwrap();
        let named = |peer| {
            let (tx, mut rx) = mpsc::unbounded_channel();
            boss.inner.name_kept_steps(peer, &tx);
            rx.try_recv().ok()
        };
        // A worker with only repairs to keep is named them, apart from the plan steps.
        assert_eq!(
            named(worker),
            Some(Message::KeptSteps {
                task_ids: Vec::new(),
                repairs: vec![11, 12],
                branches: Vec::new(),
            })
        );
        assert_eq!(
            named(other),
            Some(Message::KeptSteps {
                task_ids: vec![4],
                repairs: vec![7],
                branches: Vec::new(),
            })
        );

        // A round the boss no longer waits for is let go of: its connected worker stops it.
        let mut sent = connected_peer(&boss, other, 1);
        assert!(boss.release_kept_steps(&[7]).is_empty(), "not a plan step");
        assert_eq!(boss.release_kept_repairs(&[7, 4]), vec![7]);
        assert!(
            std::iter::from_fn(|| sent.try_recv().ok())
                .any(|message| matches!(message, Message::TaskCancel { task_id: 7 }))
        );
        assert_eq!(
            named(other),
            Some(Message::KeptSteps {
                task_ids: vec![4],
                repairs: Vec::new(),
                branches: Vec::new(),
            })
        );
        // One the boss rejoins isn't named on the next connection.
        let origin = Origin {
            repair: Some(crate::protocol::RepairOrigin { pull: 31, round: 1 }),
            ..Origin::default()
        };
        let _ = boss.rejoin_task(
            worker,
            12,
            LlmTask::new(Provider::Copilot, "repair"),
            Some(origin),
        );
        assert_eq!(
            named(worker),
            Some(Message::KeptSteps {
                task_ids: Vec::new(),
                repairs: vec![11],
                branches: Vec::new(),
            })
        );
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
                repair: None,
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

    /// Issue #4360: a step started again on its peer waits, with no limit, for that peer to
    /// say its old attempt stopped, also over a lost connection. A peer back with it is asked
    /// for its result again and told to stop it, in that order, so a result lost with the
    /// connection still comes; so is an older one that doesn't say what it has. One back
    /// without it, its agent restarted, never answers: the wait ends, and the step isn't sent
    /// there again as its old task.
    #[tokio::test]
    async fn a_step_starting_again_waits_for_its_peer_to_stop_it_unless_it_came_back_without_it() {
        let (boss, _events) = Agent::bind(local_peer("boss")).await.unwrap();
        let peer = SecretKey::generate().public();
        let mut conn = 1;
        let mut there = connected_peer(&boss, peer, conn);
        for has_it in [Some(true), None, Some(false)] {
            let (task, origin) = step_task("build", None);
            let (stop, stopped) = tokio::sync::mpsc::unbounded_channel();
            let step = boss
                .send_task(peer, task, origin)
                .unwrap()
                .stopping(stopped);
            let id = step.task_id();
            let finish = tokio::spawn(step.finish(|_| {}));
            stop.send(true).unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while let Some(message) = there.recv().await {
                    if matches!(message, Message::TaskCancel { task_id } if task_id == id) {
                        return;
                    }
                }
                panic!("the boss didn't cancel the old task");
            })
            .await
            .unwrap();

            let _lost = boss.inner.unregister(peer, conn).unwrap();
            conn += 1;
            there = connected_peer(&boss, peer, conn);
            let held = has_it.map(|has_it| if has_it { vec![id] } else { Vec::new() });
            boss.inner
                .send_pending_again(peer, conn, held.as_deref(), |_| true);
            let told: Vec<&str> = std::iter::from_fn(|| there.try_recv().ok())
                .filter_map(|message| match message {
                    Message::TaskRequest { task_id, .. } if task_id == id => Some("asked"),
                    Message::TaskCancel { task_id } if task_id == id => Some("stopped"),
                    _ => None,
                })
                .collect();
            if has_it != Some(false) {
                assert_eq!(told, ["asked", "stopped"]);
                tokio::time::sleep(Duration::from_millis(50)).await;
                assert!(!finish.is_finished(), "its peer hasn't stopped it yet");
                boss.inner
                    .complete_pending(&peer, id, Err("stopped".into()));
            } else {
                assert_eq!(told, ["stopped"]);
            }
            let ended = tokio::time::timeout(Duration::from_secs(5), finish)
                .await
                .expect("the wait ended");
            assert!(ended.unwrap().is_err());
        }
    }

    /// A plan step of run `r1`, `step`, in folder `share` if any.
    fn step_task(step: &str, share: Option<&str>) -> (LlmTask, Option<Origin>) {
        let mut task = LlmTask::new(Provider::Copilot, step);
        task.share = share.map(str::to_owned);
        let origin = Origin {
            run: Some("r1".into()),
            step: Some(step.into()),
            ..Origin::default()
        };
        (task, Some(origin))
    }

    #[tokio::test]
    async fn a_worker_reconnecting_during_handover_gets_the_stop_not_the_step_again() {
        let (boss, _events) = Agent::bind(local_peer("boss")).await.unwrap();
        let peer = SecretKey::generate().public();
        let mut first = connected_peer(&boss, peer, 1);
        let (task, origin) = step_task("ship", None);
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let step = boss
            .send_task(peer, task, origin)
            .unwrap()
            .handing_over(stopped);
        let id = step.task_id();
        let finish = tokio::spawn(step.finish(|_| {}));
        stop.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(message) = first.recv().await {
                if matches!(message, Message::TaskCancel { task_id } if task_id == id) {
                    return;
                }
            }
            panic!("the boss didn't cancel the old task");
        })
        .await
        .unwrap();

        let _lost = boss.inner.unregister(peer, 1).unwrap();
        let mut back = connected_peer(&boss, peer, 2);
        boss.inner
            .send_pending_again(peer, 2, Some(&[id]), |_| true);
        let mut cancelled = false;
        while let Ok(message) = back.try_recv() {
            match message {
                Message::TaskRequest { .. } => panic!("replayed the step during handover"),
                Message::TaskCancel { task_id } => cancelled |= task_id == id,
                _ => {}
            }
        }
        assert!(cancelled);
        assert!(!finish.is_finished());
        boss.inner
            .complete_pending(&peer, id, Err("stopped".into()));
        assert!(finish.await.unwrap().is_err());

        // If disconnected before the stop could be sent, even a worker that lost
        // the step must not receive the original request when it returns.
        let (task, origin) = step_task("ship", None);
        let step = boss.send_task(peer, task, origin).unwrap();
        let _lost = boss.inner.unregister(peer, 2).unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        stop.send(()).unwrap();
        assert!(step.handing_over(stopped).finish(|_| {}).await.is_err());
        let mut back = connected_peer(&boss, peer, 3);
        boss.inner.send_pending_again(peer, 3, Some(&[]), |_| true);
        assert!(
            !std::iter::from_fn(|| back.try_recv().ok())
                .any(|m| matches!(m, Message::TaskRequest { .. }))
        );
    }

    /// Issue #2620: a cancelled run's step says Cancelling… until its peer confirms the stop.
    /// The boss tells the peer to stop it and waits for its answer: another peer's answer, or
    /// another run's, doesn't end the wait; a peer that went away isn't waited for; and the
    /// wait has a limit.
    #[tokio::test]
    async fn a_cancelled_runs_steps_wait_for_their_peers_to_confirm_the_stop() {
        let (boss, _events) = Agent::bind(local_peer("boss")).await.unwrap();
        let peer = SecretKey::generate().public();
        let mut sent = connected_peer(&boss, peer, 1);
        let mut stop = || {
            let (task, origin) = step_task("work", None);
            let task_id = boss.send_task(peer, task, origin).unwrap().task_id();
            assert!(
                std::iter::from_fn(|| sent.try_recv().ok())
                    .any(|m| matches!(m, Message::TaskCancel { task_id: id } if id == task_id)),
                "the peer is told to stop it"
            );
            task_id
        };
        let waiting = |wait| {
            let boss = boss.clone();
            tokio::spawn(async move { boss.stops_confirmed("r1", wait).await })
        };

        let task_id = stop();
        let confirmed = waiting(Duration::from_secs(60));
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(!confirmed.is_finished(), "it waits for the peer's answer");
        boss.inner
            .complete_pending(&SecretKey::generate().public(), task_id, Err("x".into()));
        boss.stops_confirmed("r2", Duration::from_secs(60)).await;
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(!confirmed.is_finished(), "only its own peer answers for it");
        boss.inner
            .complete_pending(&peer, task_id, Err("task cancelled by boss".into()));
        tokio::time::timeout(Duration::from_secs(5), confirmed)
            .await
            .expect("the peer's answer ends the wait")
            .unwrap();

        // Unanswered, it waits as long as its limit, then forgets the stop.
        stop();
        let started = tokio::time::Instant::now();
        boss.stops_confirmed("r1", Duration::from_millis(800)).await;
        assert!(started.elapsed() >= Duration::from_millis(800));
        assert!(boss.inner.stopping.lock().unwrap().is_empty());

        // A peer that went away can't answer: it isn't waited for.
        stop();
        let confirmed = waiting(Duration::from_secs(60));
        let _ = boss.inner.unregister(peer, 1);
        tokio::time::timeout(Duration::from_secs(5), confirmed)
            .await
            .expect("a gone peer isn't waited for")
            .unwrap();
    }

    /// The plan step notes `events` has for the feed, as (warn, text), sorted.
    fn step_notes(events: &mut mpsc::UnboundedReceiver<Event>) -> Vec<(bool, String)> {
        let mut notes: Vec<(bool, String)> = std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|event| match event {
                Event::LostStep { warn, text } => Some((warn, text)),
                _ => None,
            })
            .collect();
        notes.sort();
        notes
    }

    /// The tasks requested of a peer, by id, in what was sent to it.
    fn requested(sent: &mut mpsc::UnboundedReceiver<Message>) -> Vec<u64> {
        let mut ids: Vec<u64> = std::iter::from_fn(|| sent.try_recv().ok())
            .filter_map(|message| match message {
                Message::TaskRequest { task_id, .. } => Some(task_id),
                _ => None,
            })
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Issue #2260: removing a member from the allowlist while its connection is lost fails its
    /// plan step at once, saying why, rather than after its grace: whether the loss was
    /// reported yet (w2) or not (w1). A connection back to it still in its handshake as it was
    /// removed isn't let in: it isn't back until it is allowed again.
    #[tokio::test]
    async fn a_member_removed_while_away_fails_its_step_at_once_and_isnt_let_back_in() {
        let (boss, _events) = Agent::bind(local_peer("boss")).await.unwrap();
        let mut away = Vec::new();
        for (name, reported) in [("w1", false), ("w2", true)] {
            let peer = SecretKey::generate().public();
            let entry = serde_json::json!({ "name": name, "id": peer });
            let entry = serde_json::from_value(entry).unwrap();
            boss.inner.trust.lock().unwrap().allow(entry);
            let _sent = connected_peer(&boss, peer, 1);
            let (task, origin) = step_task("work", None);
            let step = boss.send_task(peer, task, origin).unwrap();
            let _reconnected = boss.inner.unregister(peer, 1).unwrap();
            if reported {
                assert!(boss.inner.report_disconnected(peer, 1, name));
            }
            away.push((name, peer, step));
        }

        for (name, peer, mut step) in away {
            assert!(boss.remove_trusted(name));
            let error = step.reply.try_recv().unwrap().unwrap_err();
            assert_eq!(error, format!("{name} was removed from the allowlist"));
            let (registered, _sent) = register_task_peer(&boss, peer, 2);
            assert!(matches!(registered, Registration::Rejected), "{name}");
            assert!(boss.departure(name).is_some_and(|gone| gone.removed));
        }
        assert!(boss.peers().is_empty());
    }

    /// A task with a check of whether it may still go to its peer (#3053) is asked it before each
    /// sending again: when the peer connects again, and when a restarted run rejoins it. While
    /// it may, it is sent again; once not, it isn't, its peer is told to stop it, and it fails
    /// saying why.
    #[tokio::test]
    async fn a_task_its_peer_may_no_longer_get_is_stopped_rather_than_sent_again() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let (boss, _events) = Agent::bind(local_peer("boss")).await.unwrap();
        let peer = SecretKey::generate().public();
        let mut first = connected_peer(&boss, peer, 1);
        let allowed = Arc::new(AtomicBool::new(true));
        let still = allowed.clone();
        let check: crate::agent::SendCheck =
            Arc::new(move |_| (!still.load(Ordering::SeqCst)).then(|| "not yours".to_owned()));
        // What was sent of a task: its request (true), or that it is to stop.
        let messages = |sent: &mut mpsc::UnboundedReceiver<Message>| -> Vec<(bool, u64)> {
            std::iter::from_fn(|| sent.try_recv().ok())
                .filter_map(|message| match message {
                    Message::TaskRequest { task_id, .. } => Some((true, task_id)),
                    Message::TaskCancel { task_id } => Some((false, task_id)),
                    _ => None,
                })
                .collect()
        };
        let (task, origin) = step_task("work", None);
        let mut step = boss
            .send_ranked_task(
                peer,
                task,
                origin,
                crate::protocol::Rank::default(),
                Some(check.clone()),
            )
            .unwrap();
        let id = step.task_id();
        assert_eq!(messages(&mut first), [(true, id)]);
        let back = |conn_id: u64| {
            let _lost = boss.inner.unregister(peer, conn_id - 1).unwrap();
            let sent = connected_peer(&boss, peer, conn_id);
            boss.inner
                .send_pending_again(peer, conn_id, Some(&[id]), |_| true);
            sent
        };
        assert_eq!(messages(&mut back(2)), [(true, id)], "it still may");
        allowed.store(false, Ordering::SeqCst);
        let mut sent = back(3);
        assert_eq!(messages(&mut sent), [(false, id)]);
        assert_eq!(step.reply.try_recv().unwrap().unwrap_err(), "not yours");

        let rejoin = |id: u64| {
            let (task, origin) = step_task("work", None);
            boss.rejoin_checked_task(peer, id, task, origin, Some(check.clone()))
        };
        let mut refused = rejoin(901);
        assert_eq!(refused.reply.try_recv().unwrap().unwrap_err(), "not yours");
        assert_eq!(messages(&mut sent), [(false, 901)]);
        allowed.store(true, Ordering::SeqCst);
        let _rejoined = rejoin(902);
        assert_eq!(messages(&mut sent), [(true, 902)]);
    }

    /// Issue #4360: a plan step the boss takes up again after it restarted is known to start
    /// anew when its peer came back without it, whether the peer connects before or after that.
    /// One its peer still holds isn't, nor one of an older peer that doesn't say what it holds.
    #[tokio::test]
    async fn a_rejoined_step_its_peer_came_back_without_is_known_to_start_anew() {
        let (boss, _events) = Agent::bind(local_peer("boss")).await.unwrap();
        let anew = "sent again to peer, which came back without it";
        for connected in [true, false] {
            for (held, says) in [
                (Some(vec![]), Some(anew)),
                (Some(vec![7]), None),
                (None, None),
            ] {
                let peer = SecretKey::generate().public();
                let connect = || {
                    let sent = connected_peer(&boss, peer, 1);
                    let mut peers = boss.inner.peers.lock().unwrap();
                    peers.get_mut(&peer).unwrap().held.clone_from(&held);
                    drop(peers);
                    boss.inner
                        .send_pending_again(peer, 1, held.as_deref(), |_| true);
                    sent
                };
                let before = connected.then(connect);
                let (task, origin) = step_task("work", None);
                let mut step = boss.rejoin_task(peer, 7, task, origin);
                let mut sent = before.unwrap_or_else(connect);
                assert_eq!(requested(&mut sent), [7]);
                let told = step.progress.try_recv().ok();
                let told = told.map(|said| (said.starts_anew, said.phase, said.text));
                let says = says.map(|says| (true, Phase::Queued, says.to_owned()));
                assert_eq!(told, says, "connected first: {connected}, held: {held:?}");
            }
        }
    }

    /// Issue #2260: back from a lost connection, a member says in its hello which of the boss's
    /// tasks it holds. A plan step it still has goes on, its card saying so. One it came back
    /// without, its agent restarted, is sent to it again once, its card and the feed saying so;
    /// a second time, it fails, as at once one the member can no longer take, so its plan
    /// moves it, the feed saying why. A member too old to say what it holds is sent its steps
    /// again, as before.
    #[tokio::test]
    async fn a_step_its_member_comes_back_without_is_sent_again_once() {
        let (boss, mut events) = Agent::bind(local_peer("boss")).await.unwrap();
        let peer = SecretKey::generate().public();
        let _first = connected_peer(&boss, peer, 1);
        let send = |step: &str, share: Option<&str>| {
            let (task, origin) = step_task(step, share);
            boss.send_task(peer, task, origin).unwrap()
        };
        let mut kept = send("kept", None);
        let mut lost = send("lost", None);
        let mut moved = send("moved", Some("app"));
        let (kept_id, lost_id) = (kept.task_id(), lost.task_id());
        let back = |conn_id: u64, held: Option<&[u64]>| {
            let _lost = boss.inner.unregister(peer, conn_id - 1).unwrap();
            let sent = connected_peer(&boss, peer, conn_id);
            boss.inner.send_pending_again(peer, conn_id, held, |_| true);
            sent
        };

        let mut sent = back(2, Some(&[kept_id]));
        let card = kept.progress.try_recv().unwrap();
        assert_eq!(
            (card.phase, card.text.as_str()),
            (Phase::Reconnecting, "peer is back and still has it")
        );
        let card = lost.progress.try_recv().unwrap();
        assert_eq!(
            (card.phase, card.text.as_str()),
            (
                Phase::Queued,
                "sent again to peer, which came back without it"
            )
        );
        let error = moved.reply.try_recv().unwrap().unwrap_err();
        assert_eq!(
            error,
            "peer came back without it and can't take it again: peer shares no folder 'app' \
             with you"
        );
        assert_eq!(requested(&mut sent), [kept_id, lost_id]);
        assert_eq!(
            step_notes(&mut events),
            [
                (
                    false,
                    "Plan run r1: step lost sent again to peer, which came back without it".into()
                ),
                (
                    true,
                    "Plan run r1: step moved not sent again to peer, which came back without it: \
                     peer shares no folder 'app' with you"
                        .into()
                ),
            ]
        );

        // It says something of the step sent to it again: that sending reached it (#3219).
        boss.inner.progress_from(
            peer,
            lost_id,
            Progress::new(Phase::Running, "the model is working"),
        );
        let mut sent = back(3, Some(&[kept_id]));
        let error = lost.reply.try_recv().unwrap().unwrap_err();
        assert_eq!(error, "peer came back without it a second time");
        assert_eq!(requested(&mut sent), [kept_id]);
        assert_eq!(
            step_notes(&mut events),
            [(
                true,
                "Plan run r1: step lost not sent again to peer, which came back without it a \
                 second time"
                    .into()
            )]
        );

        let mut sent = back(4, None);
        assert_eq!(requested(&mut sent), [kept_id]);
        assert!(step_notes(&mut events).is_empty());
        assert_eq!(kept.progress.try_recv().unwrap().phase, Phase::Reconnecting);
        assert!(
            kept.progress.try_recv().is_err(),
            "no card from an older peer"
        );
        assert!(matches!(
            kept.reply.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
    }

    /// Issue #3219: a member asked to upgrade when idle restarts onto the new release before
    /// its plan step's result reached the boss. The feed says why it came back without the
    /// step, which is sent to it again. As it connects, it reports again what it said of its
    /// upgrade before its restart: that isn't another restart. A connection lost before the
    /// member said anything of the step sent to it again, such as the loser of a simultaneous
    /// dial, isn't a second time it came back without it: the step stays with it, up to a
    /// limit.
    #[tokio::test]
    async fn a_member_back_from_an_upgrade_restart_keeps_the_step_sent_to_it_again() {
        use crate::protocol::UpgradeStatus;
        let mut config = local_peer("boss");
        config.version = "0.40.0".into();
        let (boss, mut events) = Agent::bind(config).await.unwrap();
        let peer = SecretKey::generate().public();
        let on = |conn_id: u64, version: &str| {
            let sent = connected_peer(&boss, peer, conn_id);
            let mut peers = boss.inner.peers.lock().unwrap();
            let handle = peers.get_mut(&peer).unwrap();
            handle.name = "worker".into();
            handle.version = Some(version.into());
            handle.can_upgrade = true;
            sent
        };
        let mut sent = on(1, "0.39.0");
        boss.request_peer_upgrade("worker").unwrap();
        let request_id = std::iter::from_fn(|| sent.try_recv().ok())
            .find_map(|message| match message {
                Message::UpgradeRequest { request_id, .. } => Some(request_id),
                _ => None,
            })
            .unwrap();
        let report = |status| boss.inner.upgrade_status(peer, request_id, status);
        report(UpgradeStatus::Waiting {
            instead_of: None,
            now: false,
        });
        let (task, origin) = step_task("front", None);
        let mut step = boss.send_task(peer, task, origin).unwrap();
        let task_id = step.task_id();
        let back = |conn_id: u64| {
            let _lost = boss.inner.unregister(peer, conn_id - 1).unwrap();
            let sent = on(conn_id, "0.40.0");
            boss.inner
                .send_pending_again(peer, conn_id, Some(&[]), |_| true);
            sent
        };
        let again = (
            false,
            "Plan run r1: step front sent again to worker, which came back without it".to_owned(),
        );

        // Its connection drops as it restarts onto v0.40.0, and it comes back without the step.
        let mut sent = back(2);
        assert_eq!(requested(&mut sent), [task_id]);
        assert_eq!(
            step_notes(&mut events),
            [
                again.clone(),
                (
                    true,
                    "Plan run r1: worker restarted to upgrade to v0.40.0 before step front's \
                     result reached the boss"
                        .into()
                ),
            ]
        );
        // What it said before its restart, reported again: it isn't restarting.
        report(UpgradeStatus::Installing);
        report(UpgradeStatus::Installed { note: None });
        report(UpgradeStatus::Restarting);
        assert_eq!(boss.peer_upgrade_status(peer), None);
        assert!(!boss.restarts_for_upgrade("worker"));

        // That connection is lost before it said anything of the step: the step stays with it.
        for conn_id in [3, 4] {
            let mut sent = back(conn_id);
            assert!(matches!(
                step.reply.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
            assert_eq!(requested(&mut sent), [task_id]);
            assert_eq!(step_notes(&mut events), std::slice::from_ref(&again));
        }
        // Up to a limit.
        let _sent = back(5);
        let error = step.reply.try_recv().unwrap().unwrap_err();
        assert_eq!(error, "worker came back without it a second time");
    }

    /// Issue #3219: a member that comes back saying it still has the plan step sent to it
    /// again shows that sending reached it, though it said nothing else of the step: coming
    /// back without it after that is a second time, and the step isn't sent to it again.
    #[tokio::test]
    async fn a_member_back_holding_a_step_sent_again_then_back_without_it_lost_it_a_second_time() {
        let (boss, _events) = Agent::bind(local_peer("boss")).await.unwrap();
        let peer = SecretKey::generate().public();
        let _sent = connected_peer(&boss, peer, 1);
        let (task, origin) = step_task("front", None);
        let mut step = boss.send_task(peer, task, origin).unwrap();
        let task_id = step.task_id();
        let back = |conn_id: u64, held: &[u64]| {
            let _lost = boss.inner.unregister(peer, conn_id - 1).unwrap();
            let sent = connected_peer(&boss, peer, conn_id);
            boss.inner
                .send_pending_again(peer, conn_id, Some(held), |_| true);
            sent
        };

        // It comes back without the step, which is sent to it again.
        assert_eq!(requested(&mut back(2, &[])), [task_id]);
        // It comes back again, saying it has the step.
        let _sent = back(3, &[task_id]);
        assert!(matches!(
            step.reply.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        // Then without it.
        let _sent = back(4, &[]);
        let error = step.reply.try_recv().unwrap().unwrap_err();
        assert_eq!(error, "peer came back without it a second time");
    }

    /// Issue #3219: a member back on a newer release over a connection that replaces its old
    /// one, before that one was seen to drop, restarted onto an upgrade: back without its plan
    /// step, the step is sent to it again, and the feed says why.
    #[tokio::test]
    async fn a_member_back_on_a_newer_release_over_a_replacing_connection_lost_its_step() {
        let (boss, mut events) = Agent::bind(local_peer("boss")).await.unwrap();
        let peer = SecretKey::generate().public();
        let (_, _old) = register_peer_on(&boss, peer, 1, Some("0.39.0"));
        let (task, origin) = step_task("front", None);
        let step = boss.send_task(peer, task, origin).unwrap();

        let (registered, mut sent) = register_peer_on(&boss, peer, 2, Some("0.40.0"));
        assert!(matches!(registered, Registration::Replaced));
        boss.inner.send_pending_again(peer, 2, Some(&[]), |_| true);
        assert_eq!(requested(&mut sent), [step.task_id()]);
        assert_eq!(
            step_notes(&mut events),
            [
                (
                    false,
                    "Plan run r1: step front sent again to peer, which came back without it"
                        .to_owned()
                ),
                (
                    true,
                    "Plan run r1: peer restarted to upgrade to v0.40.0 before step front's \
                     result reached the boss"
                        .to_owned()
                ),
            ]
        );
    }

    /// Issue #3219: a connection's goodbye waits for its peer to have received all it was sent,
    /// such as a task's result, when this agent goes offline and stays up in standby, as when
    /// it stops to restart; else only briefly.
    #[tokio::test]
    async fn a_goodbye_waits_for_what_was_sent_when_going_offline_as_when_restarting() {
        let (worker, _events) = Agent::bind(local_peer("worker")).await.unwrap();
        let inner = &worker.inner;
        assert_eq!(inner.goodbye_wait(), Duration::from_millis(200));
        inner.controls.standby.send_replace(true);
        assert_eq!(inner.goodbye_wait(), RESULT_DRAIN);
        inner.controls.standby.send_replace(false);
        inner.upgrades.restarting.send_replace(true);
        assert_eq!(inner.goodbye_wait(), RESULT_DRAIN);
        inner.upgrades.restarting.send_replace(false);
        worker.shutdown().await;
    }

    /// Issue #3219: a connection writer's wait for a message ends once what was queued before
    /// it is written, however much is queued after it meanwhile; one that comes with nothing
    /// left to write ends at once.
    #[test]
    fn a_write_wait_ends_once_what_was_queued_before_it_is_written() {
        let mut waits = WriteWaits::default();
        let (done, mut result) = oneshot::channel();
        // Its message and one ahead of it are still queued.
        waits.add(2, done);
        let (done, mut nothing_left) = oneshot::channel();
        waits.add(0, done);
        assert_eq!(nothing_left.try_recv(), Ok(()));
        waits.wrote();
        assert_eq!(result.try_recv(), Err(oneshot::error::TryRecvError::Empty));
        // Its message is written; what was queued after it is still to write.
        waits.wrote();
        assert_eq!(result.try_recv(), Ok(()));
    }

    /// Issue #2260: a worker's hello names to a requester the tasks of its the worker holds: the
    /// ones it runs or has queued for a slot, and the ones whose results it keeps for the
    /// requester to ask again, while it keeps them. Never another requester's, whose task ids
    /// can be the same numbers.
    /// Issue #2783: an event logged after its attempt's last progress, such as its last check,
    /// reaches the requester at once, and a new attempt reports the log of the one before it as
    /// it ended before its own: neither is lost when the attempt fails, or the next replaces it.
    #[tokio::test]
    async fn an_attempts_last_logged_events_reach_the_requester_before_the_next_attempt() {
        use crate::step_activity::EventKind;
        let (worker, _events) = Agent::bind(local_peer("worker")).await.unwrap();
        let inner = &worker.inner;
        let boss = SecretKey::generate().public();
        let mut sent = connected_peer(&worker, boss, 1);
        let task = LlmTask::new(Provider::Copilot, "work");
        let _stop = inner.begin_serving(1, (boss, 9), &task, None).unwrap();
        let mut logs = || {
            let mut logs = Vec::new();
            while let Ok(message) = sent.try_recv() {
                if let Message::TaskProgress {
                    task_id: 9,
                    progress,
                } = message
                {
                    let log = progress.log.expect("each progress carries its log");
                    let texts: Vec<String> = log.lines.into_iter().map(|l| l.text).collect();
                    logs.push((log.attempt, texts));
                }
            }
            logs
        };

        inner.start_log(&boss, 9, None, Some(1));
        inner.send_progress(
            &boss,
            9,
            Progress::new(Phase::Checking, "running check test"),
        );
        assert_eq!(logs(), [(Some(1), vec![])]);
        inner.log_event(&boss, 9, EventKind::Check, Some(false), "check test failed");
        assert_eq!(logs(), [(Some(1), vec!["check test failed".to_owned()])]);
        inner.log_event(&boss, 9, EventKind::Tool, Some(false), "tool view failed");
        inner.start_log(&boss, 9, None, Some(2));
        let first = vec![
            "check test failed".to_owned(),
            "tool view failed".to_owned(),
        ];
        assert_eq!(logs(), [(Some(1), first.clone()), (Some(1), first)]);
        inner.send_progress(&boss, 9, Progress::new(Phase::Running, "attempt 2 of 2"));
        assert_eq!(logs(), [(Some(2), vec![])]);
    }

    /// Issue #2783: the events the model logged after its attempt's last report, which its live
    /// report holds back, reach the requester before its task ends, once.
    #[tokio::test]
    async fn an_attempts_unreported_events_reach_the_requester_before_its_task_ends() {
        use crate::step_activity::EventKind;
        let (worker, _events) = Agent::bind(local_peer("worker")).await.unwrap();
        let inner = &worker.inner;
        let boss = SecretKey::generate().public();
        let mut sent = connected_peer(&worker, boss, 1);
        let task = LlmTask::new(Provider::Copilot, "work");
        let _stop = inner.begin_serving(1, (boss, 9), &task, None).unwrap();
        let mut logs = || {
            let mut logs = Vec::new();
            while let Ok(message) = sent.try_recv() {
                if let Message::TaskProgress {
                    task_id: 9,
                    progress,
                } = message
                {
                    let log = progress.log.expect("each progress carries its log");
                    logs.push(log.lines.into_iter().map(|l| l.text).collect::<Vec<_>>());
                }
            }
            logs
        };

        let log = inner.start_log(&boss, 9, None, Some(1));
        inner.send_progress(
            &boss,
            9,
            Progress::new(Phase::Running, "the model is working"),
        );
        assert_eq!(logs(), [Vec::<String>::new()]);
        // The model's events, as its activity logs them, without a report.
        log.push(EventKind::Edit, None, "edited src/lib.rs (+1/−0)");
        inner.flush_log(&boss, 9);
        assert_eq!(logs(), [vec!["edited src/lib.rs (+1/−0)".to_owned()]]);
        inner.flush_log(&boss, 9);
        assert!(logs().is_empty());
    }

    #[tokio::test]
    async fn an_older_boss_gets_only_ordinary_declines_even_on_replay() {
        use crate::llm::policy::{WriteRefusal, WriteRule};
        use crate::protocol::DeclinedReview;

        let (worker, _events) = Agent::bind(local_peer("worker")).await.unwrap();
        let inner = &worker.inner;
        let boss = SecretKey::generate().public();
        let (_, mut sent) = register_peer_on(&worker, boss, 1, Some("0.56.39"));
        let task = LlmTask::new(Provider::Copilot, "ship");
        let _stop = inner.begin_serving(1, (boss, 9), &task, None).unwrap();
        let mut progress = Progress::new(Phase::PullRequest, "waiting for a person");
        let ordinary = DeclinedReview {
            thread_id: "ordinary".into(),
            comment_id: "1".into(),
            refusal: None,
        };
        progress.declined_reviews = vec![
            ordinary.clone(),
            DeclinedReview {
                thread_id: "policy".into(),
                comment_id: "2".into(),
                refusal: Some(WriteRefusal {
                    file: ".proofkin/plan-conventions.md".into(),
                    rule: WriteRule::Unnamed,
                }),
            },
        ];
        let mut declines = || match sent.try_recv().unwrap() {
            Message::TaskProgress { progress, .. } => progress.declined_reviews,
            _ => panic!("expected progress"),
        };
        inner.send_progress(&boss, 9, progress.clone());
        assert_eq!(declines(), progress.declined_reviews);
        inner.peers.lock().unwrap().get_mut(&boss).unwrap().version = Some("0.56.38".into());
        assert!(inner.begin_serving(1, (boss, 9), &task, None).is_none());
        assert_eq!(declines(), std::slice::from_ref(&ordinary));
        inner.send_progress(&boss, 9, progress);
        assert_eq!(declines(), [ordinary]);
    }

    /// Issue #3833: the warning of the checks a pull request left to CI as it opened stays in
    /// each progress its step reports, and in what a reconnected requester gets.
    #[tokio::test]
    async fn every_progress_after_the_opening_keeps_its_warning() {
        let (worker, _events) = Agent::bind(local_peer("worker")).await.unwrap();
        let inner = &worker.inner;
        let boss = SecretKey::generate().public();
        let mut sent = connected_peer(&worker, boss, 1);
        let task = LlmTask::new(Provider::Copilot, "ship");
        let _stop = inner.begin_serving(1, (boss, 9), &task, None).unwrap();
        let mut warned = |text: &str| {
            inner.send_progress(&boss, 9, Progress::new(Phase::PullRequest, text));
            match sent.try_recv() {
                Ok(Message::TaskProgress { progress, .. }) => progress.opening_warning,
                _ => panic!("no progress"),
            }
        };
        assert_eq!(warned("opening the pull request"), None);
        let warning = "`changed` timed out on this worker; CI decides.";
        inner
            .served
            .lock()
            .unwrap()
            .running
            .get_mut(&(boss, 9))
            .unwrap()
            .opening_warning = Some(warning.into());
        for text in ["pull request #7 is open", "waiting for CI"] {
            assert_eq!(warned(text).as_deref(), Some(warning), "{text}");
        }
        let kept = inner.last_progress.lock().unwrap()[&(boss, 9)].clone();
        assert_eq!(kept.opening_warning.as_deref(), Some(warning));
    }

    /// Issue #3830: once a fan-in's merge left files conflicted, each progress its step reports
    /// says how many, as what a reconnected requester gets does.
    #[tokio::test]
    async fn every_progress_after_a_fan_ins_merge_says_how_many_files_it_left_conflicted() {
        let (worker, _events) = Agent::bind(local_peer("worker")).await.unwrap();
        let inner = &worker.inner;
        let boss = SecretKey::generate().public();
        let mut sent = connected_peer(&worker, boss, 1);
        let task = LlmTask::new(Provider::Copilot, "join");
        let _stop = inner.begin_serving(1, (boss, 9), &task, None).unwrap();
        let mut said = |text: &str| {
            inner.send_progress(&boss, 9, Progress::new(Phase::Running, text));
            match sent.try_recv() {
                Ok(Message::TaskProgress { progress, .. }) => progress.conflicts,
                _ => panic!("no progress"),
            }
        };
        assert_eq!(said("starting"), None);
        inner
            .served
            .lock()
            .unwrap()
            .running
            .get_mut(&(boss, 9))
            .unwrap()
            .conflicts = Some(3);
        assert_eq!(said("working"), Some(3));
        let kept = inner.last_progress.lock().unwrap()[&(boss, 9)].clone();
        assert_eq!(kept.conflicts, Some(3));
    }

    #[tokio::test]
    async fn a_hello_names_the_tasks_the_worker_holds_for_that_requester_only() {
        let (worker, _events) = Agent::bind(local_peer("worker")).await.unwrap();
        let inner = &worker.inner;
        let (boss, other) = (
            SecretKey::generate().public(),
            SecretKey::generate().public(),
        );
        let (_, _to_boss) = register_task_peer(&worker, boss, 1);
        let (_, _to_other) = register_task_peer(&worker, other, 2);
        let task = LlmTask::new(Provider::Copilot, "work");
        let (_, step) = step_task("work", None);
        tokio::time::pause();
        // The boss's task 1 runs or waits for a slot; its step 2 and ordinary task 3 are done.
        let _runs = inner.begin_serving(1, (boss, 1), &task, None).unwrap();
        for (task_id, origin) in [(2, step.as_ref()), (3, None)] {
            let _stop = inner
                .begin_serving(1, (boss, task_id), &task, origin)
                .unwrap();
            // What its kept result says doesn't matter here.
            let result = refused_task(task_id, "kept".into());
            inner.finish_serving((boss, task_id), task.clone(), result);
        }
        // The other requester's task 4 runs, and its task 1 too.
        let _theirs = inner.begin_serving(2, (other, 4), &task, None).unwrap();
        let _same_id = inner.begin_serving(2, (other, 1), &task, None).unwrap();
        assert_eq!(inner.held_tasks(&boss), [1, 2, 3]);
        assert_eq!(inner.held_tasks(&other), [1, 4]);

        // A result it no longer keeps isn't named: an ordinary task's, then a step's after a day.
        tokio::time::advance(RECENT_RESULTS).await;
        assert_eq!(inner.held_tasks(&boss), [1, 2]);
        tokio::time::advance(STEP_RETENTION - RECENT_RESULTS).await;
        assert_eq!(inner.held_tasks(&boss), [1]);
    }

    /// Issue #2260: a plan step's grace for its member's lost connections adds up over the drops
    /// that come close together: the member coming back ends an outage, not what it used of the
    /// grace, so a member that drops and comes back over and over doesn't hold the step
    /// forever. Back for the grace or longer, it gets the whole grace again for its next drop,
    /// as for its first: a long step isn't failed for drops hours apart. Back for less, in
    /// awake time, the drops add up: the step fails once its member was away the grace in all
    /// (8 s here: 5 s, then 3 s), not another 8 s after its next drop, and its card says what
    /// is left of the grace when the connection drops again.
    #[tokio::test]
    async fn a_member_that_keeps_dropping_doesnt_hold_its_step_past_its_grace_in_all() {
        let grace = Duration::from_secs(8);
        let mut config = local_peer("boss");
        config.step_task_grace = grace;
        let (boss, _events) = Agent::bind(config).await.unwrap();
        let peer = SecretKey::generate().public();
        let _first = connected_peer(&boss, peer, 1);
        let (task, origin) = step_task("work", None);
        let mut step = boss.send_task(peer, task, origin).unwrap();
        let task_id = step.task_id();
        let lose = |conn_id: u64| {
            let reconnected = boss.inner.unregister(peer, conn_id).unwrap();
            tokio::spawn(boss.inner.clone().watch_disconnect(
                peer,
                conn_id,
                "peer".into(),
                reconnected,
            ));
        };
        // Back on connection `conn_id`, still holding it.
        let back = |conn_id: u64| {
            let sent = connected_peer(&boss, peer, conn_id);
            boss.inner
                .send_pending_again(peer, conn_id, Some(&[task_id]), |_| true);
            sent
        };
        let first_drop = "lost the connection to peer; waiting up to 8 s for it to come back";
        let still_has_it = "peer is back and still has it";

        tokio::time::pause();
        lose(1);
        // Away 5 s, counted a second at a time: back between two of them.
        tokio::time::sleep(Duration::from_millis(5500)).await;
        assert_eq!(step.progress.try_recv().unwrap().text, first_drop);
        // Back, still holding it, for longer than the grace: it goes on, and its grace is
        // whole again.
        let _second = back(2);
        assert_eq!(step.progress.try_recv().unwrap().text, still_has_it);
        tokio::time::sleep(grace * 2).await;
        assert!(
            matches!(
                step.reply.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ),
            "it goes on while its member is back"
        );
        // So its next drop is waited for as its first was: away 5 s again, past the 3 s left
        // had the two added up.
        lose(2);
        tokio::time::sleep(Duration::from_millis(5500)).await;
        assert_eq!(step.progress.try_recv().unwrap().text, first_drop);
        assert!(
            matches!(
                step.reply.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ),
            "its member has the whole grace again"
        );
        // Back for less than the grace (an hour the machine slept meanwhile doesn't count),
        // then gone again: the two drops add up.
        let _third = back(3);
        assert_eq!(step.progress.try_recv().unwrap().text, still_has_it);
        // Its wait for the grace has begun when the machine sleeps.
        tokio::task::yield_now().await;
        tokio::time::advance(HOUR).await;
        tokio::time::sleep(grace - Duration::from_secs(1)).await;
        lose(3);
        let dropped = tokio::time::Instant::now();
        let error = tokio::time::timeout(grace / 2, &mut step.reply)
            .await
            .expect("it doesn't wait another 8 s")
            .unwrap()
            .unwrap_err();
        assert!(dropped.elapsed() <= grace / 2);
        assert_eq!(
            error,
            "peer disconnected before returning a result: its connection dropped 2 times while \
             the step waited, 8 s away in all"
        );
        let again = step.progress.try_recv().unwrap().text;
        assert!(
            again.starts_with("lost the connection to peer again; waiting up to ")
                && again.ends_with(" s more for it to come back, 8 s in all"),
            "{again}"
        );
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
                    patch_too_large: false,
                    patch_undone: false,
                    patch_may_lack: false,
                    refused: false,
                    stopped: None,
                    model: None,
                    usage: None,
                    round: None,
                    model_refused: None,
                    failed_sign_ins: None,
                    quota: None,
                    timing: None,
                    answer: None,
                },
            );
        }

        tokio::time::advance(RECENT_RESULTS).await;
        assert!(inner.begin_serving(1, (peer, 1), &task, None).is_some());
        inner.unregister(peer, 1).unwrap();
        inner.expire_disconnect(peer, 1);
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

    /// Issue #5226: asked to give its tasks back, a worker gives back the one that still waits
    /// for its first slot, says so, and never starts it. One that started, and one that waits
    /// again after it did, go on.
    #[tokio::test]
    async fn a_worker_gives_back_only_a_task_that_never_started() {
        let (worker, _events) = Agent::bind(local_peer("worker")).await.unwrap();
        let inner = &worker.inner;
        let boss = SecretKey::generate().public();
        let (_, mut sent) = register_task_peer(&worker, boss, 1);
        let task = LlmTask::new(Provider::Copilot, "fix");
        let mut stops: Vec<_> = (1..=4)
            .map(|id| inner.begin_serving(1, (boss, id), &task, None).unwrap())
            .collect();
        // Two slots: tasks 1 and 2 start, 3 waits for its first slot and 4 for a later one.
        let mut places: Vec<_> = [(1, true), (2, true), (3, true), (4, false)]
            .map(|(id, first)| inner.queue_task(&boss, id, None, None, first).unwrap())
            .into();
        let started: Vec<bool> = (places.iter_mut())
            .map(|(_, ready)| ready.try_recv().is_ok())
            .collect();
        assert_eq!(started, [true, true, false, false]);

        for id in 1..=4 {
            inner.give_back((boss, id));
        }
        let mut back = Vec::new();
        while let Ok(message) = sent.try_recv() {
            if let Message::TaskProgress { task_id, progress } = message
                && progress.withdrawn
            {
                back.push(task_id);
            }
        }
        assert_eq!(back, [3]);
        let stopped: Vec<bool> = stops.iter_mut().map(|s| s.try_recv().is_ok()).collect();
        assert_eq!(stopped, [false, false, true, false]);

        drop(places.drain(..2));
        assert!(places[1].1.try_recv().is_ok(), "task 4 goes on");
        assert!(places[0].1.try_recv().is_err(), "task 3 never starts");
    }

    /// Issue #5226: a task asked back after its worker took it on, but before it joined the queue,
    /// is given back as it joins, also with a slot free: it never starts.
    #[tokio::test]
    async fn a_task_asked_back_before_it_joins_the_queue_never_starts() {
        let (worker, _events) = Agent::bind(local_peer("worker")).await.unwrap();
        let inner = &worker.inner;
        let boss = SecretKey::generate().public();
        let (_, mut sent) = register_task_peer(&worker, boss, 1);
        let task = LlmTask::new(Provider::Copilot, "fix");
        let mut stop = inner.begin_serving(1, (boss, 1), &task, None).unwrap();
        let _other = inner.begin_serving(1, (boss, 2), &task, None).unwrap();
        inner.give_back((boss, 1));
        assert!(stop.try_recv().is_err(), "it isn't in the queue yet");

        let (_place, mut ready) = inner.queue_task(&boss, 1, None, None, true).unwrap();
        assert!(ready.try_recv().is_err(), "it never starts");
        assert!(stop.try_recv().is_ok());
        let mut back = Vec::new();
        while let Ok(message) = sent.try_recv() {
            if let Message::TaskProgress { task_id, progress } = message
                && progress.withdrawn
            {
                back.push(task_id);
            }
        }
        assert_eq!(back, [1]);
        let (_place, mut ready) = inner.queue_task(&boss, 2, None, None, true).unwrap();
        assert!(ready.try_recv().is_ok(), "a slot was free");
    }

    /// Issue #4837: a task that started over without the work it was handed says so with its
    /// result, also when its requester was away for each report before and asks for it again.
    #[tokio::test]
    async fn a_kept_result_says_again_that_its_task_started_over() {
        let (worker, _events) = Agent::bind(local_peer("worker")).await.unwrap();
        let inner = &worker.inner;
        let peer = SecretKey::generate().public();
        let (_, mut answers) = register_task_peer(&worker, peer, 1);
        let task = LlmTask::new(Provider::Copilot, "go on");
        let key = (peer, 7);
        let _stop = inner.begin_serving(1, key, &task, None).unwrap();
        let why = "it conflicts with the repository";
        let refuse = |served: &mut ServedTask| served.patch_refused = Some(why.into());
        refuse(inner.served.lock().unwrap().running.get_mut(&key).unwrap());
        inner.unregister(peer, 1).unwrap();
        assert!(answers.try_recv().is_err());

        inner.finish_serving(key, task.clone(), refused_task(7, "ended".into()));
        let (_, mut answers) = register_task_peer(&worker, peer, 2);
        assert!(inner.begin_serving(2, key, &task, None).is_none());
        let Message::TaskProgress { task_id, progress } = answers.try_recv().unwrap() else {
            panic!("the report comes before the result");
        };
        assert_eq!((task_id, progress.patch_refused.as_deref()), (7, Some(why)));
        let result = answers.try_recv().unwrap();
        assert!(matches!(result, Message::TaskResult { task_id: 7, .. }));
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
                ..InUse::default()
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
                patch_too_large: false,
                patch_undone: false,
                patch_may_lack: false,
                refused: false,
                stopped: None,
                model: None,
                usage: None,
                round: None,
                model_refused: None,
                failed_sign_ins: None,
                quota: None,
                timing: None,
                answer: None,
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
                ..InUse::default()
            }
        );

        tokio::time::advance(STEP_RETENTION).await;
        assert_eq!(
            inner.in_use(),
            InUse::default(),
            "not once the step's retention ends"
        );
    }

    /// A round of a lessons repair of pull request #7, as its boss sends it (#2848).
    fn lessons_repair(round: u32) -> (LlmTask, Origin) {
        let mut task = LlmTask::new(Provider::Copilot, format!("repair it, round {round}"));
        task.pull_request = Some(Box::new(
            serde_json::from_value(serde_json::json!({
                "branch": "proofkin/lessons-1", "commit": "c0ffee", "title": "Repair",
                "update_off": true,
                "lessons": {
                    "pull": { "number": 7, "url": "https://github.com/o/r/pull/7" },
                    "file": ".proofkin/skills/dev.md", "head": "c0ffee", "round": round,
                },
            }))
            .unwrap(),
        ));
        let origin = Origin {
            repair: Some(crate::protocol::RepairOrigin { pull: 7, round }),
            ..Origin::default()
        };
        (task, origin)
    }

    /// A worker serving `boss`, connected as 1, that lost it: what it serves runs, `ended`
    /// ended with a result, and the boss's task grace ran out.
    async fn boss_gone_past_the_task_grace(
        running: &[(u64, &LlmTask, Option<&Origin>)],
        ended: &[(u64, &LlmTask, Option<&Origin>)],
    ) -> (Agent, EndpointId, Vec<oneshot::Receiver<TaskStop>>) {
        let (worker, _events) = Agent::bind(local_peer("worker")).await.unwrap();
        let boss = SecretKey::generate().public();
        let (_, _first) = register_task_peer(&worker, boss, 1);
        let inner = &worker.inner;
        let stops = running
            .iter()
            .map(|(id, task, origin)| inner.begin_serving(1, (boss, *id), task, *origin).unwrap())
            .collect();
        for (id, task, origin) in ended {
            let _stop = inner.begin_serving(1, (boss, *id), task, *origin).unwrap();
            inner.finish_serving(
                (boss, *id),
                (*task).clone(),
                refused_task(*id, "done".into()),
            );
        }
        assert!(inner.unregister(boss, 1).is_some());
        assert!(inner.report_disconnected(boss, 1, "boss"));
        inner.expire_disconnect(boss, 1);
        (worker, boss, stops)
    }

    #[tokio::test]
    async fn a_named_lessons_repair_outlives_its_bosss_restart_and_its_result_waits_to_be_collected()
     {
        let (task, origin) = lessons_repair(1);
        let (done, done_origin) = lessons_repair(2);
        let (worker, boss, mut stops) = boss_gone_past_the_task_grace(
            &[(5, &task, Some(&origin))],
            &[(6, &done, Some(&done_origin))],
        )
        .await;
        let inner = &worker.inner;
        assert!(
            matches!(
                stops[0].try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ),
            "a repair outlives its boss's task grace"
        );
        assert!(inner.served.lock().unwrap().recent.contains_key(&(boss, 6)));

        // The boss comes back, names its repairs, and rejoins them well after the grace. It
        // names the ended round's result near the end of its retention: it lasts until collected.
        tokio::time::pause();
        tokio::time::advance(REPAIR_WAIT - inner.task_grace).await;
        let (registration, mut sent) = register_task_peer(&worker, boss, 2);
        assert!(matches!(registration, Registration::New));
        inner.keep_named_steps(boss, 2, &[], &[5, 6]);
        tokio::time::sleep(inner.task_grace * 5).await;
        assert!(matches!(
            stops[0].try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(
            inner
                .begin_serving(2, (boss, 5), &task, Some(&origin))
                .is_none(),
            "the same round goes on: its model doesn't run a second time"
        );
        assert!(
            inner
                .served
                .lock()
                .unwrap()
                .running
                .contains_key(&(boss, 5))
        );
        assert!(
            inner
                .begin_serving(2, (boss, 6), &done, Some(&done_origin))
                .is_none()
        );
        assert!(
            std::iter::from_fn(|| sent.try_recv().ok())
                .any(|message| matches!(message, Message::TaskResult { task_id: 6, .. })),
            "the result of the round that ended while it was away is collected"
        );
    }

    #[tokio::test]
    async fn a_lessons_repair_its_boss_no_longer_names_stops_after_the_grace_with_its_result() {
        let (task, origin) = lessons_repair(1);
        let (done, done_origin) = lessons_repair(2);
        let (late, late_origin) = lessons_repair(3);
        let (worker, boss, mut stops) = boss_gone_past_the_task_grace(
            &[(5, &task, Some(&origin)), (7, &late, Some(&late_origin))],
            &[(6, &done, Some(&done_origin))],
        )
        .await;
        let inner = &worker.inner;

        tokio::time::pause();
        let back = tokio::time::Instant::now();
        let (_, _sent) = register_task_peer(&worker, boss, 2);
        // Kept steps of its runs don't keep a repair of the same id.
        inner.keep_named_steps(boss, 2, &[5, 6, 7], &[]);
        // A round that ends within the grace isn't kept for it either.
        inner.finish_serving((boss, 7), late.clone(), refused_task(7, "done".into()));
        let reason =
            tokio::time::timeout(inner.task_grace + Duration::from_secs(1), stops.remove(0))
                .await
                .expect("a repair its boss doesn't name stops after the grace");
        assert!(matches!(reason, Ok(TaskStop::NotReplayed)));
        assert!(back.elapsed() >= inner.task_grace);
        tokio::task::yield_now().await;
        let served = inner.served.lock().unwrap();
        assert!(
            !served.recent.contains_key(&(boss, 6)) && !served.recent.contains_key(&(boss, 7)),
            "and its result is dropped"
        );
    }

    #[tokio::test]
    async fn ordinary_tasks_and_repairs_an_older_boss_sends_still_stop_after_the_task_grace() {
        let ordinary = LlmTask::new(Provider::Copilot, "what changed?");
        // An older boss sends its repair as an ordinary task.
        let (older, _) = lessons_repair(1);
        // Only a lessons pull request's repair is kept as one.
        let (_, origin) = lessons_repair(1);
        let (worker, boss, stops) = boss_gone_past_the_task_grace(
            &[
                (1, &ordinary, None),
                (2, &older, None),
                (3, &ordinary, Some(&origin)),
            ],
            &[(4, &ordinary, None), (5, &older, None)],
        )
        .await;
        for stop in stops {
            assert!(matches!(stop.await, Ok(TaskStop::RequesterGone)));
        }
        let served = worker.inner.served.lock().unwrap();
        assert!(!served.recent.keys().any(|(p, _)| *p == boss));
    }

    #[tokio::test]
    async fn a_boss_waits_for_its_lessons_repairs_worker_as_long_as_the_worker_keeps_them() {
        let task_grace = Duration::from_secs(3);
        let mut config = local_peer("boss");
        config.task_grace = task_grace;
        let (boss, _events) = Agent::bind(config).await.unwrap();
        let worker = SecretKey::generate().public();
        let (_, _requests) = register_task_peer(&boss, worker, 1);
        let ordinary = LlmTask::new(Provider::Copilot, "what changed?");
        let mut ordinary = boss.send_task(worker, ordinary, None).unwrap();
        let (task, origin) = lessons_repair(1);
        let mut repair = boss.send_task(worker, task, Some(origin)).unwrap();

        tokio::time::pause();
        let disconnected = tokio::time::Instant::now();
        let reconnected = boss.inner.unregister(worker, 1).unwrap();
        tokio::spawn(
            boss.inner
                .clone()
                .watch_disconnect(worker, 1, "worker".into(), reconnected),
        );
        let error = tokio::time::timeout(task_grace + Duration::from_secs(1), &mut ordinary.reply)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error, "peer disconnected before returning a result");

        // The round doesn't end while its worker may still run it.
        tokio::time::sleep_until(disconnected + REPAIR_WAIT).await;
        tokio::task::yield_now().await;
        assert!(matches!(
            repair.reply.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        let error = tokio::time::timeout(task_grace + Duration::from_secs(1), &mut repair.reply)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error, "peer disconnected before returning a result");
        assert!(disconnected.elapsed() >= REPAIR_WAIT + task_grace);
    }
}
