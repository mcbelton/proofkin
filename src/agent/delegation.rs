use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Result, anyhow, bail, ensure};
use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use iroh::EndpointId;
use tokio::sync::{mpsc, oneshot, watch};

use super::chat::live_context;
use super::event_relay::EventRelay;
use super::{
    Agent, Delivered, Event, Inner, LeadCall, PeerGone, PendingTask, SendCheck, is_plan_step,
    pause, peer_control, peer_upgrade,
};
use crate::llm::LlmTask;
use crate::protocol::{Message, Origin, Phase, Progress, Rank};
use crate::pulls::RoundRequest;
use crate::pulls::reviews::Ask;
use crate::shares::ShareInfo;
use crate::worktree::MAX_PATCH_BYTES;

/// How a task sent to a peer counts as this agent's work while a restart waits (#1800): a
/// plan step, or a lessons repair round (#2848), as a step on a peer; any other is part of
/// work that counts already, such as a chat question or a check run.
fn step_on_peer(origin: Option<&Origin>) -> Option<peer_upgrade::WorkKind> {
    (is_plan_step(origin) || origin.is_some_and(|origin| origin.repair.is_some()))
        .then_some(peer_upgrade::WorkKind::StepOnPeer)
}

/// The rounds a pull request step's owner asked its peer for, which go along if the step
/// moves before they start (#3962).
struct Asked {
    /// A worker can return an unstarted request, not invent one for another peer. It takes
    /// several sent at once in its own order, or as one, so a later one replaces none.
    requests: Vec<RoundRequest>,
    /// The one of `requests` the worker says waits for a slot.
    waiting: Option<RoundRequest>,
    /// It waited, and no longer does: its round's report ends it. A pause can also stop the
    /// round before it starts, and then the request waits again.
    started: Option<RoundRequest>,
    /// What an older worker, which doesn't say what waits, may not have started.
    unsaid: Option<RoundRequest>,
    /// The request the last progress named, also while the worker is away.
    queued: Option<RoundRequest>,
}

impl Asked {
    fn new(request: Option<RoundRequest>) -> Self {
        Self {
            requests: request.into_iter().collect(),
            waiting: None,
            started: None,
            unsaid: request,
            queued: None,
        }
    }

    fn ask(&mut self, request: RoundRequest) {
        // The report of a round already asked for doesn't end the same request made again.
        self.waiting = self.waiting.filter(|&waits| !request.allows(waits));
        self.started = self.started.filter(|&ran| !request.allows(ran));
        if !self.requests.contains(&request) {
            self.requests.push(request);
        }
        self.unsaid = Some(request);
    }

    fn allows(&self, returned: RoundRequest) -> bool {
        self.requests.iter().any(|asked| asked.allows(returned))
    }

    /// Follows what `progress` says of the request, and names in it the one that waits.
    fn saw(&mut self, progress: &mut Progress) {
        if progress.phase == Phase::Reconnecting {
            progress.queued_request = self.queued;
            return;
        }
        if let Some(waits) = progress.asked_round {
            self.waiting = self.allows(waits).then_some(waits);
            self.started = None;
            progress.queued_request = Some(waits);
        } else if progress.pull.is_some() {
            // This boss's own notes on the task don't name its pull request.
            self.started = self.waiting.take().or(self.started);
            if progress.last_round.is_some()
                && let Some(ran) = self.started.take()
            {
                self.requests.retain(|asked| !asked.allows(ran));
            }
            if progress.last_round.is_some() || progress.notice.is_some() {
                self.unsaid = None;
            } else if progress.phase == Phase::Queued {
                // Older workers don't return a request on cancellation. Still tell the owner
                // which request we couldn't confirm.
                progress.queued_request = self.unsaid;
            }
        }
        self.queued = progress.queued_request;
    }
}

/// Sends `TaskCancel` to the peer if a delegated task's future is dropped before
/// the result arrives (and withdraws a local approval request).
pub(super) struct CancelOnDrop {
    pub(super) inner: Arc<Inner>,
    pub(super) peer: EndpointId,
    pub(super) task_id: u64,
    pub(super) armed: bool,
    /// See [`Delegation::timing_out`].
    pub(super) timed_out: Arc<AtomicBool>,
}

impl CancelOnDrop {
    fn carried_request(&self) -> Option<RoundRequest> {
        let pending = self.inner.pending.lock().unwrap();
        let Message::TaskRequest { task, .. } = pending.get(&self.task_id)?.request.as_ref()?
        else {
            return None;
        };
        task.pull_request
            .as_ref()?
            .takeover
            .as_ref()?
            .round
            .as_ref()?
            .pending
    }

    /// Whether the task is a team step's.
    fn team_step(&self) -> bool {
        let pending = self.inner.pending.lock().unwrap();
        let request = (pending.get(&self.task_id)).and_then(|task| task.request.as_ref());
        matches!(request, Some(Message::TaskRequest { task, .. }) if task.team.is_some())
    }

    fn pull_run(&self) -> Option<(PathBuf, String, String, crate::pulls::retry::PullWork)> {
        let profile = self.inner.pull_retries.as_ref()?;
        let peer = self
            .inner
            .trust
            .lock()
            .unwrap()
            .get(&self.peer)?
            .name
            .clone();
        let pending = self.inner.pending.lock().unwrap();
        let request = pending.get(&self.task_id)?.request.as_ref()?;
        if let Message::TaskRequest {
            task_id: _,
            task,
            origin: Some(origin),
            rank: _,
        } = request
            && let Some(ask) = &task.pull_request
        {
            let run = origin.run.clone()?;
            let step = origin.step.clone()?;
            let folder = task.share.clone();
            let branch = ask.branch.clone();
            let commit = ask.commit.clone();
            let workers = ask.workers(self.peer);
            drop(pending);
            let repo = self
                .inner
                .peers
                .lock()
                .unwrap()
                .get(&self.peer)
                .and_then(|p| p.shares.iter().find(|s| Some(&s.name) == folder.as_ref()))
                .and_then(ShareInfo::repo_parts)
                .map(|(host, slug)| crate::pulls::retry::PullRepo {
                    host: host.to_owned(),
                    slug: slug.to_owned(),
                });
            return Some((
                profile.pull_retries_dir(),
                run,
                step,
                crate::pulls::retry::PullWork {
                    peer,
                    branch,
                    commit,
                    repo,
                    workers: workers.iter().map(ToString::to_string).collect(),
                },
            ));
        }
        None
    }

    fn send_pull_retry(&self, offer: Option<u64>) -> bool {
        self.send_to_peer(Message::PullRetry {
            task_id: self.task_id,
            offer,
        })
    }

    /// Asks the peer to give the task back if it never started there (#5226), if it can.
    fn ask_back(&self) {
        let takes = {
            let peers = self.inner.peers.lock().unwrap();
            peers.get(&self.peer).is_some_and(|peer| peer.withdraws)
        };
        if takes {
            self.send_to_peer(Message::TaskWithdraw {
                task_id: self.task_id,
            });
        }
    }

    /// Asks the peer to start this pull request step's CI again now (#1367).
    fn send_pull_run_ci(&self, offer: Option<u64>) -> bool {
        self.send_to_peer(Message::PullRunCi {
            task_id: self.task_id,
            offer,
        })
    }

    /// Asks the peer to address this pull request step's review comments now (#1388).
    fn send_pull_address_reviews(&self, grant: Option<crate::pulls::retry::ReviewGrant>) -> bool {
        let peers = self.inner.peers.lock().unwrap();
        let Some(peer) = peers.get(&self.peer) else {
            return false;
        };
        // It may have reconnected with a different release since the owner asked.
        if grant.is_some() && !peer.supports_review_permissions() {
            return false;
        }
        peer.tx
            .send(Message::PullAddressReviews {
                task_id: self.task_id,
                grant,
            })
            .is_ok()
    }

