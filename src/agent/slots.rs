use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;
use iroh::EndpointId;
use tokio::sync::oneshot;

use super::{
    CACHE_CLEAN_INTERVAL, Event, Inner, MACHINE_LOAD_INTERVAL, MAX_CONCURRENT_TASKS, PeerHandle,
    TASK_QUEUE, TaskStop, queue_full_refusal,
};
use crate::check_slots::{MACHINE_FULL, Machine, RunningTask};
use crate::llm::policy::tools::powershell_only;
use crate::plan::Priority;
use crate::profile::HonorPriority;
use crate::protocol::{
    MachineInfo, Message, Phase, Progress, QueuedTask, Rank, ResourceLimits, TaskQuota, WaitCounts,
};
use crate::shares::ShareStore;
use crate::trust::TrustStore;

/// A served task's place in the queue or in a slot, until it finishes or is cancelled.
pub(super) struct Place<'a> {
    inner: &'a Inner,
    id: TaskId,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.inner.update_slots(|slots| {
            if slots.holding.remove(&self.id).is_none() {
                slots.queue.retain(|task| task.id != self.id);
            }
        });
    }
}

/// A served task's wait outside the agent, suspended while it holds or queues for a slot.
pub(super) struct OutsideWait<'a> {
    inner: &'a Inner,
    id: TaskId,
}

impl OutsideWait<'_> {
    pub(super) fn set(&self, kind: WaitKind) {
        self.inner.update_slots(|slots| {
            slots.waiting.insert(self.id, kind);
        });
    }
}

impl Drop for OutsideWait<'_> {
    fn drop(&mut self) {
        self.inner.update_slots(|slots| {
            slots.waiting.remove(&self.id);
        });
    }
}

type TaskId = (EndpointId, u64);

struct WaitingTask {
    id: TaskId,
    /// Only editing tasks count against a folder's limit.
    folder: Option<String>,
    /// What its reports say waits, when that needs naming: a pull request step's round, as
    /// its card names it ("CI fix 1 of 3", #1670).
    what: Option<String>,
    /// When it joined the queue, counted: among tasks of its priority, the one that arrived
    /// first starts first (#1839).
    arrived: u64,
    /// Nothing of the task ran here before this wait (#5226).
    unstarted: bool,
    ready: oneshot::Sender<()>,
}

struct HeldTask {
    folder: Option<String>,
    _machine: Option<RunningTask>,
}

pub(super) enum WaitKind {
    Github,
    Owner,
    Team,
}

#[derive(Default)]
pub(super) struct Slots {
    /// The tasks waiting for a slot, in the order they start (see [`Slots::order_queue`]).
    queue: VecDeque<WaitingTask>,
    /// The tasks given back to their requesters before they started (#5226), until they are no
    /// longer served here: no slot is theirs any more.
    given_back: Vec<WaitingTask>,
    /// The tasks served here that their requesters asked back while they weren't in the queue
    /// (#5226): one that only then joins it for its first slot is given back at once.
    asked_back: HashSet<TaskId>,
    holding: HashMap<TaskId, HeldTask>,
    waiting: HashMap<TaskId, WaitKind>,
    /// The rank of each task served here, as its requester last gave it (#1839): its place in
    /// the queue whenever it waits for a slot, a pull request step's rounds too.
    ranks: HashMap<TaskId, Rank>,
    /// The requesters of the tasks served here that are the owner's own, by the one rule of
    /// #1325, as each one's last task request found it: their priority above normal counts
    /// against other requesters' tasks (#1839, see [`Slots::among_others`]).
    own: HashSet<EndpointId>,
    /// Whose priority above normal counts against other requesters' tasks: the owner's own
    /// requesters' only, unless every one's (`proofkin agent limits --honor-priority`).
    honor: HonorPriority,
    /// How many tasks joined the queue so far.
    arrivals: u64,
    pub(super) machine: Option<MachineInfo>,
    /// What holds the checks waiting on the machine, as of `machine` ([`Machine::check_holds`]).
    check_holds: Vec<String>,
    machine_load_failed: bool,
    /// Why the next task waits with a slot free, what it waits for first: the machine is short
    /// of resources, or runs as many tasks as its budget allows. Empty when neither holds it.
    held: Vec<String>,
    /// The tasks it runs at once and that may wait for a slot, as its limits set them
    /// (`proofkin agent limits --tasks --queue`); none: the defaults.
    tasks: Option<u32>,
    queue_limit: Option<u32>,
    /// What its work keeps on disk and its last cleanup, as it last measured them (#1614): its
    /// load tells them with the machine's readings.
    pub(super) housekeeping: Option<crate::housekeeping::Report>,
    /// The tools its models' shells need, as it knows them (#4895): its load tells them likewise.
    pub(super) tools: super::tool_reports::KnownTools,
}

impl Slots {
    fn task_slots(&self) -> usize {
        self.tasks.map_or(MAX_CONCURRENT_TASKS, |n| n as usize)
    }

    fn queue_limit(&self) -> usize {
        self.queue_limit.map_or(TASK_QUEUE, |n| n as usize)
    }

    /// Takes the tasks and queue its `limits` set; whether they changed.
    pub(super) fn set_limits(&mut self, limits: &ResourceLimits) -> bool {
        let changed = (self.tasks, self.queue_limit) != (limits.tasks, limits.queue);
        self.tasks = limits.tasks;
        self.queue_limit = limits.queue;
        changed
    }

    /// Adds task `id` to the queue, in its turn (see [`Slots::order_queue`]).
    fn enqueue(
        &mut self,
        id: TaskId,
        folder: Option<String>,
        what: Option<String>,
        unstarted: bool,
        ready: oneshot::Sender<()>,
    ) {
        self.arrivals += 1;
        self.queue.push_back(WaitingTask {
            id,
            folder,
            what,
            arrived: self.arrivals,
            unstarted,
            ready,
        });
        self.order_queue();
    }

    /// Puts the queue in the order its tasks start (#1839): the higher priority first, then the
    /// one that arrived first. A priority above normal counts so against other requesters'
    /// tasks only from a requester whose priority the owner honors ([`Slots::among_others`]):
    /// another requester's such task waits as normal among them. Each requester's tasks that
    /// wait at one priority among the others' take the turns they hold there in its own order:
    /// by priority, then arrival, its tasks of one priority that have a place in the order of
    /// their places. So no requester's order puts its task ahead of another requester's. A
    /// task without a rank, as an older requester sends it, is normal and has no place.
    fn order_queue(&mut self) {
        let tasks: Vec<WaitingTask> = std::mem::take(&mut self.queue).into();
        let ranks: Vec<Rank> = tasks.iter().map(|task| self.rank(&task.id)).collect();
        let peer = |at: usize| tasks[at].id.0;
        // Each requester's own order, its tasks interleaved with the others'.
        let mut requester_order: Vec<usize> = (0..tasks.len()).collect();
        requester_order.sort_by_key(|&at| (Reverse(ranks[at].priority), tasks[at].arrived));
        take_turns(
            &mut requester_order,
            |at| ranks[at].place.map(|_| (peer(at), ranks[at].priority)),
            |at| (ranks[at].place, tasks[at].arrived),
        );
        let mut in_requester_order = vec![0; tasks.len()];
        for (turn, &at) in requester_order.iter().enumerate() {
            in_requester_order[at] = turn;
        }
        // The turns, each requester's tasks taking theirs in its own order.
        let among_others: Vec<Priority> = (0..tasks.len())
            .map(|at| self.among_others(&peer(at), ranks[at].priority))
            .collect();
        let mut order: Vec<usize> = (0..tasks.len()).collect();
        order.sort_by_key(|&at| (Reverse(among_others[at]), tasks[at].arrived));
        take_turns(
            &mut order,
            |at| Some((peer(at), among_others[at])),
            |at| in_requester_order[at],
        );
        let mut tasks: Vec<Option<WaitingTask>> = tasks.into_iter().map(Some).collect();
        self.queue = order
            .into_iter()
            .filter_map(|at| tasks[at].take())
            .collect();
    }

    /// Task `id`'s rank: normal, with no place, for a task not served at one.
    fn rank(&self, id: &TaskId) -> Rank {
        self.ranks.get(id).copied().unwrap_or_default()
    }