    /// The relay of this pull request step's GitHub events to its peer (#2803), once its first
    /// `progress` names its pull request: none for a task this agent runs itself, while it
    /// doesn't relay events, or for a peer whose hello doesn't say it takes them
    /// (`relays_events`): an older one starts its own forward, and GitHub lets a repository
    /// have one.
    fn event_relay(&self, progress: &Progress) -> Option<EventRelay> {
        progress.pull.as_ref()?;
        let hub = self.inner.github_events.as_ref()?;
        if self.peer == self.inner.endpoint.id() {
            return None;
        }
        let takes = (self.inner.peers.lock().unwrap().get(&self.peer))
            .is_some_and(|peer| peer.relays_events);
        if !takes {
            return None;
        }
        let (branch, head) = {
            let pending = self.inner.pending.lock().unwrap();
            match pending
                .get(&self.task_id)
                .and_then(|task| task.request.as_ref())
            {
                Some(Message::TaskRequest { task, .. }) => match &task.pull_request {
                    Some(ask) => (Some(ask.branch.clone()), Some(ask.commit.clone())),
                    None => (None, None),
                },
                _ => (None, None),
            }
        };
        EventRelay::start(hub, progress, branch.as_deref(), head.as_deref())
    }

    /// Sends the peer what `relay` has for its pull request step.
    fn send_events(&self, relay: &mut EventRelay) -> bool {
        self.send_to_peer(relay.message(self.task_id))
    }

    /// Tells this agent's owner in the feed what the peer's pull request step says for it
    /// (#1367): its CI didn't start, or it pushed an empty commit to start it again.
    fn pull_notice(&self, progress: &Progress) {
        let Some(text) = &progress.notice else {
            return;
        };
        let peer = self
            .inner
            .trust
            .lock()
            .unwrap()
            .get(&self.peer)
            .map_or_else(|| self.peer.fmt_short().to_string(), |p| p.name.clone());
        let text: String = text
            .replace(char::is_control, " ")
            .chars()
            .take(600)
            .collect();
        let _ = self.inner.events.send(Event::PullRequestNotice {
            text: format!("{peer}: {text}"),
        });
    }

    /// Tells the peer whether this pull request step is paused (#1035).
    fn send_pull_pause(&self, paused: bool) -> bool {
        self.send_to_peer(Message::PullPause {
            task_id: self.task_id,
            paused,
        })
    }

    /// Tells the peer what is left of this pull request step's timeout, if it has one (#4664).
    fn send_pull_time_left(&self, left: &TimeLeft) {
        if let Some((left, merging)) = left() {
            self.send_to_peer(Message::PullTimeLeft {
                task_id: self.task_id,
                secs: left.as_secs(),
                merging_secs: merging.as_secs(),
            });
        }
    }

    fn send_to_peer(&self, message: Message) -> bool {
        self.inner
            .peers
            .lock()
            .unwrap()
            .get(&self.peer)
            .is_some_and(|peer| peer.tx.send(message).is_ok())
    }

    /// Its requester stopped it to hand it on (#1600): it holds its peer's upgrade off no more
    /// (#2898). `stops_first`: it starts again on that peer once it stopped there (#4360).
    fn handing_on(&self, stops_first: bool) {
        if let Some(task) = self.inner.pending.lock().unwrap().get_mut(&self.task_id) {
            task.pull.handed = true;
            task.pull.stops_first = stops_first;
        }
    }
}

impl Inner {
    /// Whether this agent is stopping and leaves task `task_id` running (see
    /// [`Agent::keep_on_exit`]).
    fn leaves_running(&self, task_id: u64) -> bool {
        *self.shutdown.borrow() && self.kept.lock().unwrap().contains(&task_id)
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        // A lead turn's peer may call its tools no more, whatever ended it.
        self.inner.lead.end(self.task_id);
        if !self.armed {
            return;
        }
        // A run's step this agent leaves running while it stops (see
        // [`Agent::keep_on_exit`]): the run waits for it again after the restart.
        let kept = self.inner.kept.lock().unwrap().remove(&self.task_id);
        if kept && *self.inner.shutdown.borrow() {
            return;
        }
        let remote = self.peer != self.inner.endpoint.id();
        let mut pending = self.inner.pending.lock().unwrap();
        let run = pending
            .remove(&self.task_id)
            .and_then(|task| match task.request {
                Some(Message::TaskRequest {
                    origin: Some(origin),
                    ..
                }) => origin.run,
                _ => None,
            })
            .filter(|_| remote);
        // A run's step says Cancelling… until its peer answers that it stopped (#2620). The
        // stop is kept before the pending task goes, so an answer that comes meanwhile finds
        // one or the other.
        if let Some(run) = &run {
            self.inner.stop_told(self.task_id, self.peer, run.clone());
        }
        drop(pending);
        if !remote {
            self.inner.withdraw_approval(&self.peer, self.task_id);
            return;
        }
        let told = self
            .inner
            .peers
            .lock()
            .unwrap()
            .get(&self.peer)
            .is_some_and(|handle| {
                if self.timed_out.load(Ordering::SeqCst) {
                    let _ = handle.tx.send(Message::TaskTimedOut {
                        task_id: self.task_id,
                    });
                }
                handle
                    .tx
                    .send(Message::TaskCancel {
                        task_id: self.task_id,
                    })
                    .is_ok()
            });
        // A peer not told can't answer: its stop isn't waited for.
        if !told && run.is_some() {
            self.inner.stop_forgotten(self.task_id);
        }
    }
}

/// A run's step this agent told its peer to stop, which the peer hasn't answered yet (#2620).
#[derive(Debug)]
pub(super) struct Stopping {
    peer: EndpointId,
    run: String,
    told: std::time::Instant,
}

/// How long a stop told to a peer is remembered while nobody waits for its answer.
const STOP_KEPT: Duration = Duration::from_secs(600);

/// How long a step its timeout cancelled waits for its peer's answer to the stop, which hands on
/// the work it kept (#4837), before it ends without it.
pub(crate) const LEFT_WAIT: Duration = Duration::from_secs(60);

/// The work a task its requester stopped keeps on its branch, as its peer's answer to the stop
/// hands it on (#4837).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum LeftWork {
    /// Its peer didn't hand it on, nor say whether it kept any.
    #[default]
    None,
    /// It kept none: there was nothing to commit, or its commit was refused.
    Nothing,
    /// It kept none, as it undid all of the unfinished work it was handed.
    Undone,
    /// The commit it kept, as a patch from the commit it started on.
    Patch(String),
    /// A patch over [`MAX_PATCH_BYTES`], so it wasn't sent.
    TooLarge,
    /// The commit it kept, as [`Self::Patch`] or, without one, [`Self::TooLarge`], which may lack
    /// some of the unfinished work it was handed (#4923).
    MayLack(Option<String>),
}

impl LeftWork {
    /// What a peer's answer hands on: its `patch`, empty if it kept no work, or that it was
    /// `too_large`.
    pub(super) fn answered(patch: Option<String>, too_large: bool) -> Self {
        match patch {
            Some(patch) if patch.len() > MAX_PATCH_BYTES => Self::TooLarge,
            Some(patch) if !patch.is_empty() => Self::Patch(patch),
            _ if too_large => Self::TooLarge,
            Some(_) => Self::Nothing,
            None => Self::None,
        }
    }

    /// This work, which may lack some of what its task was handed if `may_lack`.
    pub(super) fn lacking(self, may_lack: bool) -> Self {
        match self {
            Self::Patch(patch) if may_lack => Self::MayLack(Some(patch)),
            Self::TooLarge if may_lack => Self::MayLack(None),
            left => left,
        }
    }

    /// This work as if it lacked nothing, and whether it may.
    pub(crate) fn whole(self) -> (Self, bool) {
        match self {
            Self::MayLack(Some(patch)) => (Self::Patch(patch), true),
            Self::MayLack(None) => (Self::TooLarge, true),
            left => (left, false),
        }
    }
}

/// Keeps what the peer of a task hands on of its work once it is told to stop, for
/// [`LeftWatch::take`] (#4837). Dropped, nothing is kept.
pub(crate) struct LeftWatch {
    inner: Arc<Inner>,
    task_id: u64,
}

impl LeftWatch {
    /// What the task's peer handed on, once the task was told to stop: waits for its answer at
    /// most `wait`, and not for a peer that is no longer connected.
    pub(crate) async fn take(self, wait: Duration) -> LeftWork {
        let mut wake = self.inner.stops.subscribe();
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let peer = {
                let stopping = self.inner.stopping.lock().unwrap();
                stopping.get(&self.task_id).map(|s| s.peer)
            };
            let waits =
                peer.is_some_and(|peer| self.inner.peers.lock().unwrap().contains_key(&peer));
            let now = tokio::time::Instant::now();
            if !waits || now >= deadline {
                break;
            }
            // A peer that goes away doesn't wake this: look again now and then.
            let look = now + Duration::from_millis(500);
            let _ = tokio::time::timeout_at(look.min(deadline), wake.changed()).await;
        }
        let mut left = self.inner.left_work.lock().unwrap();
        left.get_mut(&self.task_id)
            .map(std::mem::take)
            .unwrap_or_default()
    }
}

impl Drop for LeftWatch {
    fn drop(&mut self) {
        self.inner.left_work.lock().unwrap().remove(&self.task_id);
    }
}

impl Agent {
    /// Keeps what the peer of task `task_id` hands on of its work once the task is told to stop.
    pub(crate) fn watch_left(&self, task_id: u64) -> LeftWatch {
        let mut left = self.inner.left_work.lock().unwrap();
        left.insert(task_id, LeftWork::None);
        LeftWatch {
            inner: self.inner.clone(),
            task_id,
        }
    }
}

impl Inner {
    /// Task `task_id` of run `run` was told to stop at `peer`.
    fn stop_told(&self, task_id: u64, peer: EndpointId, run: String) {
        let mut stopping = self.stopping.lock().unwrap();
        stopping.retain(|_, s| s.told.elapsed() < STOP_KEPT);
        stopping.insert(
            task_id,
            Stopping {
                peer,
                run,
                told: std::time::Instant::now(),
            },
        );
    }

    /// Task `task_id`'s stop could not be told to its peer: nobody waits for its answer.
    fn stop_forgotten(&self, task_id: u64) {
        if self.stopping.lock().unwrap().remove(&task_id).is_some() {
            self.stops.send_replace(());
        }
    }

    /// `peer` answered task `task_id` after it was told to stop: it has stopped, and hands on
    /// `left` of its work.
    pub(super) fn stop_answered(&self, peer: &EndpointId, task_id: u64, left: LeftWork) {
        let mut stopping = self.stopping.lock().unwrap();
        if stopping.get(&task_id).is_some_and(|s| &s.peer == peer) {
            if let Some(kept) = self.left_work.lock().unwrap().get_mut(&task_id) {
                *kept = left;
            }
            stopping.remove(&task_id);
            drop(stopping);
            self.stops.send_replace(());
        }
    }
}

impl Agent {
    /// Waits, at most `wait`, until every peer this agent told to stop a step of run `run` has
    /// answered that it stopped (#2620): until then the step says Cancelling…. A peer that is no
    /// longer connected can't answer, so it isn't waited for. Then forgets the run's stops.
    pub async fn stops_confirmed(&self, run: &str, wait: Duration) {
        let mut wake = self.inner.stops.subscribe();
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let peers: Vec<EndpointId> = self
                .inner
                .stopping
                .lock()
                .unwrap()
                .values()
                .filter(|s| s.run == run)
                .map(|s| s.peer)
                .collect();
            let waits = {
                let connected = self.inner.peers.lock().unwrap();
                peers.iter().any(|peer| connected.contains_key(peer))
            };
            if !waits {
                break;
            }
            // A peer that goes away doesn't wake this: look again now and then.
            let look = tokio::time::Instant::now() + Duration::from_millis(500);
            if tokio::time::timeout_at(look.min(deadline), wake.changed())
                .await
                .is_err()
                && tokio::time::Instant::now() >= deadline
            {
                break;
            }
        }
        self.inner
            .stopping
            .lock()
            .unwrap()
            .retain(|_, s| s.run != run);
    }
}

/// A task sent to a peer, whose result (and progress) is still to come; dropping it
/// tells the peer to stop. See [`Agent::send_task`].
pub struct Delegation {
    guard: CancelOnDrop,
    pub(super) reply: oneshot::Receiver<Result<Delivered, String>>,
    pub(super) progress: mpsc::UnboundedReceiver<Progress>,
    pause: Option<watch::Receiver<bool>>,
    /// What is left of its step's timeout (see [`Delegation::ending_within`]).
    time_left: Option<TimeLeft>,
    /// Tells it to stop, and whether to start again on the same peer (see
    /// [`Delegation::stopping`]).
    hand_over: Option<StopAsked>,
    /// Whether its caller keeps its attempts' activity logs (#2783), so it is given what its
    /// peer sends only to carry one too.
    logs: bool,
    /// The pauses and waits of its plan (see [`Delegation::withdrawn_while_held`]).
    held: Option<watch::Receiver<crate::plan::Paused>>,
}

/// The stops asked of a [`Delegation`], each with whether its task starts again on the same
/// peer.
type StopAsked = BoxStream<'static, bool>;

/// What is left of a step's timeout now, and what more while it merges its base branch in: none
/// for a step without one.
type TimeLeft = Box<dyn Fn() -> Option<(Duration, Duration)> + Send + Sync>;

/// How often a paused pull request step tells its peer again that it is paused (or, once
/// resumed, that it isn't), for a peer that reconnected or restarted meanwhile.
const PULL_PAUSE_RESEND: Duration = Duration::from_secs(10);

/// How often a held plan's step that never started asks its peer again to give it back (#5226),
/// for a peer that reconnected meanwhile.
const GIVE_BACK_RESEND: Duration = Duration::from_secs(10);

/// How often a pull request step with a timeout tells its peer what is left of it (#4664).
pub(super) const PULL_TIME_EVERY: Duration = Duration::from_secs(10);

/// How long a pull request step stopped to move waits for its peer's answer, which hands on a
/// review or CI-fix round in progress (#1600), before it moves without it.
const HANDOVER_WAIT: Duration = Duration::from_secs(60);

impl Delegation {
    /// The task's id on the wire (what the peer's log calls it).
    pub fn task_id(&self) -> u64 {
        self.guard.task_id
    }

    /// A pull request step whose peer makes no review, conflict or CI round, and doesn't
    /// merge, while `paused` is true (#1035).
    #[must_use]
    pub fn pause_with(mut self, paused: watch::Receiver<bool>) -> Self {
        self.pause = Some(paused);
        self
    }

    /// A pull request step whose peer is told, while it runs, what `left` says is left of its
    /// timeout, and what more while a round merges the base branch in: a round there ends
    /// before that, keeping what it changed (#4664).
    #[must_use]
    pub fn ending_within(
        mut self,
        left: impl Fn() -> Option<(Duration, Duration)> + Send + Sync + 'static,
    ) -> Self {
        self.time_left = Some(Box::new(left));
        self
    }

    pub(crate) fn record_review_decisions(&self, pauses: &crate::plan::RunPauses) {
        let mut pending = self.guard.inner.pending.lock().unwrap();
        if let Some(task) = pending.get_mut(&self.guard.task_id) {
            task.pull.decisions = Some(Arc::new(tokio::sync::Mutex::new(pauses.clone())));
        }
    }

    /// A pull request step its requester may stop to move (#1600): once `stop` fires, its peer
    /// is told to stop it, and [`Delegation::finish`] waits up to a minute for its answer,
    /// which hands on a review or CI-fix round in progress ([`Delivered::round`]).
    #[must_use]
    pub fn handing_over(mut self, stop: oneshot::Receiver<()>) -> Self {
        let stop = futures_util::stream::once(stop);
        self.hand_over = Some(
            stop.filter_map(|stop| std::future::ready(stop.ok().map(|()| false)))
                .boxed(),
        );
        self
    }