    /// The priority a task of requester `peer` at `priority` waits at among other requesters'
    /// tasks (#1839): its own, or normal for one above normal from a requester that isn't the
    /// owner's own, unless the owner honors every requester's priority.
    fn among_others(&self, peer: &EndpointId, priority: Priority) -> Priority {
        if self.honor == HonorPriority::All || self.own.contains(peer) {
            priority
        } else {
            priority.min(Priority::Normal)
        }
    }

    /// Task `id` is served here at rank `rank`, its requester the owner's own or not (`own`):
    /// whether the queue is in a new order, that requester's tasks waiting there taking their
    /// turns as it is now.
    fn serve(&mut self, id: TaskId, rank: Rank, own: bool) -> bool {
        self.ranks.insert(id, rank);
        let changed = if own {
            self.own.insert(id.0)
        } else {
            self.own.remove(&id.0)
        };
        let queued = changed && self.queue.iter().any(|task| task.id.0 == id.0);
        if queued {
            self.order_queue();
        }
        queued
    }

    /// Takes task `id` out of the queue if nothing of it ran here yet (#5226), so that it can't
    /// start any more: whether it did.
    fn give_back(&mut self, id: &TaskId) -> bool {
        let waits = |task: &WaitingTask| task.id == *id && task.unstarted;
        let Some(task) = (self.queue.iter().position(waits)).and_then(|at| self.queue.remove(at))
        else {
            return false;
        };
        self.given_back.push(task);
        true
    }

    /// Task `id` is no longer served here.
    fn forget(&mut self, id: &TaskId) {
        self.given_back.retain(|task| task.id != *id);
        self.asked_back.remove(id);
        self.ranks.remove(id);
        if !self.ranks.keys().any(|(peer, _)| *peer == id.0) {
            self.own.remove(&id.0);
        }
    }

    /// Honors the priority above normal of `honor`'s requesters against other requesters'
    /// tasks (`proofkin agent limits --honor-priority`): whether the tasks waiting for a slot
    /// take new turns.
    pub(super) fn set_honor(&mut self, honor: HonorPriority) -> bool {
        if self.honor == honor {
            return false;
        }
        self.honor = honor;
        self.order_queue();
        !self.queue.is_empty()
    }

    /// Its requester gives task `id`, served here, rank `rank` (#1839): whether the queue is
    /// in a new order. Nothing for a task that isn't served here.
    fn rerank(&mut self, id: TaskId, rank: Rank) -> bool {
        match self.ranks.get_mut(&id) {
            Some(was) if *was != rank => {
                *was = rank;
                let queued = self.queue.iter().any(|task| task.id == id);
                if queued {
                    self.order_queue();
                }
                queued
            }
            _ => false,
        }
    }

    /// Requester `peer`'s tasks in the queue, in the order they start, each with its place in
    /// the whole queue (#1839) and whether it waits there as normal, though its priority is
    /// higher.
    fn queue_of(&self, peer: &EndpointId) -> Vec<QueuedTask> {
        self.queue
            .iter()
            .zip(1u32..)
            .filter(|(task, _)| task.id.0 == *peer)
            .map(|(task, place)| {
                let priority = self.rank(&task.id).priority;
                QueuedTask {
                    task_id: task.id.1,
                    place,
                    as_normal: self.among_others(peer, priority) < priority,
                }
            })
            .collect()
    }

    fn blocked_folder<'a>(&self, task: &'a WaitingTask, shares: &ShareStore) -> Option<&'a str> {
        let folder = task.folder.as_deref()?;
        let limit = shares.get(folder)?.task_limit?;
        let editing = self
            .holding
            .values()
            .filter(|task| task.folder.as_deref() == Some(folder))
            .count();
        (editing >= limit.get() as usize).then_some(folder)
    }

    fn fill(&mut self, shares: &ShareStore, machine: Option<&Machine>) {
        self.held.clear();
        while self.holding.len() < self.task_slots() {
            // Take the first runnable task in the queue's order without reserving a slot for a
            // blocked folder.
            let Some(index) = self
                .queue
                .iter()
                .position(|task| self.blocked_folder(task, shares).is_none())
            else {
                break;
            };
            self.held = machine.map(Machine::task_holds).unwrap_or_default();
            if !self.held.is_empty() {
                break;
            }
            let running = match machine.map(Machine::start_task) {
                None => None,
                Some(Ok(Some(running))) => Some(running),
                Some(Ok(None)) => {
                    // Another agent on this machine took the last task of its budget.
                    self.held = machine.map(Machine::task_holds).unwrap_or_default();
                    if self.held.is_empty() {
                        self.held.push(MACHINE_FULL.to_owned());
                    }
                    break;
                }
                Some(Err(error)) => {
                    eprintln!("could not track a task's machine load: {error:#}");
                    None
                }
            };
            let task = self.queue.remove(index).expect("index in the queue");
            if task.ready.send(()).is_ok() {
                self.holding.insert(
                    task.id,
                    HeldTask {
                        folder: task.folder,
                        _machine: running,
                    },
                );
            }
        }
    }

    pub(super) fn refresh_machine(&mut self, machine: Option<&Machine>) -> bool {
        let Some(machine) = machine else { return false };
        let next = match machine.load() {
            Ok(Some(load)) => {
                self.machine_load_failed = false;
                Some(load)
            }
            Ok(None) => return false,
            Err(error) => {
                if !self.machine_load_failed {
                    eprintln!("could not read machine load: {error:#}");
                    self.machine_load_failed = true;
                }
                None
            }
        };
        let check_holds = next
            .as_ref()
            .map(|load| machine.check_holds(load))
            .unwrap_or_default();
        let changed = self.machine != next || self.check_holds != check_holds;
        self.machine = next;
        self.check_holds = check_holds;
        changed
    }

    /// Whether a task held back for resources can start now, or waits for another reason.
    fn hold_changed(&self, machine: Option<&Machine>) -> bool {
        !self.queue.is_empty()
            && !self.held.is_empty()
            && machine.map(Machine::task_holds).unwrap_or_default() != self.held
    }

    fn queue_reports(&self, shares: &ShareStore, agent: &str) -> Vec<(TaskId, String)> {
        let mut agent_ahead = 0;
        let mut folder_ahead = HashMap::new();
        self.queue
            .iter()
            .map(|task| {
                let (waiting, ahead) = match self.blocked_folder(task, shares) {
                    Some(folder) => (
                        format!("waiting for folder {folder}: another task works there"),
                        folder_ahead.entry(folder).or_insert(0),
                    ),
                    None => (
                        self.held
                            .first()
                            .cloned()
                            .unwrap_or_else(|| format!("waiting for a free slot on {agent}")),
                        &mut agent_ahead,
                    ),
                };
                let place = match *ahead {
                    0 => "next in line".to_owned(),
                    1 => "1 task ahead".to_owned(),
                    n => format!("{n} tasks ahead"),
                };
                *ahead += 1;
                let text = match &task.what {
                    Some(what) => format!("{what}: {waiting} ({place})"),
                    None => format!("{waiting} ({place})"),
                };
                (task.id, text)
            })
            .collect()
    }

    pub(super) fn load_for(&self, peer: &EndpointId, serves: bool, paused: bool) -> Message {
        let yours = self
            .queue
            .iter()
            .map(|task| &task.id)
            .chain(self.holding.keys())
            .filter(|(p, _)| p == peer)
            .count();
        let mut waiting = WaitCounts::default();
        for (id, kind) in &self.waiting {
            if self.holding.contains_key(id) || self.queue.iter().any(|task| task.id == *id) {
                continue;
            }
            match kind {
                WaitKind::Github => waiting.github += 1,
                WaitKind::Owner => waiting.owner += 1,
                WaitKind::Team => waiting.team += 1,
            }
        }
        Message::Load {
            running: self.holding.len() as u32,
            queued: self.queue.len() as u32,
            slots: if serves { self.task_slots() as u32 } else { 0 },
            yours: yours as u32,
            waiting,
            paused,
            machine: self.machine.clone(),
            queue_limit: serves.then(|| self.queue_limit() as u32),
            room: None,
            machine_withheld: false,
            folders: None,
            housekeeping: self.housekeeping,
            queue: self.queue_of(peer),
            // The last fill's holds stay after the queue empties.
            queue_holds: if self.queue.is_empty() {
                Vec::new()
            } else {
                self.held.clone()
            },
            check_holds: self.check_holds.clone(),
            quota: None,
            tools: self.tools.report(),
        }
    }

    /// The editing tasks in each of `folders` (#1286): running there and waiting for it,
    /// with how many of them are `peer`'s.
    fn folder_tasks(
        &self,
        folders: &[String],
        peer: &EndpointId,
    ) -> BTreeMap<String, crate::protocol::FolderTasks> {
        folders
            .iter()
            .map(|folder| {
                let here = |task: &Option<String>| task.as_deref() == Some(folder.as_str());
                let mut tasks = crate::protocol::FolderTasks::default();
                for (id, held) in &self.holding {
                    if here(&held.folder) {
                        tasks.running += 1;
                        tasks.yours += u32::from(id.0 == *peer);
                    }
                }
                for task in &self.queue {
                    if here(&task.folder) {
                        tasks.queued += 1;
                        tasks.yours += u32::from(task.id.0 == *peer);
                    }
                }
                (folder.clone(), tasks)
            })
            .collect()
    }

    /// Whether a new task would start now: it serves and isn't paused, a slot is free past
    /// the tasks waiting, and by its last reading the machine is neither short of memory or
    /// disk space nor running as many tasks as its budget allows.
    fn has_room(&self, serves: bool, paused: bool) -> bool {
        let machine_full = self.machine.as_ref().is_some_and(|machine| {
            machine
                .task_budget
                .is_some_and(|budget| machine.tasks_running >= budget)
                || machine.under_floor().is_some()
        });
        let held = !self.held.is_empty() && !self.queue.is_empty();
        let free = self.task_slots().saturating_sub(self.holding.len());
        let drive_there = self.tools.drive_line().is_none();
        serves && !paused && drive_there && !machine_full && !held && free > self.queue.len()
    }

    /// What `peer` gets in place of [`Self::load_for`] when this machine's readings are
    /// withheld from it (#1214): its slots and whether there's room, without the machine, what
    /// it holds the queue or its checks for, what the agent's work keeps on it, or its tools,
    /// but for whether it has the PowerShell 7 its models' shell needs, and that its work drive
    /// isn't there: a task it refuses for that says so too.
    pub(super) fn load_without_machine(
        &self,
        peer: &EndpointId,
        serves: bool,
        paused: bool,
    ) -> Message {
        let mut load = self.load_for(peer, serves, paused);
        if let Message::Load {
            machine,
            room,
            machine_withheld,
            housekeeping,
            queue_holds,
            check_holds,
            tools,
            ..
        } = &mut load
        {
            *machine = None;
            *room = Some(self.has_room(serves, paused));
            *machine_withheld = true;
            *housekeeping = None;
            let powershell = tools.take().and_then(powershell_only).unwrap_or_default();
            let told: Vec<_> = self
                .tools
                .drive_line()
                .into_iter()
                .chain(powershell)
                .collect();
            *tools = (!told.is_empty()).then_some(told);
            queue_holds.clear();
            check_holds.clear();
        }
        load
    }
}