    /// A task its requester may stop to move it, as [`Delegation::handing_over`] says, or, when
    /// `stop` says `true`, to start it again on the same peer (#4360). Then
    /// [`Delegation::finish`] waits for its peer's answer however long it takes: it comes once
    /// the task's work there has stopped. That wait also ends once its peer comes back from a
    /// lost connection without the task, or stays away longer than the task waits for it. A
    /// `false` after it says the task moves to another peer instead, as if it had come first.
    #[must_use]
    pub(crate) fn stopping(mut self, mut stop: mpsc::UnboundedReceiver<bool>) -> Self {
        let stop = futures_util::stream::poll_fn(move |cx| stop.poll_recv(cx));
        self.hand_over = Some(stop.boxed());
        self
    }

    /// A task whose caller keeps its attempts' activity logs (#2783): [`Delegation::finish`]
    /// gives it too the progress its peer sends again only to carry one
    /// ([`Progress::log_only`]), which it leaves out otherwise.
    #[must_use]
    pub fn keeping_logs(mut self) -> Self {
        self.logs = true;
        self
    }

    /// A step's task: dropped while `ran_out` is true, its peer is told that the step's timeout
    /// stopped it, so it keeps the branch of its unfinished work for a resume (#4837).
    #[must_use]
    pub(crate) fn timing_out(mut self, ran_out: Arc<AtomicBool>) -> Self {
        self.guard.timed_out = ran_out;
        self
    }

    /// A plan's step that its peer is asked to give back while `pauses` hold the plan, unless the
    /// peer said that it started (#5226). Only the peer knows whether it has: once it says that
    /// it gave the step back unstarted, [`Delegation::finish`] ends with
    /// [`crate::plan::StepStopped`]; until then the step is followed on.
    #[must_use]
    pub(crate) fn withdrawn_while_held(mut self, pauses: &crate::plan::RunPauses) -> Self {
        self.held = Some(pauses.subscribe());
        self
    }

    /// Waits for the result, giving `on_progress` what the peer reports meanwhile.
    pub async fn finish(mut self, mut on_progress: impl FnMut(Progress)) -> Result<Delivered> {
        let mut run = self.guard.pull_run();
        let mut request = Asked::new(
            self.hand_over
                .as_ref()
                .and_then(|_| self.guard.carried_request()),
        );
        let task = self.guard.task_id;
        let mut repo = run.as_ref().and_then(|(_, _, _, work)| work.repo.clone());
        let mut last_rustc = None;
        let mut observe_ci = |progress: &Progress| {
            let logged = || progress.log.as_ref()?.ci_rustc.as_deref();
            let Some(rustc) = progress.ci_rustc.as_deref().or_else(logged) else {
                return;
            };
            if last_rustc.as_deref() == Some(rustc) || !crate::toolchain::release(rustc) {
                return;
            }
            // Identify the repository from the delegated folder, not just a peer-supplied URL.
            if repo.is_none() {
                repo = self.guard.pull_run().and_then(|(_, _, _, work)| work.repo);
            }
            if let Some(repo) = &repo
                && let Some(profile) = &self.guard.inner.pull_retries
                && progress
                    .pull
                    .as_ref()
                    .is_some_and(|p| p.in_repo(&repo.host, &repo.slug))
            {
                let saved =
                    crate::toolchain::CiHistory::remember(profile, &repo.host, &repo.slug, rustc);
                match saved {
                    Ok(()) => {
                        last_rustc = Some(rustc.to_owned());
                        let _ = self.guard.inner.events.send(Event::PeerBusy {
                            id: self.guard.peer,
                        });
                    }
                    Err(error) => eprintln!("could not keep CI's Rust version: {error:#}"),
                }
            }
        };
        let mut keep = |progress: &Progress| {
            let pull = progress.pull.as_ref()?;
            let (dir, run, step, mut work) = run.take()?;
            // A rejoined task may have started waiting before its peer connected.
            if work.repo.is_none()
                && let Some((_, _, _, latest)) = self.guard.pull_run()
            {
                work.repo = latest.repo;
            }
            match crate::pulls::retry::Watching::keep(&dir, &run, &step, task, pull, work) {
                Ok(mut watch) => {
                    let inner = self.guard.inner.clone();
                    watch.keep_asks_if(move || inner.leaves_running(task));
                    Some(watch)
                }
                Err(error) => {
                    eprintln!(
                        "could not keep the pull request for run {run}, step {step}: {error:#}"
                    );
                    None
                }
            }
        };
        let mut watch: Option<crate::pulls::retry::Watching> = None;
        let mut retry = tokio::time::interval(Duration::from_secs(1));
        let mut pause = self.pause.take();
        let mut paused_ever = false;
        let mut resend = tokio::time::interval(PULL_PAUSE_RESEND);
        let time_left = self.time_left.take();
        let mut tell_time = tokio::time::interval(PULL_TIME_EVERY);
        let mut hand_over = self.hand_over.take();
        let mut stopping = false;
        let mut handing: Option<Pin<Box<tokio::time::Sleep>>> = None;
        let logs = self.logs;
        // Its pull request's GitHub events, which this agent's forward hears for its peer
        // (#2803), and how often it tells the peer again whether that forward listens.
        let mut relay: Option<EventRelay> = None;
        let mut relay_again = tokio::time::interval(crate::protocol::PULL_EVENTS_EVERY);
        let mut received = false;
        let mut held = self.held.take();
        let mut ask_again = tokio::time::interval(GIVE_BACK_RESEND);
        let team = held.is_some() && self.guard.team_step();
        let mut queued = false;
        let mut given_back = false;
        let result = loop {
            tokio::select! {
                result = &mut self.reply => {
                    received = true;
                    break result;
                }
                Some(mut progress) = self.progress.recv() => {
                    if progress.withdrawn {
                        given_back = true;
                        if stopping {
                            continue;
                        }
                        break Ok(Err("given back before it started".to_owned()));
                    }
                    match progress.phase {
                        // Its peer may not have served it yet when it was asked, and ignored
                        // that. Only the first such report asks again at once: a peer that
                        // doesn't give the step back answers with another.
                        Phase::Queued => {
                            if !std::mem::replace(&mut queued, true) {
                                ask_again.reset_immediately();
                            }
                        }
                        Phase::Reconnecting | Phase::PeerPaused => queued = false,
                        // A lead says so as it updates its folder too, before its model has a
                        // slot to write the team plan in.
                        Phase::Running if team && !progress.drafting => {}
                        _ => held = None,
                    }
                    request.saw(&mut progress);
                    observe_ci(&progress);
                    watch = watch.or_else(|| keep(&progress));
                    if let Some(watch) = &mut watch
                        && let Err(error) = watch.observe(&progress)
                    {
                        eprintln!("could not update the pull request's actions: {error:#}");
                    }
                    match &relay {
                        Some(relay) => relay.saw(&progress),
                        None => {
                            relay = self.guard.event_relay(&progress);
                            if let Some(relay) = &mut relay {
                                self.guard.send_events(relay);
                                relay_again.reset();
                            }
                        }
                    }
                    self.guard.pull_notice(&progress);
                    if logs || !progress.log_only {
                        on_progress(progress);
                    }
                }
                _ = retry.tick(), if watch.is_some() && !stopping => {
                    if let Some(watch) = &mut watch
                        && let Err(error) = watch.send(|ask, offer| match ask {
                            Ask::Retry => {
                                let sent_retry = self.guard.send_pull_retry(offer);
                                if sent_retry {
                                    request.ask(RoundRequest::RetryReviews);
                                }
                                sent_retry
                            }
                            Ask::RunCi => self.guard.send_pull_run_ci(offer),
                        })
                    {
                        eprintln!("could not update the pull request's actions: {error:#}");
                    }
                    if let Some(watch) = &watch
                        && let Err(error) = watch.send_reviews(|grant| {
                            let asked = if grant.is_some() {
                                RoundRequest::GrantedReviews
                            } else {
                                RoundRequest::AddressReviews
                            };
                            let sent_reviews = self.guard.send_pull_address_reviews(grant);
                            if sent_reviews {
                                request.ask(asked);
                            }
                            sent_reviews
                        })
                    {
                        eprintln!("could not send the ask to address review comments: {error:#}");
                    }
                }
                changed = async { pause.as_mut().unwrap().changed().await },
                    if pause.is_some() => {
                    if changed.is_err() {
                        pause = None;
                        continue;
                    }
                    let paused = *pause.as_mut().unwrap().borrow_and_update();
                    paused_ever |= paused;
                    if paused_ever {
                        self.guard.send_pull_pause(paused);
                    }
                }
                _ = resend.tick(), if pause.is_some() => {
                    let paused = *pause.as_ref().unwrap().borrow();
                    paused_ever |= paused;
                    if paused_ever {
                        self.guard.send_pull_pause(paused);
                    }
                }
                changed = async { held.as_mut().unwrap().changed().await }, if held.is_some() => {
                    if changed.is_err() {
                        held = None;
                    } else {
                        ask_again.reset_immediately();
                    }
                }
                _ = ask_again.tick(), if held.is_some() && !stopping => {
                    if held.as_ref().unwrap().borrow().holds_plan() {
                        self.guard.ask_back();
                    }
                }
                _ = tell_time.tick(), if time_left.is_some() && !stopping => {
                    if let Some(left) = &time_left {
                        self.guard.send_pull_time_left(left);
                    }
                }
                () = EventRelay::woken(relay.as_ref()) => {
                    if let Some(relay) = &mut relay {
                        self.guard.send_events(relay);
                    }
                }
                _ = relay_again.tick(), if relay.is_some() => {
                    if let Some(relay) = &mut relay {
                        self.guard.send_events(relay);
                    }
                }
                stop = async { hand_over.as_mut().unwrap().next().await },
                    if hand_over.is_some() => {
                    let Some(again) = stop else {
                        hand_over = None;
                        continue;
                    };
                    stopping = true;
                    pause = None;
                    // Its peer stops the step and answers with what a round in progress hands
                    // on (#1600), unless it isn't connected to.
                    let cancel = Message::TaskCancel {
                        task_id: self.guard.task_id,
                    };
                    self.guard.handing_on(again);
                    let told = self.guard.send_to_peer(cancel);
                    if again {
                        // A peer that is away hears it once it is back
                        // (see `Inner::send_pending_again`).
                        continue;
                    }
                    if !told {
                        break Ok(Err("its peer isn't connected".to_owned()));
                    }
                    handing = Some(Box::pin(tokio::time::sleep(HANDOVER_WAIT)));
                }
                () = async { handing.as_mut().unwrap().await }, if handing.is_some() => {
                    break Ok(Err(format!(
                        "its peer didn't stop it within {} s",
                        HANDOVER_WAIT.as_secs()
                    )));
                }
            }
        };
        // The reply and progress use separate channels. Deliver facts already queued
        // for this task even when the reply was selected first.
        while let Ok(mut progress) = self.progress.try_recv() {
            if progress.withdrawn {
                given_back = true;
                continue;
            }
            request.saw(&mut progress);
            observe_ci(&progress);
            watch = watch.or_else(|| keep(&progress));
            if let Some(watch) = &mut watch {
                watch.answered(&progress);
            }
            self.guard.pull_notice(&progress);
            if logs || !progress.log_only {
                on_progress(progress);
            }
        }
        if let Some(mut watch) = watch {
            match watch.finish() {
                Ok(Some(progress)) => {
                    self.guard.pull_notice(&progress);
                    on_progress(progress);
                }
                Ok(None) => {}
                Err(error) => eprintln!("could not close the pull request's actions: {error:#}"),
            }
        }
        // A failed send or timed-out handover still needs CancelOnDrop to remove the
        // pending task so a reconnect cannot replay it.
        self.guard.armed = !received;
        if given_back && !stopping {
            return Err(crate::plan::StepStopped.into());
        }
        let mut done = reply_result(result)?;
        if let Some(round) = &mut done.round
            && let Some(returned) = round.pending
        {
            round.unmatched = !request.allows(returned);
        }
        Ok(done)
    }
}