/// Puts the tasks at `turns` (each by its index, in the turns they take) of each group `group`
/// names in the turns that group's tasks hold there, in the order of `key`; a task in no group
/// keeps its turn.
fn take_turns<G: Eq + Hash, K: Ord>(
    turns: &mut [usize],
    group: impl Fn(usize) -> Option<G>,
    key: impl Fn(usize) -> K,
) {
    let mut groups: HashMap<G, Vec<usize>> = HashMap::new();
    for (turn, &at) in turns.iter().enumerate() {
        if let Some(group) = group(at) {
            groups.entry(group).or_default().push(turn);
        }
    }
    for held in groups.into_values() {
        let mut theirs: Vec<usize> = held.iter().map(|&turn| turns[turn]).collect();
        theirs.sort_by_key(|&at| key(at));
        for (turn, at) in held.into_iter().zip(theirs) {
            turns[turn] = at;
        }
    }
}

impl Inner {
    pub(super) fn wait_outside(
        &self,
        peer: &EndpointId,
        task_id: u64,
        kind: WaitKind,
    ) -> OutsideWait<'_> {
        let waiting = OutsideWait {
            inner: self,
            id: (*peer, task_id),
        };
        waiting.set(kind);
        waiting
    }

    /// Waits for an agent slot and, for editing work, room in its folder.
    pub(super) async fn take_slot(
        &self,
        peer: &EndpointId,
        task_id: u64,
        folder: Option<&str>,
    ) -> Place<'_> {
        self.wait_for_slot(peer, task_id, folder, None, false).await
    }

    /// [`Self::take_slot`] for the first slot of task `task_id`, before which nothing of it ran
    /// here: it may be given back while it waits (#5226, see [`Self::give_back`]).
    pub(super) async fn take_first_slot(&self, peer: &EndpointId, task_id: u64) -> Place<'_> {
        self.wait_for_slot(peer, task_id, None, None, true).await
    }

    /// [`Self::take_slot`] for pull request step `task_id`'s round in `folder` (`round`, as
    /// its card names it: "CI fix 1 of 3"): while it waits, its reports name the round, so its
    /// requester knows which round can't start here and may move the step (#1670).
    pub(super) async fn take_round_slot(
        &self,
        peer: &EndpointId,
        task_id: u64,
        folder: &str,
        round: &str,
        request: Option<crate::pulls::RoundRequest>,
    ) -> Place<'_> {
        let asks = request.and_then(|_| self.pull_asks(peer, task_id));
        if let Some(asks) = &asks {
            *asks.pending_round.lock().unwrap() = request;
        }
        let slot = self
            .wait_for_slot(peer, task_id, Some(folder), Some(round), false)
            .await;
        if let Some(asks) = asks {
            asks.pending_round.lock().unwrap().take();
        }
        slot
    }

    /// Why this agent's machine is loaded while one of its tasks runs (#3365): every one of its
    /// task slots is held, by others besides that task, or the machine is short of memory or
    /// disk space, or runs as many tasks as its budget allows ([`Machine::loaded`]). A round
    /// whose check timed out so waits for the machine rather than spending a try. None when it
    /// isn't, as far as it can tell.
    pub(super) fn machine_busy(&self) -> Option<String> {
        let (held, slots) = {
            let slots = self.slots.lock().unwrap();
            (slots.holding.len(), slots.task_slots())
        };
        if held > 1 && held >= slots {
            return Some(format!("all {slots} of its task slots were in use"));
        }
        self.machine.as_ref().and_then(Machine::loaded)
    }

    async fn wait_for_slot(
        &self,
        peer: &EndpointId,
        task_id: u64,
        folder: Option<&str>,
        what: Option<&str>,
        first: bool,
    ) -> Place<'_> {
        self.wait_for_drive(peer, task_id).await;
        let (place, wait) = self
            .join_queue(peer, task_id, folder, what, first, false)
            .expect("unbounded");
        wait.await
            .expect("a queued task stays until scheduled or cancelled");
        place
    }

    /// Queues a task for an agent slot and, for editing work, room in its folder; the
    /// receiver fires when it has them. It waits in its turn by the rank its requester gave it
    /// (#1839, see [`Slots::order_queue`]). Its reports name `what` waits, if given. With
    /// `bounded`, refuses a task that would wait past a full queue (`proofkin agent limits
    /// --queue`): a task's first wait here, before anything of it runs.
    pub(super) fn queue_task(
        &self,
        peer: &EndpointId,
        task_id: u64,
        folder: Option<&str>,
        what: Option<&str>,
        bounded: bool,
    ) -> Result<(Place<'_>, oneshot::Receiver<()>)> {
        self.join_queue(peer, task_id, folder, what, bounded, bounded)
    }

    /// [`Self::queue_task`], for a wait that may be the task's `first` here without being
    /// `bounded`. One asked back before its first wait is given back at once (#5226).
    fn join_queue(
        &self,
        peer: &EndpointId,
        task_id: u64,
        folder: Option<&str>,
        what: Option<&str>,
        first: bool,
        bounded: bool,
    ) -> Result<(Place<'_>, oneshot::Receiver<()>)> {
        let id = (*peer, task_id);
        let (ready, wait) = oneshot::channel();
        let mut full = None;
        self.update_slots(|slots| {
            slots.enqueue(
                id,
                folder.map(str::to_owned),
                what.map(str::to_owned),
                first,
                ready,
            );
            if first && slots.asked_back.remove(&id) && self.give_back_queued(slots, id) {
                return;
            }
            if !bounded {
                return;
            }
            slots.fill(&self.shares.lock().unwrap(), self.machine.as_ref());
            let limit = slots.queue_limit();
            if slots.queue.len() > limit && slots.queue.iter().any(|task| task.id == id) {
                slots.queue.retain(|task| task.id != id);
                full = Some((slots.queue.len(), limit));
            }
        });
        if let Some((queued, limit)) = full {
            return Err(anyhow::Error::new(crate::audit::Refusal {
                by: "queue",
                message: queue_full_refusal(&self.name, queued, limit),
            }));
        }
        Ok((Place { inner: self, id }, wait))
    }

    /// Task `id` is served here at rank `rank`, as its request gives it (#1839): normal, with
    /// no place, from an older requester. Its requester's priority above normal counts against
    /// other requesters' tasks while it is the owner's own (#1325), as it is now: its tasks
    /// waiting for a slot take new turns if that changed.
    pub(super) fn rank_served(&self, id: TaskId, rank: Rank) {
        let own = self.owns_peer(&id.0);
        let reordered = self.slots.lock().unwrap().serve(id, rank, own);
        if reordered {
            self.update_slots(|_| {});
        }
    }

    /// Its requester gives task `id`, served here, rank `rank` (#1839): waiting for a slot, it
    /// takes its new turn, and the requesters of the tasks waiting are told their places.
    pub(super) fn rerank(&self, id: TaskId, rank: Rank) {
        let reordered = self.slots.lock().unwrap().rerank(id, rank);
        if reordered {
            self.update_slots(|_| {});
        }
    }

    /// The plan of task `id`, served here, is held (#5226): if the task still waits for its first
    /// slot, it gives the task back to its requester, and tells it so. One that hasn't joined the
    /// queue yet is given back as it does. One that started goes on, whatever its requester heard
    /// last.
    pub(super) fn give_back(&self, id: TaskId) {
        self.update_slots(|slots| {
            let served = || {
                let served = self.served.lock().unwrap();
                (served.running.get(&id)).is_some_and(|task| task.cancel.is_some())
            };
            if !self.give_back_queued(slots, id) && served() {
                slots.asked_back.insert(id);
            }
        });
    }

    /// Gives task `id` back if it waits in the queue of `slots` for its first slot: whether it
    /// did.
    fn give_back_queued(&self, slots: &mut Slots, id: TaskId) -> bool {
        {
            let mut served = self.served.lock().unwrap();
            let Some(task) = served.running.get_mut(&id).filter(|t| t.cancel.is_some()) else {
                return false;
            };
            if !slots.give_back(&id) {
                return false;
            }
            task.withdrawn = true;
            task.stop(TaskStop::Requested);
        }
        self.send_progress(&id.0, id.1, Progress::given_back());
        true
    }

    /// Task `id` is no longer served here.
    pub(super) fn forget_rank(&self, id: &TaskId) {
        self.slots.lock().unwrap().forget(id);
    }

    pub(super) fn update_slots(&self, change: impl FnOnce(&mut Slots)) {
        let mut slots = self.slots.lock().unwrap();
        change(&mut slots);
        if !slots.queue.is_empty() {
            let reports = {
                let shares = self.shares.lock().unwrap();
                slots.fill(&shares, self.machine.as_ref());
                slots.queue_reports(&shares, &self.name)
            };
            for ((peer, task_id), text) in reports {
                self.send_progress(&peer, task_id, Progress::new(Phase::Queued, text));
            }
        }
        slots.refresh_machine(self.machine.as_ref());
        self.announce_load(&slots);
    }

    pub(super) fn announce_load(&self, slots: &Slots) {
        let ids: Vec<EndpointId> = self.peers.lock().unwrap().keys().copied().collect();
        let (withheld, granted, quotas) = {
            let trust = self.trust.lock().unwrap();
            let granted: HashMap<EndpointId, Vec<String>> = ids
                .iter()
                .filter_map(|id| Some((*id, self.folders_granted(&trust, id)?)))
                .collect();
            let quotas: HashMap<EndpointId, TaskQuota> = ids
                .iter()
                .filter_map(|id| Some((*id, self.quota_in(&trust, id)?)))
                .collect();
            (trust.readings_withheld(), granted, quotas)
        };
        for (peer, handle) in self.peers.lock().unwrap().iter_mut() {
            let folders = granted.get(peer).map(Vec::as_slice);
            let quota = quotas.get(peer).cloned();
            self.send_load(slots, peer, handle, withheld.contains(peer), folders, quota);
        }
    }

    /// Sends this agent's load to the connected peer `peer` alone.
    pub(super) fn announce_load_to(&self, slots: &Slots, peer: &EndpointId) {
        let (withheld, folders, quota) = {
            let trust = self.trust.lock().unwrap();
            (
                !trust.shares_machine_readings(peer),
                self.folders_granted(&trust, peer),
                self.quota_in(&trust, peer),
            )
        };
        if let Some(handle) = self.peers.lock().unwrap().get_mut(peer) {
            self.send_load(slots, peer, handle, withheld, folders.as_deref(), quota);
        }
    }

    /// The folders `peer` may run tasks in, by name, whose tasks its load reports (#1286):
    /// none when it may not delegate or this agent serves no tasks.
    fn folders_granted(&self, trust: &TrustStore, peer: &EndpointId) -> Option<Vec<String>> {
        if !self.serve_checks {
            return None;
        }
        trust
            .get(peer)
            .filter(|p| p.can_delegate && !p.shares.is_empty())
            .map(|p| p.shares.clone())
    }

    /// Sends `peer` this agent's load with its machine's readings or, to a peer they're
    /// `withheld` from (#1214), its slots and whether there's room, only when those change.
    /// It tells the tasks in each of `folders`, the folders `peer` may use, and `peer`'s hourly
    /// `quota` here (#2205).
    fn send_load(
        &self,
        slots: &Slots,
        peer: &EndpointId,
        handle: &mut PeerHandle,
        withheld: bool,
        folders: Option<&[String]>,
        quota: Option<TaskQuota>,
    ) {
        let serves = self.executor.is_some();
        let paused = self.paused.load(Ordering::Relaxed);
        let with_folders = |mut load: Message| {
            if let Message::Load {
                folders: told,
                quota: reported,
                ..
            } = &mut load
            {
                if let Some(names) = folders {
                    *told = Some(slots.folder_tasks(names, peer));
                }
                *reported = quota;
            }
            load
        };
        if !withheld {
            handle.sent_withheld_load = None;
            let _ = handle
                .tx
                .send(with_folders(slots.load_for(peer, serves, paused)));
            return;
        }
        let load = with_folders(slots.load_without_machine(peer, serves, paused));
        if handle.sent_withheld_load.as_ref() != Some(&load) {
            handle.sent_withheld_load = Some(load.clone());
            let _ = handle.tx.send(load);
        }
    }

    /// Samples the machine when `reporter` says it's time and, when it says to report, sends
    /// the samples to the connected peers that get this machine's readings (#1214): only an
    /// agent that serves reports its machine.
    fn report_telemetry(&self, reporter: &mut crate::telemetry::Reporter) {
        let Some(machine) = self.executor.as_ref().and(self.machine.as_ref()) else {
            return;
        };
        let withheld = self.trust.lock().unwrap().readings_withheld();
        if self
            .peers
            .lock()
            .unwrap()
            .keys()
            .all(|peer| withheld.contains(peer))
        {
            // No peer gets the readings: none are taken, and the first that does gets them
            // from its first tick.
            reporter.reset();
            return;
        }
        let load = self.slots.lock().unwrap().machine.clone();
        let sample = || machine.sample(load.as_ref());
        let now = tokio::time::Instant::now();
        let Some(samples) = reporter.tick(now, &machine.limits(), sample) else {
            return;
        };
        for (peer, handle) in self.peers.lock().unwrap().iter() {
            if withheld.contains(peer) {
                continue;
            }
            let _ = handle.tx.send(Message::Telemetry {
                machine: machine.id().to_owned(),
                samples: samples.clone(),
            });
        }
    }

    /// Makes this agent's tasks and checks wait by `limits` (`proofkin agent limits`).
    pub(super) fn apply_limits(&self, limits: ResourceLimits) {
        if let Some(machine) = &self.machine {
            machine.set_limits(limits);
        }
        // Checks wait for resources only in the program (see hold_work_for_resources).
        if crate::resources::admission().is_some() {
            crate::resources::set_check_limits(limits);
        }
    }

    /// How far a controlling boss may set each limit, from the owner's own `limits` and
    /// `ranges`, the default floors from the machine's `resources`.
    pub(super) fn limit_bounds(
        &self,
        owner: &ResourceLimits,
        ranges: &crate::protocol::LimitRanges,
        resources: Option<&crate::protocol::MachineResources>,
    ) -> crate::protocol::Bounds {
        match &self.machine {
            Some(machine) => machine.bounds(owner, ranges, resources),
            None => crate::protocol::Bounds::new(
                owner,
                ranges,
                resources,
                crate::check_slots::machine_tasks_env().and_then(|n| u32::try_from(n).ok()),
            ),
        }
    }

    pub(super) async fn watch_machine(self: Arc<Self>) {
        let mut shutdown = self.shutdown.subscribe();
        let cleaning = Arc::new(AtomicBool::new(false));
        let mut cleaned: Option<tokio::time::Instant> = None;
        let mut reporter = crate::telemetry::Reporter::default();
        loop {
            tokio::select! {
                _ = shutdown.wait_for(|stopping| *stopping) => return,
                () = tokio::time::sleep(MACHINE_LOAD_INTERVAL) => {}
            }
            if cleaned.is_none_or(|at| at.elapsed() >= CACHE_CLEAN_INTERVAL)
                && !cleaning.swap(true, Ordering::AcqRel)
            {
                cleaned = Some(tokio::time::Instant::now());
                let (inner, cleaning) = (self.clone(), cleaning.clone());
                tokio::task::spawn_blocking(move || {
                    let notes = inner
                        .machine
                        .as_ref()
                        .map(Machine::clean_caches)
                        .unwrap_or_default();
                    for text in notes {
                        eprintln!("{text}");
                        let _ = inner.events.send(Event::MachineNotice { text });
                    }
                    cleaning.store(false, Ordering::Release);
                });
            }
            if self.peers.lock().unwrap().is_empty() {
                reporter.reset();
                continue;
            }
            self.report_telemetry(&mut reporter);
            let held = {
                let slots = self.slots.lock().unwrap();
                slots.hold_changed(self.machine.as_ref())
            };
            if held {
                // Start the tasks held for resources the machine has again, or tell their
                // requesters the new reason they wait.
                self.update_slots(|_| {});
                continue;
            }
            let mut slots = self.slots.lock().unwrap();
            if slots.refresh_machine(self.machine.as_ref()) {
                self.announce_load(&slots);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::Duration;

    use iroh::SecretKey;

    use crate::agent::Agent;
    use crate::agent::tests::{grant, local_peer};
    use crate::shares::DATA_SHARE;

    #[tokio::test]
    async fn peers_report_check_pressure_even_without_a_task_change() {
        let home = tempfile::tempdir().unwrap();
        let mut boss = local_peer("boss");
        let mut worker = local_peer("worker");
        worker.machine_home = Some(home.path().to_path_buf());
        boss.trust
            .allow(grant("worker", worker.secret_key.public(), DATA_SHARE));
        worker
            .trust
            .allow(grant("boss", boss.secret_key.public(), DATA_SHARE));
        let (worker, _we) = Agent::bind(worker).await.unwrap();
        let (boss, _be) = Agent::bind(boss).await.unwrap();
        boss.connect(worker.addr()).await.unwrap();

        let view = &boss;
        let wait_for = |running, waiting| async move {
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if view.peers().iter().any(|peer| {
                        peer.machine.as_ref().is_some_and(|m| {
                            m.tasks_running == 0
                                && m.checks_running == running
                                && m.checks_waiting == waiting
                        })
                    }) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("the machine report reflects the check queue");
        };
        wait_for(0, 0).await;
        let slots = crate::check_slots::CheckSlots {
            home: home.path().to_path_buf(),
            limit: std::num::NonZeroUsize::MIN,
            quick_secs: 0,
            gauge: None,
        };
        let check = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let mut waiting = Box::pin(slots.acquire(|wait| {
            assert_eq!(wait, crate::check_slots::SlotWait::Queue(1));
        }));
        assert!(futures_util::poll!(&mut waiting).is_pending());
        wait_for(1, 1).await;
        drop(waiting);
        wait_for(1, 0).await;
        drop(check);
        wait_for(0, 0).await;
        boss.shutdown().await;
        worker.shutdown().await;
    }

    /// A machine whose memory is under its floor: 1.4 GiB of 16 GiB available.
    fn short_of_memory(home: &Path) -> (crate::resources::fake::Fake, Machine) {
        use crate::resources::fake::{Fake, GIB, tenths};
        let (fake, gauge) = Fake::gauge();
        fake.set(|r| r.memory = (16 * GIB, tenths(14)));
        (fake, Machine::open(home).unwrap().with_gauge(gauge))
    }

    fn queued(slots: &mut Slots, id: TaskId) -> oneshot::Receiver<()> {
        let (ready, started) = oneshot::channel();
        slots.enqueue(id, None, None, true, ready);
        started
    }

    /// Issue #1107: an agent runs as many tasks at once as its owner's `--tasks` says, and
    /// its load report carries them with its `--queue`, so the boss's card says "1/3 busy ·
    /// 2 of 10 queued"; without them it keeps the defaults.
    #[test]
    fn slots_run_the_owners_tasks_at_once_and_report_its_queue_limit() {
        let shares = ShareStore::default();
        let peer = SecretKey::generate().public();
        let mut slots = Slots::default();
        assert_eq!((slots.task_slots(), slots.queue_limit()), (2, 10));
        let limits = ResourceLimits {
            tasks: Some(3),
            queue: Some(4),
            ..ResourceLimits::default()
        };
        assert!(slots.set_limits(&limits));
        assert!(!slots.set_limits(&limits), "unchanged");
        let mut started: Vec<_> = (1..=5).map(|n| queued(&mut slots, (peer, n))).collect();
        slots.fill(&shares, None);
        let ran: Vec<bool> = started.iter_mut().map(|t| t.try_recv().is_ok()).collect();
        assert_eq!(ran, [true, true, true, false, false]);
        let Message::Load {
            running,
            queued,
            slots: reported,
            queue_limit,
            ..
        } = slots.load_for(&peer, true, false)
        else {
            panic!("a load report");
        };
        assert_eq!((running, queued, reported, queue_limit), (3, 2, 3, Some(4)));
        let Message::Load { queue_limit, .. } = slots.load_for(&peer, false, false) else {
            panic!("a load report");
        };
        assert_eq!(
            queue_limit, None,
            "an agent that serves no tasks has no queue"
        );

        // Fewer at once: running tasks finish, and no more start until under the new number.
        slots.set_limits(&ResourceLimits {
            tasks: Some(1),
            ..ResourceLimits::default()
        });
        slots.holding.remove(&(peer, 1));
        slots.fill(&shares, None);
        assert!(started[3].try_recv().is_err());
    }

    /// Issue #1286: an agent's load report tells each peer, for each folder that peer may
    /// use, how many editing tasks run in it or wait for it, and how many are the peer's.
    #[test]
    fn an_agent_reports_each_folders_tasks_and_how_many_are_the_peers() {
        use crate::protocol::FolderTasks;
        let boss = SecretKey::generate().public();
        let other = SecretKey::generate().public();
        let mut slots = Slots::default();
        let held = |folder: Option<&str>| HeldTask {
            folder: folder.map(str::to_owned),
            _machine: None,
        };
        slots.holding.insert((other, 1), held(Some("proofkin")));
        slots.holding.insert((boss, 2), held(None));
        let (ready, _started) = oneshot::channel();
        slots.enqueue((boss, 3), Some("proofkin".into()), None, true, ready);
        let folders = slots.folder_tasks(&["proofkin".into(), "docs".into()], &boss);
        assert_eq!(
            folders["proofkin"],
            FolderTasks {
                running: 1,
                queued: 1,
                yours: 1,
            }
        );
        assert_eq!(folders["docs"], FolderTasks::default());
        let theirs = slots.folder_tasks(&["proofkin".into()], &other);
        assert_eq!(theirs["proofkin"].yours, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_queued_task_waits_for_memory_saying_why_and_starts_when_it_clears() {
        let home = tempfile::tempdir().unwrap();
        let (fake, machine) = short_of_memory(home.path());
        let shares = ShareStore::default();
        let mut slots = Slots::default();
        let id = (SecretKey::generate().public(), 1);
        let mut started = queued(&mut slots, id);

        slots.fill(&shares, Some(&machine));
        assert!(slots.holding.is_empty());
        assert!(started.try_recv().is_err());
        assert_eq!(
            slots.queue_reports(&shares, "worker"),
            [(
                id,
                "waiting for memory: 1.4 GiB available, the floor is 2 GiB (next in line)"
                    .to_owned()
            )]
        );
        assert!(!slots.hold_changed(Some(&machine)));

        fake.set(|r| r.memory.1 = 8 << 30);
        tokio::time::advance(Duration::from_secs(30)).await;
        assert!(slots.hold_changed(Some(&machine)), "the agent looks again");
        slots.fill(&shares, Some(&machine));
        assert!(slots.holding.contains_key(&id));
        assert!(started.try_recv().is_ok());
        assert!(slots.held.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn waits_outside_a_slot_are_not_held_back_by_resources() {
        let home = tempfile::tempdir().unwrap();
        let (_fake, machine) = short_of_memory(home.path());
        let shares = ShareStore::default();
        let mut slots = Slots::default();
        let peer = SecretKey::generate().public();
        // A pull request step waiting for GitHub, a sign-off and a team's wait.
        slots.waiting.insert((peer, 1), WaitKind::Github);
        slots.waiting.insert((peer, 2), WaitKind::Owner);
        slots.waiting.insert((peer, 3), WaitKind::Team);
        slots.fill(&shares, Some(&machine));
        assert!(
            slots.held.is_empty(),
            "they hold no slot, so nothing holds them back"
        );
        assert!(!slots.hold_changed(Some(&machine)));

        // A task that needs a slot waits; the waits outside keep waiting only for their own.
        let mut started = queued(&mut slots, (peer, 4));
        slots.fill(&shares, Some(&machine));
        assert!(started.try_recv().is_err());
        assert!(!slots.held.is_empty());
        let Message::Load { waiting, .. } = slots.load_for(&peer, true, false) else {
            panic!("a load report");
        };
        assert_eq!((waiting.github, waiting.owner, waiting.team), (1, 1, 1));
        assert_eq!(slots.queue_reports(&shares, "worker").len(), 1);
    }

    /// Issue #1214: a peer this machine's readings are withheld from gets the slots and queue
    /// limit the owner's own peers get, and whether there's room, without the machine. There's
    /// none while paused, with its slots taken or with the machine short of memory.
    #[tokio::test(start_paused = true)]
    async fn a_load_without_the_machine_says_its_slots_and_whether_there_is_room() {
        use crate::resources::fake::{Fake, GIB, tenths};
        let home = tempfile::tempdir().unwrap();
        let (fake, gauge) = Fake::gauge();
        fake.set(|r| r.memory = (16 * GIB, 8 * GIB));
        let machine = Machine::open(home.path()).unwrap().with_gauge(gauge);
        let shares = ShareStore::default();
        let peer = SecretKey::generate().public();
        let mut slots = Slots::default();
        slots.refresh_machine(Some(&machine));
        assert!(slots.machine.is_some());
        let Message::Load {
            slots: reported,
            queue_limit,
            machine: sent,
            room,
            machine_withheld,
            ..
        } = slots.load_without_machine(&peer, true, false)
        else {
            panic!("a load report");
        };
        assert_eq!(
            (reported, queue_limit, sent, room, machine_withheld),
            (2, Some(10), None, Some(true), true)
        );
        let room = |slots: &Slots, paused| match slots.load_without_machine(&peer, true, paused) {
            Message::Load { room, .. } => room,
            _ => None,
        };
        assert_eq!(room(&slots, true), Some(false), "paused");
        let _started: Vec<_> = (1..=2).map(|n| queued(&mut slots, (peer, n))).collect();
        slots.fill(&shares, Some(&machine));
        assert_eq!(slots.holding.len(), 2);
        assert_eq!(room(&slots, false), Some(false), "its slots are taken");
        slots.holding.clear();
        assert_eq!(room(&slots, false), Some(true));
        fake.set(|r| r.memory.1 = tenths(14));
        tokio::time::advance(Duration::from_secs(30)).await;
        slots.refresh_machine(Some(&machine));
        assert_eq!(room(&slots, false), Some(false), "short of memory");
        // The owner's own peers get the machine itself.
        let Message::Load {
            machine: sent,
            room,
            machine_withheld,
            ..
        } = slots.load_for(&peer, true, false)
        else {
            panic!("a load report");
        };
        assert!(sent.is_some_and(|m| m.under_floor().is_some()));
        assert_eq!((room, machine_withheld), (None, false));
    }

    /// Issue #1614: an agent's load tells what its work keeps on disk and its last cleanup to
    /// the peers that get its machine's readings, and nothing of them to a peer they're
    /// withheld from (#1214).
    #[test]
    fn a_load_tells_the_footprint_and_last_cleanup_only_to_peers_that_get_the_machines_readings() {
        use crate::housekeeping::{Cleanup, Footprint, Removed, Report};
        let peer = SecretKey::generate().public();
        let mut slots = Slots::default();
        let told = |load: Message| match load {
            Message::Load {
                housekeeping,
                machine_withheld,
                ..
            } => (housekeeping, machine_withheld),
            other => panic!("a load report: {other:?}"),
        };
        assert_eq!(
            told(slots.load_for(&peer, true, false)),
            (None, false),
            "none measured yet"
        );
        let report = Report {
            at: 1_796_000_000,
            footprint: Footprint {
                worktrees: 2,
                worktree_bytes: 150 << 20,
                build_cache_bytes: 8 << 30,
                task_branches: 3,
                session_logs: 12,
                session_log_bytes: 1 << 30,
            },
            last_cleanup: Some(Cleanup {
                at: 1_795_999_000,
                session_logs: Removed {
                    count: 2,
                    bytes: 4096,
                },
                ..Cleanup::default()
            }),
        };
        slots.housekeeping = Some(report);
        assert_eq!(
            told(slots.load_for(&peer, true, false)),
            (Some(report), false)
        );
        assert_eq!(
            told(slots.load_without_machine(&peer, true, false)),
            (None, true)
        );
    }

    #[test]
    fn a_queued_task_waits_for_the_machines_task_budget_shared_with_another_agent() {
        let home = tempfile::tempdir().unwrap();
        let budget = ResourceLimits {
            machine_tasks: Some(3),
            ..ResourceLimits::default()
        };
        let (mine, other) = (
            Machine::open(home.path()).unwrap(),
            Machine::open(home.path()).unwrap(),
        );
        mine.set_limits(budget);
        other.set_limits(budget);
        let shares = ShareStore::default();
        let peer = SecretKey::generate().public();
        let (mut a, mut b) = (Slots::default(), Slots::default());
        let mut started_on_a: Vec<_> = (1..=2).map(|n| queued(&mut a, (peer, n))).collect();
        a.fill(&shares, Some(&mine));
        assert!(started_on_a.iter_mut().all(|task| task.try_recv().is_ok()));

        let mut third = queued(&mut b, (peer, 3));
        let mut fourth = queued(&mut b, (peer, 4));
        b.fill(&shares, Some(&other));
        assert!(third.try_recv().is_ok());
        assert!(fourth.try_recv().is_err(), "this agent has a slot free");
        assert_eq!(
            b.queue_reports(&shares, "worker"),
            [(
                (peer, 4),
                "waiting for a free slot on this machine: 3 of 3 in use (next in line)".to_owned()
            )]
        );
        assert!(!b.hold_changed(Some(&other)));

        // A task finishes on the other agent.
        a.holding.remove(&(peer, 1));
        assert!(b.hold_changed(Some(&other)), "the agent looks again");
        b.fill(&shares, Some(&other));
        assert!(fourth.try_recv().is_ok());
        assert!(b.held.is_empty());
    }

    /// Issue #4247: an agent's load tells what its machine holds its queue for, whoever's tasks
    /// wait: every reason, what its next task waits for first. It tells none with only tasks that
    /// wait for a folder, with nothing queued, or to a peer its machine's readings are withheld
    /// from (#1214), and none for memory an agent doesn't look at
    /// (`PROOFKIN_RESOURCE_FLOORS=off`).
    #[test]
    fn a_load_tells_what_the_machine_holds_the_queue_for() {
        let home = tempfile::tempdir().unwrap();
        let (_fake, machine) = short_of_memory(home.path());
        let budget = ResourceLimits {
            machine_tasks: Some(1),
            ..ResourceLimits::default()
        };
        machine.set_limits(budget);
        let _running = machine.start_task().unwrap().expect("the budget has room");
        let mut shares = ShareStore::default();
        shares.add("app", home.path(), crate::Access::Full).unwrap();
        shares
            .set_task_limit("app", std::num::NonZeroU32::new(1))
            .unwrap();
        let boss = SecretKey::generate().public();
        let other = SecretKey::generate().public();
        let told = |load: Message| match load {
            Message::Load { queue_holds, .. } => queue_holds,
            other => panic!("a load report: {other:?}"),
        };
        let none = Vec::<String>::new();

        // Another boss's task waits only for its folder.
        let mut slots = Slots::default();
        let in_app = HeldTask {
            folder: Some("app".into()),
            _machine: None,
        };
        slots.holding.insert((other, 1), in_app);
        let (ready, _started) = oneshot::channel();
        slots.enqueue((other, 2), Some("app".into()), None, true, ready);
        slots.fill(&shares, Some(&machine));
        assert_eq!(told(slots.load_for(&boss, true, false)), none);

        // Its next one waits for the machine.
        let _third = queued(&mut slots, (other, 3));
        slots.fill(&shares, Some(&machine));
        assert_eq!(
            told(slots.load_for(&boss, true, false)),
            [
                "waiting for memory: 1.4 GiB available, the floor is 2 GiB",
                "waiting for a free slot on this machine: 1 of 1 in use",
            ]
        );
        assert_eq!(told(slots.load_without_machine(&boss, true, false)), none);
        slots.queue.clear();
        assert_eq!(told(slots.load_for(&boss, true, false)), none);

        // An agent there that doesn't look at the memory.
        let unlooking = Machine::open(home.path()).unwrap();
        unlooking.set_limits(budget);
        let _fourth = queued(&mut slots, (other, 4));
        slots.fill(&shares, Some(&unlooking));
        assert_eq!(
            told(slots.load_for(&boss, true, false)),
            ["waiting for a free slot on this machine: 1 of 1 in use"]
        );
    }

    /// Issue #4247: a boss knows what holds a peer's queue when only another boss's task waits
    /// there, and that nothing does once that clears.
    #[tokio::test]
    async fn a_boss_hears_what_holds_another_bosss_queued_task() {
        let home = tempfile::tempdir().unwrap();
        let mut boss = local_peer("boss");
        let mut worker = local_peer("worker");
        worker.machine_home = Some(home.path().to_path_buf());
        boss.trust
            .allow(grant("worker", worker.secret_key.public(), DATA_SHARE));
        worker
            .trust
            .allow(grant("boss", boss.secret_key.public(), DATA_SHARE));
        let (worker, _we) = Agent::bind(worker).await.unwrap();
        let (boss, _be) = Agent::bind(boss).await.unwrap();
        let elsewhere = Machine::open(home.path()).unwrap();
        let running = elsewhere.start_task().unwrap().expect("no budget yet");
        worker.inner.apply_limits(ResourceLimits {
            machine_tasks: Some(1),
            ..ResourceLimits::default()
        });
        boss.connect(worker.addr()).await.unwrap();

        let (view, id) = (&boss, worker.id());
        let wait_for = |holds: &'static [&'static str]| async move {
            tokio::time::timeout(Duration::from_secs(10), async {
                while view.queue_at(&id).is_none_or(|queue| queue.holds != holds) {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("the boss knows what holds the peer's queue");
        };
        let other = SecretKey::generate().public();
        let (_place, started) = worker
            .inner
            .queue_task(&other, 1, None, None, false)
            .unwrap();
        wait_for(&["waiting for a free slot on this machine: 1 of 1 in use"]).await;
        drop(running);
        wait_for(&[]).await;
        started.await.expect("the task starts");
        boss.shutdown().await;
        worker.shutdown().await;
    }

    /// Issue #4247: a boss knows what holds the checks waiting on a peer's machine, and that
    /// nothing does once they run; a peer its readings are withheld from (#1214) isn't told.
    #[tokio::test]
    async fn a_boss_hears_what_holds_a_peers_waiting_checks() {
        let home = tempfile::tempdir().unwrap();
        let report = Machine::open(home.path()).unwrap().load().unwrap().unwrap();
        let limit = std::num::NonZeroUsize::new(report.check_slots.unwrap() as usize).unwrap();
        let mut boss = local_peer("boss");
        let mut worker = local_peer("worker");
        worker.machine_home = Some(home.path().to_path_buf());
        boss.trust
            .allow(grant("worker", worker.secret_key.public(), DATA_SHARE));
        worker
            .trust
            .allow(grant("boss", boss.secret_key.public(), DATA_SHARE));
        let (worker, _we) = Agent::bind(worker).await.unwrap();
        let (boss, _be) = Agent::bind(boss).await.unwrap();
        boss.connect(worker.addr()).await.unwrap();

        let slots = crate::check_slots::CheckSlots {
            home: home.path().to_path_buf(),
            limit,
            quick_secs: 0,
            gauge: None,
        };
        let every_slot = slots.acquire_with(None, true, |_| {}).await.unwrap();
        let waiter = tokio::spawn(async move { slots.acquire(|_| {}).await });
        let (view, id) = (&boss, worker.id());
        let wait_for = |holds: Vec<String>| async move {
            tokio::time::timeout(Duration::from_secs(10), async {
                while view
                    .queue_at(&id)
                    .is_none_or(|queue| queue.check_holds != holds)
                {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("the boss knows what holds the peer's checks");
        };
        wait_for(vec![crate::check_slots::waiting_text(limit.get())]).await;
        let withheld = {
            let slots = worker.inner.slots.lock().unwrap();
            slots.load_without_machine(&boss.id(), true, false)
        };
        let Message::Load { check_holds, .. } = withheld else {
            panic!("a load report");
        };
        assert!(check_holds.is_empty());
        drop(every_slot);
        waiter.await.unwrap().unwrap();
        wait_for(Vec::new()).await;
        boss.shutdown().await;
        worker.shutdown().await;
    }

    /// Issue #1670: while a pull request step's round waits for a slot, its reports name the
    /// round, so its requester knows which round can't start there; other tasks' say what they
    /// always did.
    #[test]
    fn a_queued_pull_request_round_names_its_round_in_its_reports() {
        let shares = ShareStore::default();
        let peer = SecretKey::generate().public();
        let mut slots = Slots::default();
        let mut running: Vec<_> = (1..=2).map(|n| queued(&mut slots, (peer, n))).collect();
        slots.fill(&shares, None);
        assert!(running.iter_mut().all(|task| task.try_recv().is_ok()));
        let (ready, _round) = oneshot::channel();
        slots.enqueue(
            (peer, 3),
            Some("app".into()),
            Some("CI fix 1 of 3".into()),
            false,
            ready,
        );
        let _task = queued(&mut slots, (peer, 4));
        assert_eq!(
            slots.queue_reports(&shares, "worker"),
            [
                (
                    (peer, 3),
                    "CI fix 1 of 3: waiting for a free slot on worker (next in line)".to_owned()
                ),
                (
                    (peer, 4),
                    "waiting for a free slot on worker (1 task ahead)".to_owned()
                ),
            ]
        );
    }

    /// Issue #1839: a worker starts the tasks waiting for its slots by priority, then by
    /// arrival; a task from an older boss, whose request has no rank, is normal. A boss's tasks
    /// of one priority take the turns they hold in the order of its places, never ahead of
    /// another boss's task. A new rank takes effect at once, only from the task's own boss, and
    /// each boss's load says where its tasks are in the whole queue.
    #[test]
    fn a_peers_queue_starts_by_priority_then_arrival() {
        let shares = ShareStore::default();
        let (boss, older) = (
            SecretKey::generate().public(),
            SecretKey::generate().public(),
        );
        let mut slots = Slots::default();
        // The owner's own boss: its priority counts against the others' tasks.
        slots.own.insert(boss);
        slots.set_limits(&ResourceLimits {
            tasks: Some(1),
            ..ResourceLimits::default()
        });
        let mut running = queued(&mut slots, (boss, 1));
        slots.fill(&shares, None);
        assert!(running.try_recv().is_ok());

        let old =
            r#"{"type":"task_request","task_id":3,"task":{"provider":"copilot","prompt":"p"}}"#;
        let Message::TaskRequest { rank: unranked, .. } = serde_json::from_str(old).unwrap() else {
            panic!("a task request");
        };
        assert_eq!(unranked, Rank::default(), "an older boss's task is normal");
        let rank = |priority, place| Rank { priority, place };
        let newer = serde_json::json!({ "priority": "critical", "place": 4 });
        assert_eq!(
            serde_json::from_value::<Rank>(newer).unwrap(),
            rank(Priority::Normal, Some(4)),
            "a priority from a newer boss that this one doesn't know"
        );
        let mut started = BTreeMap::new();
        for (id, rank) in [
            ((boss, 2), rank(Priority::Normal, Some(20))),
            ((older, 3), unranked),
            ((boss, 4), rank(Priority::Low, Some(5))),
            ((boss, 5), rank(Priority::Urgent, Some(30))),
            ((boss, 6), rank(Priority::Normal, Some(10))),
            ((older, 7), unranked),
            ((boss, 8), rank(Priority::High, None)),
        ] {
            slots.ranks.insert(id, rank);
            started.insert(id.1, queued(&mut slots, id));
        }
        let order = |slots: &Slots| slots.queue.iter().map(|task| task.id.1).collect::<Vec<_>>();
        // Task 6, placed before task 2 by its boss, takes task 2's turn: still after task 3,
        // the older boss's, which arrived before it.
        assert_eq!(order(&slots), [5, 8, 6, 3, 2, 7, 4]);
        let told = |slots: &Slots, peer: &EndpointId| match slots.load_for(peer, true, false) {
            Message::Load { queue, .. } => queue
                .iter()
                .map(|task| (task.task_id, task.place))
                .collect::<Vec<_>>(),
            other => panic!("a load report: {other:?}"),
        };
        assert_eq!(
            told(&slots, &boss),
            [(5, 1), (8, 2), (6, 3), (2, 5), (4, 7)]
        );
        assert_eq!(told(&slots, &older), [(3, 4), (7, 6)]);

        // Its boss raises task 4 to urgent: it starts next, before task 5, placed after it.
        let urgent = rank(Priority::Urgent, Some(5));
        assert!(slots.rerank((boss, 4), urgent));
        assert!(!slots.rerank((boss, 4), urgent), "unchanged");
        assert!(
            !slots.rerank((boss, 3), urgent),
            "task 3 is the older boss's"
        );
        assert_eq!(order(&slots), [4, 5, 8, 6, 3, 2, 7]);
        slots.holding.remove(&(boss, 1));
        slots.fill(&shares, None);
        let ran: Vec<u64> = started
            .iter_mut()
            .filter_map(|(id, task)| task.try_recv().is_ok().then_some(*id))
            .collect();
        assert_eq!(ran, [4]);
    }

    /// A worker that serves three bosses a folder: `mine` and `laptop`, which its owner marked
    /// as its own, and carol's, another person's (#1325).
    async fn worker_of_three_bosses() -> (crate::agent::Bound, [EndpointId; 3]) {
        let mut worker = local_peer("worker");
        let bosses = [(); 3].map(|()| SecretKey::generate().public());
        for (name, id) in ["mine", "laptop", "carol"].into_iter().zip(bosses) {
            let mut boss = grant(name, id, DATA_SHARE);
            boss.own = name != "carol";
            worker.trust.allow(boss);
        }
        (Agent::bind(worker).await.unwrap(), bosses)
    }

    /// The three bosses' tasks waiting on `worker` for a slot, behind two others' that hold
    /// both, each served at the rank its request gives it: 3, mine's, normal; 4, carol's,
    /// urgent; 5, the laptop's, urgent; 6, carol's, normal; 7, carol's, high. They wait as long
    /// as what this returns is kept.
    fn queue_their_tasks(
        worker: &Agent,
        [mine, laptop, carol]: [EndpointId; 3],
    ) -> Vec<(Place<'_>, oneshot::Receiver<()>)> {
        let inner = &worker.inner;
        let others = SecretKey::generate().public();
        let mut tasks: Vec<_> = (1..=2)
            .map(|n| inner.queue_task(&others, n, None, None, false).unwrap())
            .collect();
        for (boss, task_id, priority) in [
            (mine, 3, Priority::Normal),
            (carol, 4, Priority::Urgent),
            (laptop, 5, Priority::Urgent),
            (carol, 6, Priority::Normal),
            (carol, 7, Priority::High),
        ] {
            let rank = Rank {
                priority,
                place: None,
            };
            inner.rank_served((boss, task_id), rank);
            tasks.push(inner.queue_task(&boss, task_id, None, None, false).unwrap());
        }
        tasks
    }

    /// The tasks waiting on `worker` for a slot, the next first, and `boss`'s as its load says
    /// them: each with its place and whether it waits as normal among the others' tasks.
    fn queue_on(worker: &Agent, boss: &EndpointId) -> (Vec<u64>, Vec<(u64, u32, bool)>) {
        let slots = worker.inner.slots.lock().unwrap();
        let order = slots.queue.iter().map(|task| task.id.1).collect();
        let Message::Load { queue, .. } = slots.load_for(boss, true, false) else {
            panic!("a load report");
        };
        let told = queue
            .iter()
            .map(|task| (task.task_id, task.place, task.as_normal))
            .collect();
        (order, told)
    }

    /// Issue #1839: a worker lets a boss's priority above normal start its tasks ahead of other
    /// bosses' only when that boss is its owner's own, by the one rule of #1325. Carol's urgent
    /// task, from another person's boss, doesn't start before the owner's earlier normal one,
    /// while the laptop's, from the owner's own, does. Carol's tasks take the turns they hold
    /// among the others' as normal, her urgent one still first of them, then her high one, and
    /// her load says which of them wait as normal.
    #[tokio::test]
    async fn another_persons_boss_waits_as_normal_among_the_others_tasks() {
        let ((worker, _events), bosses) = worker_of_three_bosses().await;
        let [mine, laptop, carol] = bosses;
        let tasks = queue_their_tasks(&worker, bosses);
        let (order, told) = queue_on(&worker, &carol);
        assert_eq!(order, [5, 3, 4, 7, 6]);
        assert_eq!(told, [(4, 3, true), (7, 4, true), (6, 5, false)]);
        assert_eq!(queue_on(&worker, &laptop).1, [(5, 1, false)]);
        assert_eq!(queue_on(&worker, &mine).1, [(3, 2, false)]);
        drop(tasks);
        worker.shutdown().await;
    }

    /// Issue #1839: once its owner honors every boss's priority (`proofkin agent limits
    /// --honor-priority all`), a running worker starts the tasks waiting for its slots by
    /// priority, then arrival, whoever's they are: carol's urgent task, another person's, starts
    /// first, and her load says none of hers waits as normal. Back to the default (`--reset`),
    /// her tasks wait as normal among the others' again.
    #[tokio::test]
    async fn honoring_every_bosss_priority_restores_the_whole_queues_order() {
        let home = tempfile::tempdir().unwrap();
        let profile = crate::Profile::open_in(home.path(), "worker").unwrap();
        let ((worker, _events), bosses) = worker_of_three_bosses().await;
        let carol = bosses[2];
        let tasks = queue_their_tasks(&worker, bosses);
        let all = profile.update_honor_priority(Some(HonorPriority::All), false);
        assert_eq!(all.unwrap(), HonorPriority::All);
        worker.refresh_pause(&profile).unwrap();
        assert_eq!(
            queue_on(&worker, &carol),
            (
                vec![4, 5, 7, 3, 6],
                vec![(4, 1, false), (7, 3, false), (6, 5, false)]
            )
        );

        let own = profile.update_honor_priority(None, true);
        assert_eq!(own.unwrap(), HonorPriority::Own);
        worker.refresh_pause(&profile).unwrap();
        assert_eq!(queue_on(&worker, &carol).0, [5, 3, 4, 7, 6]);
        drop(tasks);
        worker.shutdown().await;
    }
}