/// A pending task's reply as the caller sees it: failures from the channel mean the
/// peer is gone ([`PeerGone`]).
pub(super) fn reply_result(
    result: Result<Result<Delivered, String>, oneshot::error::RecvError>,
) -> Result<Delivered> {
    match result {
        Ok(Ok(delivered)) => Ok(delivered),
        Ok(Err(error)) => Err(anyhow::Error::new(PeerGone(error))),
        Err(_) => Err(anyhow!("delegated task was dropped")),
    }
}

impl Agent {
    /// Delegates an LLM task to a connected peer and waits for its result.
    /// Fails if the peer doesn't serve the provider, refuses the task, its checks
    /// fail, or it disconnects.
    pub async fn delegate(&self, peer: EndpointId, task: LlmTask) -> Result<String> {
        let delivered = self.delegate_verified(peer, task).await?;
        if delivered.ok {
            Ok(delivered.output)
        } else {
            Err(anyhow!("{}", delivered.output))
        }
    }

    /// Delegates a task and returns everything the peer sent back, including its
    /// signed evidence, whether the task succeeded or not. Errs only if there is no
    /// result (not connected, refused before running, disconnected).
    pub async fn delegate_verified(&self, peer: EndpointId, task: LlmTask) -> Result<Delivered> {
        self.send_task(peer, task, None)?.finish(|_| {}).await
    }

    /// Sends `peer` a task now (so it counts as this agent's work for it at once) and
    /// returns its [`Delegation`], to wait for the result and progress. `origin` says
    /// what it is part of. Fails if not connected, or the peer doesn't serve the
    /// task's provider (a team step needs none).
    pub fn send_task(
        &self,
        peer: EndpointId,
        task: LlmTask,
        origin: Option<Origin>,
    ) -> Result<Delegation> {
        self.send_task_with(peer, None, task, origin, None, Rank::default(), None)
    }

    /// [`Agent::send_task`] as task `task_id`, from [`Agent::new_task_id`]: its requester may
    /// save that id before it sends the task, to rejoin it with [`Agent::rejoin_task`] after a
    /// restart, even one before it was sent.
    pub fn send_task_as(
        &self,
        peer: EndpointId,
        task_id: u64,
        task: LlmTask,
        origin: Option<Origin>,
    ) -> Result<Delegation> {
        let rank = Rank::default();
        self.send_task_with(peer, Some(task_id), task, origin, None, rank, None)
    }

    /// [`Agent::send_task`] for a task that waits at `rank` in its peer's queue for a slot
    /// (#1839): a plan's step, at its plan's priority and its place in line.
    /// [`Agent::rank_task`] changes it while it waits. `resend` is asked before it is sent again
    /// to `peer`, once that connects again.
    pub(crate) fn send_ranked_task(
        &self,
        peer: EndpointId,
        task: LlmTask,
        origin: Option<Origin>,
        rank: Rank,
        resend: Option<SendCheck>,
    ) -> Result<Delegation> {
        self.send_task_with(peer, None, task, origin, None, rank, resend)
    }

    /// Why task `task_id` isn't sent to `peer` again, if it isn't: `resend` tells, by the
    /// allowlist as it is now. If `peer` is connected and still has it, it is told to stop it.
    pub(super) fn refused_send(
        &self,
        peer: EndpointId,
        task_id: u64,
        resend: Option<&SendCheck>,
    ) -> Option<String> {
        let why = resend?(&self.trusted())?;
        if let Some(handle) = self.inner.peers.lock().unwrap().get(&peer) {
            let _ = handle.tx.send(Message::TaskCancel { task_id });
        }
        Some(why)
    }

    /// Sends `peer` a turn of a lead session (`task.lead`), as [`Agent::send_task`] does, and
    /// returns with its [`Delegation`] the calls its model makes to the lead tools: this agent
    /// runs each under the session's rules and answers it. Calls stop when the delegation
    /// ends or is dropped. Fails if `peer` doesn't run lead turns.
    pub fn send_lead_turn(
        &self,
        peer: EndpointId,
        task: LlmTask,
        origin: Option<Origin>,
    ) -> Result<(Delegation, mpsc::UnboundedReceiver<LeadCall>)> {
        ensure!(task.lead.is_some(), "a lead turn names its session");
        let (calls, received) = mpsc::unbounded_channel();
        let rank = Rank::default();
        let delegation = self.send_task_with(peer, None, task, origin, Some(calls), rank, None)?;
        Ok((delegation, received))
    }

    /// Sends `peer` a chat question whose model may read its conversation's earlier turns with
    /// the recall tool (`task.recall`, see [`crate::chats::recall`]), as [`Agent::send_task`]
    /// does, and returns with its [`Delegation`] the calls its model makes to that tool: this
    /// agent answers each, with only what `peer` may see. Calls stop when the delegation ends
    /// or is dropped. A worker too old to offer the tool sends none.
    pub fn send_recalling_question(
        &self,
        peer: EndpointId,
        task: LlmTask,
        origin: Option<Origin>,
    ) -> Result<(Delegation, mpsc::UnboundedReceiver<LeadCall>)> {
        ensure!(
            task.question_only && task.recall && task.lead.is_none(),
            "only a chat question recalls its conversation's turns"
        );
        let (calls, received) = mpsc::unbounded_channel();
        let rank = Rank::default();
        let delegation = self.send_task_with(peer, None, task, origin, Some(calls), rank, None)?;
        Ok((delegation, received))
    }

    #[allow(clippy::too_many_arguments)]
    fn send_task_with(
        &self,
        peer: EndpointId,
        task_id: Option<u64>,
        mut task: LlmTask,
        origin: Option<Origin>,
        lead: Option<mpsc::UnboundedSender<LeadCall>>,
        rank: Rank,
        resend: Option<SendCheck>,
    ) -> Result<Delegation> {
        let work = self
            .inner
            .upgrades
            .try_work(step_on_peer(origin.as_ref()))
            .ok_or_else(|| anyhow!("{}", peer_upgrade::UPGRADING))?;
        ensure!(!self.standby(), "{}", peer_control::STANDBY);
        if !is_plan_step(origin.as_ref()) {
            self.inner.controls.admit_new_work()?;
        }
        let task_id = task_id.unwrap_or_else(|| self.inner.new_task_id());
        let (reply, rx) = oneshot::channel();
        let (progress_tx, progress) = mpsc::unbounded_channel();
        // A question follows the saved allowlist too, as chat does; the live one stays
        // locked through the send.
        if task.question_only && !self.inner.with_chat_allowlist(|allowed| allowed(&peer)) {
            bail!("That responder is unavailable. Context is unavailable.");
        }
        let trust = self.inner.trust.lock().unwrap();
        let entry = trust.get(&peer);
        if task.question_only && entry.is_none() {
            bail!("That responder is unavailable. Context is unavailable.");
        }
        let peers = self.inner.peers.lock().unwrap();
        if self.standby() {
            return Err(self.work_stopped());
        }
        let Some(handle) = peers.get(&peer) else {
            if let Some(paused) =
                entry.and_then(|p| pause::peer_pause(&p.name, p.paused, None, false, None))
            {
                return Err(paused.into());
            }
            return Err(PeerGone(format!("not connected to {}", peer.fmt_short())).into());
        };
        if let Some(paused) = handle.pause(entry.is_some_and(|p| p.paused)) {
            return Err(paused.into());
        }
        if task.runs_model() && !handle.capabilities.contains(&task.provider) {
            bail!("{} does not serve {}", handle.name, task.provider);
        }
        if task.question_only && !live_context(handle) {
            bail!("This responder cannot answer chat questions safely. Context is unavailable.");
        }
        if task.question_only && !task.m365.is_empty() {
            self.inner
                .check_chat_quote(&trust, peer, Some(handle), &task.m365)
                .map_err(anyhow::Error::msg)?;
        }
        if task.exact_effort && !handle.exact_effort {
            bail!(
                "{} can't take an exact reasoning effort. Use its default or update it.",
                handle.name
            );
        }
        if task.lead.is_some() && !handle.lead_turns {
            bail!(
                "{} doesn't run lead turns: update it to a newer Proofkin",
                handle.name
            );
        }
        if task.check_run.is_some() && !handle.check_runs {
            bail!(
                "{} doesn't run checks on demand: update it to a newer Proofkin",
                handle.name
            );
        }
        // Images go only with a task a model runs, and only to a peer whose model takes them.
        if !task.images.is_empty() {
            crate::llm::images::check_task(&task)?;
            crate::llm::images::peer_takes(
                &handle.name,
                handle.images,
                &handle.models,
                &handle.offers,
                task.provider,
                task.model.as_deref(),
            )?;
        }
        self.name_pull_retry_profile(&mut task);
        // It counts toward `peer`'s hourly quota for this agent, a pull request step's rounds
        // once (#2205).
        let step = super::quota::StepKey::of(&task, origin.as_ref());
        let request = Message::TaskRequest {
            task_id,
            task: Box::new(task),
            origin,
            rank,
        };
        if let Some(calls) = lead {
            self.inner.lead.expect(task_id, peer, calls);
        }
        self.inner.pending.lock().unwrap().insert(
            task_id,
            PendingTask {
                peer,
                work: Some(work),
                reply,
                request: Some(request.clone()),
                resend,
                progress: Some(progress_tx),
                rejoining: false,
                queued: false,
                outages: Default::default(),
                pull: Default::default(),
            },
        );
        if handle.tx.send(request).is_err() {
            self.inner.pending.lock().unwrap().remove(&task_id);
            self.inner.lead.end(task_id);
            return Err(PeerGone(format!("connection to {} closed", handle.name)).into());
        }
        self.inner.quota_sent(peer, task_id, step);
        Ok(Delegation {
            guard: CancelOnDrop {
                inner: self.inner.clone(),
                peer,
                task_id,
                armed: true,
                timed_out: Arc::default(),
            },
            reply: rx,
            progress,
            pause: None,
            time_left: None,
            hand_over: None,
            logs: false,
            held: None,
        })
    }

    /// Waits for the reply to `task_id`; dropping this future withdraws the request.
    pub(super) async fn await_reply(
        &self,
        peer: EndpointId,
        task_id: u64,
        rx: oneshot::Receiver<Result<Delivered, String>>,
    ) -> Result<Delivered> {
        // Dropping this future (e.g. the user cancels) tells the peer to stop the task.
        let mut guard = CancelOnDrop {
            inner: self.inner.clone(),
            peer,
            task_id,
            armed: true,
            timed_out: Arc::default(),
        };
        let result = rx.await;
        guard.armed = false;
        reply_result(result)
    }

    fn name_pull_retry_profile(&self, task: &mut LlmTask) {
        if let Some(ask) = &mut task.pull_request
            && let Some(profile) = &self.inner.pull_retries
        {
            ask.retry_profile = Some(profile.name.clone());
        }
    }

    /// Waits again for task `task_id`, which this agent gave `peer` before it restarted
    /// (see [`crate::plan::Resume`]): the same request goes to `peer` again, now or when
    /// it connects, and `peer` answers it as a re-sent request: it goes on with the task
    /// if it is still running it, sends the result it kept if it is done, or runs it if
    /// it has neither. Plan steps wait for the peer for the longer, awake-time grace.
    pub fn rejoin_task(
        &self,
        peer: EndpointId,
        task_id: u64,
        task: LlmTask,
        origin: Option<Origin>,
    ) -> Delegation {
        self.rejoin_checked_task(peer, task_id, task, origin, None)
    }

    /// [`Agent::rejoin_task`], unless `resend` tells why it may not go to `peer` again: the task
    /// fails, saying why. It is asked now, and each time `peer` connects again.
    pub(crate) fn rejoin_checked_task(
        &self,
        peer: EndpointId,
        task_id: u64,
        mut task: LlmTask,
        origin: Option<Origin>,
        resend: Option<SendCheck>,
    ) -> Delegation {
        self.name_pull_retry_profile(&mut task);
        self.inner.reserve_task_id(task_id);
        // Its run takes it up: it no longer needs naming to its peer (#1991), nor a repair
        // round the boss rejoins (#2848).
        self.inner.named_steps.lock().unwrap().remove(&task_id);
        self.inner.named_repairs.lock().unwrap().remove(&task_id);
        let (reply, rx) = oneshot::channel();
        let (progress_tx, progress) = mpsc::unbounded_channel();
        let mut delegation = Delegation {
            guard: CancelOnDrop {
                inner: self.inner.clone(),
                peer,
                task_id,
                armed: false,
                timed_out: Arc::default(),
            },
            reply: rx,
            progress,
            pause: None,
            time_left: None,
            hand_over: None,
            logs: false,
            held: None,
        };
        let work = match self.admit_work(step_on_peer(origin.as_ref())) {
            Ok(work) => work,
            Err(error) => {
                let _ = reply.send(Err(error.to_string()));
                return delegation;
            }
        };
        let plan_step = is_plan_step(origin.as_ref());
        if let Some(why) = self.refused_send(peer, task_id, resend.as_ref()) {
            let _ = reply.send(Err(why));
            return delegation;
        }
        let request = Message::TaskRequest {
            task_id,
            task: Box::new(task),
            origin,
            rank: Rank::default(),
        };
        let peers = self.inner.peers.lock().unwrap();
        if self.standby() {
            let _ = reply.send(Err(self.work_stopped().to_string()));
            return delegation;
        }
        let handle = peers.get(&peer);
        let rejoining = plan_step && handle.is_none();
        let pending = PendingTask {
            peer,
            work: Some(work),
            reply,
            request: Some(request.clone()),
            resend,
            progress: Some(progress_tx),
            rejoining,
            queued: false,
            outages: Default::default(),
            pull: Default::default(),
        };
        if let Some(handle) = handle {
            pending.tell_if_anew(&handle.name, task_id, handle.held.as_deref());
        }
        self.inner.pending.lock().unwrap().insert(task_id, pending);
        if let Some(handle) = handle {
            let _ = handle.tx.send(request);
        }
        drop(peers);
        if rejoining || !plan_step {
            self.inner.give_up_unless_back(peer, task_id, plan_step);
        }
        delegation.guard.armed = true;
        delegation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #2848: a lessons repair round the boss sends counts as a step on a peer while a restart
    /// waits, as a plan step does; an ordinary task counts as the work it is part of.
    #[test]
    fn a_lessons_repair_round_counts_as_a_step_on_a_peer() {
        let step = Origin {
            step: Some("build".into()),
            ..Origin::default()
        };
        let repair = Origin {
            repair: Some(crate::protocol::RepairOrigin { pull: 31, round: 2 }),
            ..Origin::default()
        };
        let step_on = Some(peer_upgrade::WorkKind::StepOnPeer);
        assert_eq!(step_on_peer(Some(&step)), step_on);
        assert_eq!(step_on_peer(Some(&repair)), step_on);
        assert_eq!(step_on_peer(Some(&Origin::default())), None);
        assert_eq!(step_on_peer(None), None);
    }

    /// Issue #3962: Try another round and Address review comments are both sent before the
    /// worker takes either. It can return either one, until that one's own round reports.
    #[test]
    fn a_later_ask_keeps_an_earlier_one_that_still_waits() {
        use RoundRequest::{AddressReviews, GrantedReviews, RetryReviews};

        let says = |waits: Option<RoundRequest>, report: Option<&str>| {
            let mut progress = Progress::new(Phase::PullRequest, "following its pull request");
            progress.pull = Some(crate::pulls::retry::PullRef {
                number: 7,
                url: "https://github.com/acme/app/pull/7".into(),
            });
            progress.asked_round = waits;
            progress.last_round = report.map(str::to_owned);
            progress
        };
        for (first, second) in [
            (RetryReviews, AddressReviews),
            (AddressReviews, RetryReviews),
            (RetryReviews, GrantedReviews),
        ] {
            let mut asked = Asked::new(None);
            asked.ask(first);
            asked.ask(second);
            assert!(asked.allows(first), "{first:?}, then {second:?}");
            assert!(asked.allows(second), "{first:?}, then {second:?}");

            asked.saw(&mut says(Some(first), None));
            asked.saw(&mut says(None, None));
            asked.saw(&mut says(None, Some("Addressed the comments")));
            assert!(!asked.allows(first), "{first:?} ran");
            assert!(asked.allows(second), "{second:?} still waits");
        }
    }

    /// Issue #5226: a held plan asks for a step back while the last its peer said is that it is
    /// queued, but only the peer's word that it never started ends it. One that started as its
    /// report was under way, and one at a peer that can't give it back, go on to their result
    /// and are never cancelled.
    #[tokio::test]
    async fn a_held_plans_queued_step_ends_only_once_its_peer_gives_it_back() {
        use crate::agent::connections::tests::connected_peer;
        use crate::plan::{RunPauses, StepStopped, Wait, WaitOn};

        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Peer {
            GivesBack,
            Started,
            CantGiveBack,
        }
        let (boss, _events) = Agent::bind(crate::agent::tests::local_peer("boss"))
            .await
            .unwrap();
        for peer in [Peer::GivesBack, Peer::Started, Peer::CantGiveBack] {
            let key = iroh::SecretKey::generate().public();
            let mut sent = connected_peer(&boss, key, 1);
            let withdraws = peer != Peer::CantGiveBack;
            (boss.inner.peers.lock().unwrap().get_mut(&key).unwrap()).withdraws = withdraws;
            let pauses = RunPauses::new(Default::default());
            let task = LlmTask::new(crate::llm::Provider::Copilot, "fix");
            let step = boss.send_task(key, task, None).unwrap();
            let id = step.task_id();
            let heard = std::cell::Cell::new(false);
            let finish = step
                .withdrawn_while_held(&pauses)
                .finish(|progress| heard.set(heard.get() || progress.phase == Phase::Queued));
            let (done, asked) = tokio::join!(finish, async {
                let says = |phase| Progress::new(phase, "said");
                boss.inner.progress_from(key, id, says(Phase::Queued));
                while !heard.get() {
                    tokio::task::yield_now().await;
                }
                pauses.wait_for(WaitOn::new(Wait::parse("#12").unwrap()));
                let asked = tokio::time::timeout(Duration::from_secs(5), async {
                    while let Some(message) = sent.recv().await {
                        if matches!(message, Message::TaskWithdraw { task_id } if task_id == id) {
                            return;
                        }
                    }
                });
                let asked = if withdraws {
                    asked.await.is_ok()
                } else {
                    drop(asked);
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    false
                };
                if peer == Peer::GivesBack {
                    boss.inner.progress_from(key, id, Progress::given_back());
                } else {
                    boss.inner.progress_from(key, id, says(Phase::Running));
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    let result = Ok(Delivered::default());
                    boss.inner.complete_pending(&key, id, result);
                }
                asked
            });
            assert_eq!(asked, withdraws, "{peer:?}");
            if peer == Peer::GivesBack {
                assert!(done.unwrap_err().is::<StepStopped>());
                continue;
            }
            assert!(done.is_ok(), "{peer:?}");
            while let Ok(message) = sent.try_recv() {
                let stops = matches!(
                    message,
                    Message::TaskCancel { .. } | Message::TaskWithdraw { .. }
                );
                assert!(!stops, "{peer:?}: {message:?}");
            }
        }
        boss.shutdown().await;
    }

    /// Issue #5226: a lead that updates its folder for a team step says that it runs before its
    /// model waits for a slot to write the team plan: its held plan still asks for the step back,
    /// until that model writes.
    #[tokio::test]
    async fn a_held_plans_team_step_is_asked_back_until_its_lead_writes_the_team_plan() {
        use crate::agent::connections::tests::connected_peer;
        use crate::plan::{RunPauses, StepStopped, Wait, WaitOn};

        let (boss, _events) = Agent::bind(crate::agent::tests::local_peer("boss"))
            .await
            .unwrap();
        for drafting in [false, true] {
            let key = iroh::SecretKey::generate().public();
            let mut sent = connected_peer(&boss, key, 1);
            (boss.inner.peers.lock().unwrap().get_mut(&key).unwrap()).withdraws = true;
            let pauses = RunPauses::new(Default::default());
            let mut task = LlmTask::new(crate::llm::Provider::Copilot, "build");
            task.team = Some(crate::team::TeamRequest {
                levels: 1,
                chain: Vec::new(),
                brief: "build".into(),
            });
            let step = boss.send_task(key, task, None).unwrap();
            let id = step.task_id();
            let heard = std::cell::Cell::new(false);
            let finish = step
                .withdrawn_while_held(&pauses)
                .finish(|progress| heard.set(heard.get() || progress.phase == Phase::Running));
            let (done, asked) = tokio::join!(finish, async {
                let says = Progress {
                    drafting,
                    ..Progress::new(Phase::Running, "said")
                };
                boss.inner.progress_from(key, id, says);
                while !heard.get() {
                    tokio::task::yield_now().await;
                }
                pauses.wait_for(WaitOn::new(Wait::parse("#12").unwrap()));
                let limit = Duration::from_millis(if drafting { 100 } else { 5000 });
                let asked = tokio::time::timeout(limit, async {
                    while let Some(message) = sent.recv().await {
                        if matches!(message, Message::TaskWithdraw { task_id } if task_id == id) {
                            return;
                        }
                    }
                });
                let asked = asked.await.is_ok();
                if drafting {
                    let result = Ok(Delivered::default());
                    boss.inner.complete_pending(&key, id, result);
                } else {
                    boss.inner.progress_from(key, id, Progress::given_back());
                }
                asked
            });
            assert_eq!(asked, !drafting);
            if drafting {
                assert!(done.is_ok());
            } else {
                assert!(done.unwrap_err().is::<StepStopped>());
            }
        }
        boss.shutdown().await;
    }

    /// Issue #5226: a peer that can't give a step back answers each ask with where the step
    /// waits. That doesn't make its held plan ask again at once, over and over.
    #[tokio::test]
    async fn a_held_plan_doesnt_ask_again_at_once_for_a_step_its_peer_keeps() {
        use crate::agent::connections::tests::connected_peer;
        use crate::plan::{RunPauses, Wait, WaitOn};

        let (boss, _events) = Agent::bind(crate::agent::tests::local_peer("boss"))
            .await
            .unwrap();
        let key = iroh::SecretKey::generate().public();
        let mut sent = connected_peer(&boss, key, 1);
        (boss.inner.peers.lock().unwrap().get_mut(&key).unwrap()).withdraws = true;
        let pauses = RunPauses::new(Default::default());
        pauses.wait_for(WaitOn::new(Wait::parse("#12").unwrap()));
        let task = LlmTask::new(crate::llm::Provider::Copilot, "fix");
        let step = boss.send_task(key, task, None).unwrap();
        let id = step.task_id();
        let (done, asks) = tokio::join!(step.withdrawn_while_held(&pauses).finish(|_| {}), async {
            let mut asks = 0;
            let keeps = async {
                while let Some(message) = sent.recv().await {
                    if matches!(message, Message::TaskWithdraw { .. }) {
                        asks += 1;
                        let waits = Progress::new(Phase::Queued, "waiting for a free slot");
                        boss.inner.progress_from(key, id, waits);
                    }
                }
            };
            let _ = tokio::time::timeout(Duration::from_millis(500), keeps).await;
            let result = Ok(Delivered::default());
            boss.inner.complete_pending(&key, id, result);
            asks
        });
        assert!(done.is_ok());
        // As it was sent, and as its peer first said that it serves it.
        assert_eq!(asks, 2);
        boss.shutdown().await;
    }

    /// Issue #3962: a peer took over a pull request with a round its owner asked for, and the
    /// step moves again. A round still waiting goes along, also after a notice or another
    /// round's report. One this boss has no record of asking for, or that already ran, doesn't,
    /// and the next peer's card says so.
    #[tokio::test]
    async fn a_waiting_request_goes_on_after_a_notice_and_an_unknown_one_is_named() {
        use crate::evidence::{Evidence, EvidenceKind};
        use crate::llm::Provider;
        use crate::pulls::retry::PullRef;
        use crate::pulls::{MovedRound, PullRequestAsk, PullTakeover};

        let (boss, _events) = Agent::bind(crate::agent::tests::local_peer("boss"))
            .await
            .unwrap();
        let key = iroh::SecretKey::generate().public();
        let _sent = crate::agent::connections::tests::connected_peer(&boss, key, 1);
        let mut next = crate::capacity::tests::peer("next", 1, 0, 0);
        next.version = Some("0.56.41".into());
        next.capabilities = vec![Provider::Copilot];
        let pull = PullRef {
            number: 7,
            url: "https://github.com/acme/app/pull/7".into(),
        };
        let returned = |unmatched| MovedRound {
            pending: Some(RoundRequest::AddressReviews),
            unmatched,
            head: "abc123".into(),
            ..MovedRound::default()
        };
        let takeover = |round: Option<MovedRound>| PullTakeover {
            pull: pull.clone(),
            signed: Evidence::new(EvidenceKind::Task, "worker", key, key, 1),
            from: "worker".into(),
            why: "it moved".into(),
            round: round.map(Box::new),
            workers: Vec::new(),
        };
        let says = |phase| {
            let mut progress = Progress::new(phase, "following its pull request");
            progress.pull = Some(pull.clone());
            progress
        };
        let following = || says(Phase::PullRequest);
        let waits = || {
            let mut progress = says(Phase::Queued);
            progress.asked_round = Some(RoundRequest::AddressReviews);
            progress
        };
        let notice = || {
            let mut progress = following();
            progress.notice = Some("CI didn't start".into());
            progress
        };
        let report = || {
            let mut progress = following();
            progress.last_round = Some("Fixed CI: `test`".into());
            progress
        };
        let unknown = "Address review comments couldn't be carried over: this agent has no \
                       record of asking worker for it";
        for (case, carried, said, lost) in [
            ("a notice", true, vec![notice(), waits()], None),
            ("another round", true, vec![report(), waits()], None),
            ("a pause", true, vec![waits(), following(), waits()], None),
            ("no record", false, vec![waits()], Some(unknown)),
            (
                "it ran",
                true,
                vec![waits(), following(), report()],
                Some(unknown),
            ),
        ] {
            let mut ask: PullRequestAsk = serde_json::from_value(serde_json::json!({
                "branch": "p2p/boss/1-1", "commit": "abc123", "title": "Ship",
            }))
            .unwrap();
            ask.takeover = Some(Box::new(takeover(carried.then(|| returned(false)))));
            let mut task = LlmTask::new(Provider::Copilot, "ship");
            task.pull_request = Some(Box::new(ask));
            let (_hand, handing) = oneshot::channel();
            let ship = boss
                .send_task(key, task, None)
                .unwrap()
                .handing_over(handing);
            let id = ship.task_id();
            let waiting = said.last().unwrap().asked_round;
            let mut named = None;
            let finish = ship.finish(|progress| named = progress.queued_request);
            // `finish` is polled first: it reads what the step carried before the peer answers.
            let (done, ()) = tokio::join!(finish, async {
                for progress in said {
                    boss.inner.progress_from(key, id, progress);
                }
                boss.inner.complete_pending(
                    &key,
                    id,
                    Ok(Delivered {
                        round: Some(Box::new(returned(false))),
                        ..Delivered::default()
                    }),
                );
            });
            assert_eq!(named, waiting, "{case}: what the card's route keeps");
            let round = *done.unwrap().round.unwrap();
            assert_eq!(round, returned(lost.is_some()), "{case}");
            let mut next_takes = takeover(Some(round));
            let note = next_takes.lost_request(&next, named);
            assert_eq!(note.as_deref(), lost, "{case}");
            assert_eq!(next_takes.round.is_none(), lost.is_some(), "{case}");
        }
        boss.shutdown().await;
    }
}
