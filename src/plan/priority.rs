//! A plan's priority (#1839), and the order the boss starts work that waits for room in.
//!
//! A plan's `priority:` line says how much its work matters: `urgent`, `high`, `normal` (a plan
//! without one) or `low`. Its owner may change it while the plan runs or waits. Where work waits
//! for room, the boss starts it by priority, then the order its owner set by hand, then
//! arrival: first in, first out within a priority.
//!
//! - Steps wait in the boss's [`Line`] for a member of their squad, or their peer, to take them:
//!   at the boss, for a free folder, a member that resumes, a queue with room or a member other
//!   than the one whose work they check (#1286, #1671), and queued at a member, for one that can
//!   start them now (#1714). A step takes a member only when no step ahead of it in line would
//!   take that member. Each step's run looks at it again every second or few and says which
//!   member it would take; a step behind that found a member that can start work now waits
//!   until the steps ahead of it that member could take have looked since, so the first of
//!   them takes it ([`LineSpot::look`]).
//! - Plans waiting on overlapping work that become ready at once start in the same order
//!   ([`RunOrder::start_key`]): the plan ahead starts, and the other waits for it.
//! - A step's task sent to a member waits in that member's queue at its rank
//!   ([`crate::protocol::Rank`]): the priority the step waits at, and its place in line. A
//!   member whose hello says `ranks` starts its queue by priority, then each requester's order,
//!   then arrival (a priority above normal counting against other bosses' tasks only from its
//!   owner's own bosses, unless its owner lets every boss's count), and is told a task's new
//!   rank once its plan's priority changes, its owner moves it in line or it moves up for
//!   waiting long ([`RunOrder::set_tell`]); its load says where the boss's tasks are in its
//!   queue ([`crate::agent::Agent::queue_at`]), and which of them it ranks as normal among
//!   other bosses' tasks. Its owner moves a step queued there among the boss's steps queued
//!   there at its priority ([`move_queued_step`]). An older member starts its queue first in,
//!   first out.
//!
//! Nothing here stops or moves a running step: the order only says who takes room as it frees
//! up. A step that waits for room longer than the owner's limit (two hours unless the profile
//! says, [`DEFAULT_RAISE_AFTER`]), at the boss or queued at its member, moves up one priority,
//! and waits at that priority from then on, as its card says. A plan's priority, the order set
//! by hand and when each of its steps began to wait are kept with the plan ([`Order`]), so a
//! restart of the boss keeps them.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use super::{RunContext, SquadStore, Step, Target};
use crate::agent::{Agent, PeerInfo};
use crate::protocol::{Phase, Progress, Rank};

/// How much a plan's work matters (`priority:`): where work waits for room, the higher starts
/// first. A plan without the line is `normal`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Low,
    #[default]
    Normal,
    High,
    Urgent,
}

impl Priority {
    /// Every priority, the highest first.
    pub const ALL: [Priority; 4] = [
        Priority::Urgent,
        Priority::High,
        Priority::Normal,
        Priority::Low,
    ];

    /// How `priority:` writes it.
    pub fn name(self) -> &'static str {
        match self {
            Priority::Low => "low",
            Priority::Normal => "normal",
            Priority::High => "high",
            Priority::Urgent => "urgent",
        }
    }

    /// Reads `urgent`, `high`, `normal` or `low`, in any case.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        Self::ALL
            .into_iter()
            .find(|priority| priority.name().eq_ignore_ascii_case(text))
    }

    /// The priority one up: none above urgent.
    pub fn raised(self) -> Option<Self> {
        match self {
            Priority::Low => Some(Priority::Normal),
            Priority::Normal => Some(Priority::High),
            Priority::High => Some(Priority::Urgent),
            Priority::Urgent => None,
        }
    }

    pub fn is_normal(&self) -> bool {
        *self == Priority::Normal
    }

    /// The priority a repository's priority label gives a plan for its issue (#1879): `P0`
    /// urgent, `P1` high, `P2` normal, `P3` and `P4` low, in any case. None for another label.
    pub fn of_label(label: &str) -> Option<Self> {
        match label.trim().to_ascii_uppercase().as_str() {
            "P0" => Some(Priority::Urgent),
            "P1" => Some(Priority::High),
            "P2" => Some(Priority::Normal),
            "P3" | "P4" => Some(Priority::Low),
            _ => None,
        }
    }

    /// The priority label of `labels` (see [`Priority::of_label`]) and the priority it gives:
    /// the most urgent, when an issue has several. None when it has none.
    pub fn of_labels<S: AsRef<str>>(labels: &[S]) -> Option<(&str, Self)> {
        labels
            .iter()
            .filter_map(|label| {
                let label = label.as_ref().trim();
                Some((label, Self::of_label(label)?))
            })
            .max_by_key(|(_, priority)| *priority)
    }
}

/// Plan `text` with priority `priority`: its `priority:` line set to it, or one written after
/// its first comment lines (a draft's header) when it has none.
pub fn with_priority(text: &str, priority: Priority) -> String {
    let line = format!("priority: {priority}");
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len() + 1);
    if lines.iter().any(|l| l.starts_with("priority:")) {
        out.extend(lines.iter().map(|l| {
            if l.starts_with("priority:") {
                line.clone()
            } else {
                (*l).to_owned()
            }
        }));
    } else {
        let at = lines
            .iter()
            .take_while(|l| l.trim_start().starts_with("//"))
            .count();
        out.extend(lines[..at].iter().map(|l| (*l).to_owned()));
        out.push(line);
        out.extend(lines[at..].iter().map(|l| (*l).to_owned()));
    }
    let mut written = out.join("\n");
    if text.ends_with('\n') {
        written.push('\n');
    }
    written
}

impl std::fmt::Display for Priority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Reads a `priority:` line's value.
pub(super) fn parse_line(rest: &str) -> Result<Priority> {
    Priority::parse(rest).ok_or_else(|| {
        anyhow!(
            "priority: takes urgent, high, normal or low, got {:?}",
            rest.trim()
        )
    })
}

/// How long a step waits for room before it moves up one priority, unless the profile says
/// (`plan_raise_after_minutes`).
pub const DEFAULT_RAISE_AFTER: Duration = Duration::from_secs(2 * 3600);

/// How long a step's last look holds back the steps behind it: one whose run hasn't looked at it
/// again for this long (the run is busy elsewhere, or stuck) doesn't hold them back.
const LOOK_HOLDS: Duration = Duration::from_secs(15);

/// What a plan keeps of its place among the work that waits for room (#1839), with its run, so
/// a restart of the boss keeps it: its priority as its owner changed it, the order set by hand,
/// and its steps that wait in line.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Order {
    /// Its priority as changed while it ran or waited; none: as its `priority:` line says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<Priority>,
    /// Its place among the plans waiting to start, set by hand: in the same terms as when a plan
    /// started (Unix milliseconds), which places the others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<i64>,
    /// Its steps that wait in line, by step.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub steps: BTreeMap<String, InLine>,
}

impl Order {
    pub fn is_unset(&self) -> bool {
        *self == Self::default()
    }
}

/// A step's wait in the boss's line.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InLine {
    /// When it began to wait (Unix milliseconds): its arrival, and the clock that raises it.
    pub since_ms: u64,
    /// The priority it was moved up to for waiting past the limit: it waits at that priority
    /// from then on, or at its plan's if that is higher.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raised: Option<Priority>,
    /// Its place set by hand, in the same terms as `since_ms`, which places the others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<i64>,
}

type KeepOrder = Arc<dyn Fn(&Order) + Send + Sync>;

type TellRank = Arc<dyn Fn(u64, Rank) + Send + Sync>;

/// A plan run's [`Order`]: its owner changes its priority and order, the boss's line reads them,
/// and its run notes its steps' waits. Each change is handed to the function
/// [`RunOrder::set_keep`] gave, which saves it with the run, and the members its steps' tasks
/// wait at are told their new ranks ([`RunOrder::set_tell`]).
#[derive(Clone)]
pub struct RunOrder(Arc<RunOrderShared>);

struct RunOrderShared {
    /// Who it is in the line: unique in this process.
    key: u64,
    /// Its plan's id here, if it has one.
    plan: Option<u64>,
    /// Its priority as its `priority:` line says.
    written: Priority,
    /// When its plan started (Unix milliseconds): its arrival among the plans waiting to start.
    started_ms: u64,
    order: Mutex<Order>,
    changing: Mutex<()>,
    keep: Mutex<Option<KeepOrder>>,
    /// Its steps' tasks sent to members and not ended, by step: each one's id, and the rank
    /// its member was last told (#1839).
    sent: Mutex<HashMap<String, (u64, Rank)>>,
    tell: Mutex<Option<TellRank>>,
}

static NEXT_RUN: AtomicU64 = AtomicU64::new(1);

impl std::fmt::Debug for RunOrder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunOrder")
            .field("plan", &self.0.plan)
            .field("priority", &self.priority())
            .finish()
    }
}

impl Default for RunOrder {
    fn default() -> Self {
        Self::new(None, Priority::default(), 0, Order::default())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn signed(ms: u64) -> i64 {
    i64::try_from(ms).unwrap_or(i64::MAX)
}

impl RunOrder {
    /// The order of plan `plan` (its id here, if it has one), written with priority `written`
    /// and started at `started_ms` (Unix milliseconds), as it kept it (`order`).
    pub fn new(plan: Option<u64>, written: Priority, started_ms: u64, order: Order) -> Self {
        Self(Arc::new(RunOrderShared {
            key: NEXT_RUN.fetch_add(1, Ordering::Relaxed),
            plan,
            written,
            started_ms,
            order: Mutex::new(order),
            changing: Mutex::default(),
            keep: Mutex::default(),
            sent: Mutex::default(),
            tell: Mutex::default(),
        }))
    }

    fn state(&self) -> MutexGuard<'_, Order> {
        lock(&self.0.order)
    }

    pub fn plan(&self) -> Option<u64> {
        self.0.plan
    }

    /// What it keeps now.
    pub fn now(&self) -> Order {
        self.state().clone()
    }

    /// Its plan's priority now.
    pub fn priority(&self) -> Priority {
        self.state().priority.unwrap_or(self.0.written)
    }

    /// Has `keep` save what it keeps now, then each change (never two at once).
    pub fn set_keep(&self, keep: impl Fn(&Order) + Send + Sync + 'static) {
        let _changing = lock(&self.0.changing);
        keep(&self.now());
        *lock(&self.0.keep) = Some(Arc::new(keep));
    }

    fn change(&self, f: impl FnOnce(&mut Order) -> bool) -> bool {
        let _changing = lock(&self.0.changing);
        let now = {
            let mut order = self.state();
            if !f(&mut order) {
                return false;
            }
            order.clone()
        };
        let keep = lock(&self.0.keep).clone();
        if let Some(keep) = keep {
            keep(&now);
        }
        self.tell_ranks();
        true
    }

    /// Has `tell` tell the members its steps' tasks wait at their new ranks (#1839), once a
    /// task's rank changes: its plan's priority changed, its owner moved the step in line, or
    /// it waited past the limit.
    pub fn set_tell(&self, tell: impl Fn(u64, Rank) + Send + Sync + 'static) {
        *lock(&self.0.tell) = Some(Arc::new(tell));
    }

    /// Tells no member any more, and forgets the tasks sent.
    pub fn stop_telling(&self) {
        *lock(&self.0.tell) = None;
        lock(&self.0.sent).clear();
    }

    /// The rank step `step`'s task waits at in its member's queue (#1839): the priority the
    /// step waits at, and its place in line (set by hand, else when it began to wait), none
    /// once it no longer waits.
    pub fn step_rank(&self, step: &str) -> Rank {
        let (priority, _) = self.step_priority(step);
        let place = self
            .state()
            .steps
            .get(step)
            .map(|wait| wait.place.unwrap_or_else(|| signed(wait.since_ms)));
        Rank { priority, place }
    }

    /// Step `step`'s task `task_id` went to its member at rank `told` (#1839): until it ends,
    /// a change of its rank is told (see [`RunOrder::set_tell`]), now too if it has changed.
    pub fn sent_task(&self, step: &str, task_id: u64, told: Rank) {
        let _changing = lock(&self.0.changing);
        lock(&self.0.sent).insert(step.to_owned(), (task_id, told));
        self.tell_ranks();
    }

    /// Step `step`'s task ended.
    pub fn task_ended(&self, step: &str) {
        lock(&self.0.sent).remove(step);
    }

    /// Tells the members of its steps' tasks whose rank changed the new rank. A task whose step
    /// no longer waits in line keeps the place it was told.
    fn tell_ranks(&self) {
        let Some(tell) = lock(&self.0.tell).clone() else {
            return;
        };
        let changed: Vec<(u64, Rank)> = lock(&self.0.sent)
            .iter_mut()
            .filter_map(|(step, (task, told))| {
                let mut rank = self.step_rank(step);
                rank.place = rank.place.or(told.place);
                (rank != *told).then(|| {
                    *told = rank;
                    (*task, rank)
                })
            })
            .collect();
        for (task, rank) in changed {
            tell(task, rank);
        }
    }

    /// Sets its plan's priority to `to`: the one before, or none if it already was so.
    pub fn set_priority(&self, to: Priority) -> Option<Priority> {
        let written = self.0.written;
        let mut was = None;
        self.change(|order| {
            let now = order.priority.unwrap_or(written);
            if now == to {
                return false;
            }
            was = Some(now);
            order.priority = Some(to);
            true
        });
        was
    }

    /// Its place among the plans waiting to start: the one set by hand, else when it started.
    fn start_place(&self) -> i64 {
        self.state()
            .place
            .unwrap_or_else(|| signed(self.0.started_ms))
    }

    /// Where its plan comes among the plans waiting to start, the lowest first: the higher
    /// priority first, then the order set by hand, then the one started first.
    pub fn start_key(&self) -> (Reverse<Priority>, i64, u64) {
        (
            Reverse(self.priority()),
            self.start_place(),
            self.0.plan.unwrap_or(self.0.key),
        )
    }

    /// Whether its plan starts before `other`'s when both wait to start (see
    /// [`RunOrder::start_key`]).
    pub fn starts_before(&self, other: &RunOrder) -> bool {
        self.start_key() < other.start_key()
    }

    fn set_place(&self, place: i64) -> bool {
        self.change(|order| order.place.replace(place) != Some(place))
    }

    /// Step `step`'s wait in line, which began at `now_ms` unless it began before.
    fn begin_wait(&self, step: &str, now_ms: u64) -> InLine {
        if let Some(wait) = self.state().steps.get(step) {
            return wait.clone();
        }
        let wait = InLine {
            since_ms: now_ms,
            raised: None,
            place: None,
        };
        self.change(|order| {
            order
                .steps
                .entry(step.to_owned())
                .or_insert_with(|| wait.clone());
            true
        });
        self.state().steps.get(step).cloned().unwrap_or(wait)
    }

    /// Moves step `step`'s wait up to `to`, once: whether it did.
    fn raise(&self, step: &str, to: Priority) -> bool {
        self.change(|order| match order.steps.get_mut(step) {
            Some(wait) if wait.raised.is_none() => {
                wait.raised = Some(to);
                true
            }
            _ => false,
        })
    }

    /// Moves step `step`'s wait up one priority from its plan's, once, if it has waited `limit`
    /// by `now_ms` (Unix milliseconds): whether it did.
    fn raise_due(&self, step: &str, now_ms: u64, limit: Duration) -> bool {
        let since_ms = self
            .state()
            .steps
            .get(step)
            .filter(|wait| wait.raised.is_none())
            .map(|wait| wait.since_ms);
        since_ms.is_some_and(|since_ms| now_ms.saturating_sub(since_ms) >= millis(limit))
            && self
                .priority()
                .raised()
                .is_some_and(|to| self.raise(step, to))
    }

    fn set_step_place(&self, step: &str, place: i64) -> bool {
        self.change(|order| match order.steps.get_mut(step) {
            Some(wait) => wait.place.replace(place) != Some(place),
            None => false,
        })
    }

    /// Forgets the waits of its steps `keep` doesn't keep.
    fn keep_waits(&self, keep: impl Fn(&str) -> bool) {
        if self.state().steps.keys().all(|step| keep(step)) {
            return;
        }
        self.change(|order| {
            let before = order.steps.len();
            order.steps.retain(|step, _| keep(step));
            order.steps.len() != before
        });
    }

    /// The priority step `step` waits at: its plan's, or the one waiting moved it up to if that
    /// is higher; and whether it is that one.
    fn step_priority(&self, step: &str) -> (Priority, bool) {
        let order = self.state();
        let plan = order.priority.unwrap_or(self.0.written);
        match order.steps.get(step).and_then(|wait| wait.raised) {
            Some(raised) if raised > plan => (raised, true),
            _ => (plan, false),
        }
    }

    /// Where step `step` comes in line: its priority, then its place (set by hand, else when it
    /// began to wait).
    fn step_key(&self, step: &str) -> (Reverse<Priority>, i64) {
        let (priority, _) = self.step_priority(step);
        let place = self.state().steps.get(step).map_or(i64::MAX, |wait| {
            wait.place.unwrap_or_else(|| signed(wait.since_ms))
        });
        (Reverse(priority), place)
    }
}

/// Which way the owner moves a plan waiting to start, or a step waiting in line, within its
/// priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Move {
    /// Before the one ahead of it.
    Up,
    /// After the one behind it.
    Down,
    /// First.
    Top,
}

/// The places of a group in the order it starts (`places`), once the one at `at` moves `to`:
/// each one's new place, in the same order. The group keeps its first place and goes on from
/// it, one apart. Refused when it can't move so.
fn reorder(places: &[i64], at: usize, to: Move) -> Result<Vec<i64>> {
    let mut order: Vec<usize> = (0..places.len()).collect();
    match to {
        Move::Up | Move::Top if at == 0 => bail!("it is first in line already"),
        Move::Down if at + 1 >= places.len() => bail!("it is last in line already"),
        Move::Up => order.swap(at, at - 1),
        Move::Down => order.swap(at, at + 1),
        Move::Top => {
            let first = order.remove(at);
            order.insert(0, first);
        }
    }
    let base = places.iter().copied().min().unwrap_or_default();
    let mut moved = vec![0; places.len()];
    for (rank, item) in order.into_iter().enumerate() {
        moved[item] = base.saturating_add(i64::try_from(rank).unwrap_or(i64::MAX));
    }
    Ok(moved)
}

/// Moves plan `run` `to` among `waiting`, the plans waiting to start (it among them), within its
/// priority: its place among them then, the first 1.
pub fn move_waiting_plan(run: &RunOrder, waiting: &[RunOrder], to: Move) -> Result<usize> {
    let priority = run.priority();
    let mut group: Vec<&RunOrder> = waiting
        .iter()
        .filter(|other| other.priority() == priority)
        .collect();
    group.sort_by_key(|other| other.start_key());
    let at = group
        .iter()
        .position(|other| other.0.key == run.0.key)
        .ok_or_else(|| anyhow!("it doesn't wait to start"))?;
    let places: Vec<i64> = group.iter().map(|other| other.start_place()).collect();
    for (other, place) in group.iter().zip(reorder(&places, at, to)?) {
        other.set_place(place);
    }
    group.sort_by_key(|other| other.start_key());
    Ok(group
        .iter()
        .position(|other| other.0.key == run.0.key)
        .map_or(1, |at| at + 1))
}

/// Moves step `step` of the run of `run`, whose task waits in a member's queue for a slot, `to`
/// among this agent's steps queued there at its priority (`queued`: each one's run and step, in
/// the order they start there, it among them): its place among them then, the first 1. The
/// member starts this agent's tasks of a priority in the order of their places, and is told
/// the new places (see [`RunOrder::set_tell`]). Refused for a step that doesn't wait there, or
/// can't move so.
pub fn move_queued_step(
    run: &RunOrder,
    step: &str,
    queued: &[(RunOrder, String)],
    to: Move,
) -> Result<usize> {
    let priority = run.step_priority(step).0;
    let waits = |other: &RunOrder, id: &str| {
        other.step_priority(id).0 == priority && other.state().steps.contains_key(id)
    };
    let mut group: Vec<(&RunOrder, &str)> = queued
        .iter()
        .map(|(other, id)| (other, id.as_str()))
        .filter(|(other, id)| waits(other, id))
        .collect();
    group.sort_by_key(|(other, id)| other.step_key(id));
    let mine = |(other, id): &(&RunOrder, &str)| other.0.key == run.0.key && *id == step;
    let at = group
        .iter()
        .position(mine)
        .ok_or_else(|| anyhow!("it doesn't wait in its member's queue"))?;
    let places: Vec<i64> = group
        .iter()
        .map(|(other, id)| other.step_key(id).1)
        .collect();
    for ((other, id), place) in group.iter().zip(reorder(&places, at, to)?) {
        other.set_step_place(id, place);
    }
    group.sort_by_key(|(other, id)| other.step_key(id));
    Ok(group.iter().position(mine).map_or(1, |at| at + 1))
}

/// A clock for the line: the moment, and the time (Unix milliseconds) the waits it keeps use.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    pub at: Instant,
    pub unix_ms: u64,
}

impl Clock {
    pub fn now() -> Self {
        Self {
            at: Instant::now(),
            unix_ms: super::merge_queue::now_ms(),
        }
    }

    /// The clock `by` later.
    pub fn later(self, by: Duration) -> Self {
        Self {
            at: self.at + by,
            unix_ms: self.unix_ms.saturating_add(millis(by)),
        }
    }
}

/// A step's place in the boss's line, as its card shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// Its place among the steps that wait for one of its members, the next 1.
    pub place: usize,
    /// What it waits for: `#squad`, or its peer.
    pub of: String,
    /// The priority it waits at.
    pub priority: Priority,
    /// It waits at a priority above its plan's: it waited past the limit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub raised: bool,
}

impl Place {
    /// What its card says while it waits for its turn: "waiting for its turn: 2nd in line for
    /// #devboxes".
    pub fn waiting(&self) -> String {
        let raised = if self.raised {
            format!(" (moved up to {} for waiting long)", self.priority)
        } else {
            String::new()
        };
        format!(
            "waiting for its turn: {} in line for {}{raised}",
            super::merge_queue::ordinal(self.place),
            self.of
        )
    }
}

/// The boss's line of the work that waits for room (see the module docs), which its plan runs
/// share: each run puts its steps that wait in it, and they take room in its order.
#[derive(Clone)]
pub struct Line(Arc<LineShared>);

struct LineShared {
    spots: Mutex<Spots>,
    /// Counts the changes to the line's order and places, for those who show them.
    changed: tokio::sync::watch::Sender<u64>,
}

type SpotKey = (u64, String);

/// Where a step comes in line, the lowest first: its priority, its place (set by hand, else
/// when it began to wait), then when it joined.
type LineKey = (Reverse<Priority>, i64, u64);

#[derive(Default)]
struct Spots {
    by: HashMap<SpotKey, Spot>,
    /// How many joined so far: the last to join comes last among equals.
    joined: u64,
    /// How long a step waits before it moves up one priority, as the owner set it.
    raise_after: Option<Duration>,
}

/// A step in line.
struct Spot {
    run: RunOrder,
    /// What it waits for, as its card names it, and the members that could take it.
    of: String,
    members: BTreeSet<String>,
    /// The member it would take now, and whether that member can start it now, as its last look
    /// found; and since when it found so.
    wants: Option<(String, bool)>,
    wants_since: Option<Instant>,
    /// When its run last looked at it.
    looked: Instant,
    joined: u64,
}

impl Spot {
    fn key(&self, step: &str) -> LineKey {
        let (priority, place) = self.run.step_key(step);
        (priority, place, self.joined)
    }

    /// Whether its last look still holds back the steps behind it (see [`LOOK_HOLDS`]).
    fn holds(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.looked) <= LOOK_HOLDS
    }

    fn wants(&self, member: &str) -> bool {
        self.wants
            .as_ref()
            .is_some_and(|(wanted, _)| wanted == member)
    }

    fn place(&self, step: &str, place: usize) -> Place {
        let (priority, raised) = self.run.step_priority(step);
        Place {
            place,
            of: self.of.clone(),
            priority,
            raised,
        }
    }
}

impl Default for Line {
    fn default() -> Self {
        Self(Arc::new(LineShared {
            spots: Mutex::default(),
            changed: tokio::sync::watch::Sender::new(0),
        }))
    }
}

impl std::fmt::Debug for Line {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Line")
            .field("steps", &self.spots().by.len())
            .finish()
    }
}

impl Line {
    fn spots(&self) -> MutexGuard<'_, Spots> {
        lock(&self.0.spots)
    }

    /// Says the line's order or places changed, for those who show them.
    pub fn touch(&self) {
        self.0.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Changes each time the line's order or places change.
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.0.changed.subscribe()
    }

    /// Steps that wait longer than `after` move up one priority.
    pub fn set_raise_after(&self, after: Duration) {
        self.spots().raise_after = Some(after);
    }

    fn raise_after(&self) -> Duration {
        self.spots().raise_after.unwrap_or(DEFAULT_RAISE_AFTER)
    }

    /// Step `step` of the run of `run` joins the line at `now`, or at the place it had if it
    /// waited before (its run kept when it began to wait): its spot, which leaves the line when
    /// dropped.
    pub fn join(&self, run: &RunOrder, step: &str, now: Clock) -> LineSpot {
        run.begin_wait(step, now.unix_ms);
        let key = (run.0.key, step.to_owned());
        {
            let mut spots = self.spots();
            spots.joined += 1;
            let joined = spots.joined;
            spots.by.insert(
                key.clone(),
                Spot {
                    run: run.clone(),
                    of: String::new(),
                    members: BTreeSet::new(),
                    wants: None,
                    wants_since: None,
                    looked: now.at,
                    joined,
                },
            );
        }
        self.touch();
        LineSpot {
            line: self.clone(),
            run: run.clone(),
            key,
        }
    }

    /// The steps in line at `now`, each with its plan (none for a run without one) and its
    /// place.
    pub fn places(&self, now: Instant) -> Vec<(Option<u64>, String, Place)> {
        let spots = self.spots();
        spots
            .by
            .iter()
            .map(|(key, spot)| {
                let place = spot.place(&key.1, place_of(&spots, key, now));
                (spot.run.plan(), key.1.clone(), place)
            })
            .collect()
    }

    /// Whether step `step` of the run of `run` waits in line.
    pub fn waits(&self, run: &RunOrder, step: &str) -> bool {
        self.spots().by.contains_key(&(run.0.key, step.to_owned()))
    }

    /// Moves step `step` of the run of `run` `to` among the steps in line for what it waits
    /// for, within its priority: its place then. Refused for a step that doesn't wait in line,
    /// or can't move so.
    pub fn move_step(&self, run: &RunOrder, step: &str, to: Move) -> Result<Place> {
        let key = (run.0.key, step.to_owned());
        let moves: Vec<(RunOrder, String, i64)> = {
            let spots = self.spots();
            let me = spots
                .by
                .get(&key)
                .ok_or_else(|| anyhow!("it doesn't wait in line"))?;
            let (priority, _) = me.run.step_priority(step);
            let mut group: Vec<(&SpotKey, &Spot, LineKey)> = spots
                .by
                .iter()
                .filter(|(other, spot)| {
                    spot.of == me.of && spot.run.step_priority(&other.1).0 == priority
                })
                .map(|(other, spot)| (other, spot, spot.key(&other.1)))
                .collect();
            group.sort_by_key(|(.., key)| *key);
            let at = group
                .iter()
                .position(|(other, ..)| **other == key)
                .ok_or_else(|| anyhow!("it doesn't wait in line"))?;
            let places: Vec<i64> = group.iter().map(|(.., key)| key.1).collect();
            group
                .iter()
                .zip(reorder(&places, at, to)?)
                .filter(|((.., key), place)| key.1 != *place)
                .map(|((other, spot, _), place)| (spot.run.clone(), other.1.clone(), place))
                .collect()
        };
        for (run, step, place) in moves {
            run.set_step_place(&step, place);
        }
        self.touch();
        let spots = self.spots();
        let me = spots
            .by
            .get(&key)
            .ok_or_else(|| anyhow!("it doesn't wait in line"))?;
        Ok(me.place(step, place_of(&spots, &key, Instant::now())))
    }
}

/// The place in line of the step at `key` at `now`: one more than the steps ahead of it that
/// wait for one of its members, but those whose look no longer holds (see [`Spot::holds`]).
fn place_of(spots: &Spots, key: &SpotKey, now: Instant) -> usize {
    let Some(me) = spots.by.get(key) else {
        return 0;
    };
    let mine = me.key(&key.1);
    1 + spots
        .by
        .iter()
        .filter(|(other, spot)| {
            *other != key
                && spot.holds(now)
                && !spot.members.is_disjoint(&me.members)
                && spot.key(&other.1) < mine
        })
        .count()
}

/// Whether a step ahead of the one at `key` holds it back from member `member` at `now`: it
/// wants that member too, or, that member being able to start work now (`room`), it could take
/// it and hasn't looked since the one at `key` found so (`since`).
fn held_back(
    spots: &Spots,
    key: &SpotKey,
    member: &str,
    room: bool,
    since: Option<Instant>,
    now: Instant,
) -> bool {
    let Some(me) = spots.by.get(key) else {
        return false;
    };
    let mine = me.key(&key.1);
    spots.by.iter().any(|(other, spot)| {
        other != key
            && spot.holds(now)
            && spot.key(&other.1) < mine
            && (spot.wants(member)
                || (room
                    && spot.members.contains(member)
                    && since.is_none_or(|since| spot.looked < since)))
    })
}

/// A step's spot in the boss's [`Line`]: it leaves the line when dropped.
pub struct LineSpot {
    line: Line,
    run: RunOrder,
    key: SpotKey,
}

impl Drop for LineSpot {
    fn drop(&mut self) {
        let left = self.line.spots().by.remove(&self.key).is_some();
        if left {
            self.line.touch();
        }
    }
}

/// What a step that waits in line waits for when its run looks at it, and the member it would
/// take now.
pub struct Look<'a> {
    /// What it waits for, as its card names it: `#squad`, or its peer.
    pub of: &'a str,
    /// The members that could take it: its squad's online members, or its peer.
    pub members: BTreeSet<String>,
    /// The member it would go to now, and whether that member can start it now: none while no
    /// member can take it.
    pub wants: Option<(&'a str, bool)>,
}

/// Whether a step that looked in line goes now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Turn {
    /// It takes the member it wants.
    Go,
    /// It waits, at this place.
    Wait(Place),
}

impl LineSpot {
    /// Its run looks at it at `now` (see [`Look`]): whether it takes the member it wants now. A
    /// step that waited past the limit moves up one priority, once, as its run keeps.
    pub fn look(&mut self, look: Look<'_>, now: Clock) -> Turn {
        let step = self.key.1.clone();
        self.run.begin_wait(&step, now.unix_ms);
        let mut changed = self
            .run
            .raise_due(&step, now.unix_ms, self.line.raise_after());
        let turn = {
            let mut spots = self.line.spots();
            let Some(spot) = spots.by.get_mut(&self.key) else {
                return Turn::Go;
            };
            changed |= spot.of != look.of || spot.members != look.members;
            spot.of = look.of.to_owned();
            spot.members = look.members;
            spot.looked = now.at;
            let wanted = look.wants.map(|(member, room)| (member.to_owned(), room));
            if spot.wants != wanted {
                spot.wants_since = wanted.as_ref().map(|_| now.at);
                spot.wants = wanted;
            }
            let since = spot.wants_since;
            match look.wants {
                Some((member, room))
                    if !held_back(&spots, &self.key, member, room, since, now.at) =>
                {
                    Turn::Go
                }
                _ => {
                    let place = place_of(&spots, &self.key, now.at);
                    Turn::Wait(spots.by[&self.key].place(&step, place))
                }
            }
        };
        if changed {
            self.line.touch();
        }
        turn
    }
}

/// What `step` waits for in line, as its card names it, and the members that could take it:
/// its squad's online members (every connected peer for `#any`), or its peer.
fn waits_for(step: &Step, squads: &SquadStore, peers: &[PeerInfo]) -> (String, BTreeSet<String>) {
    match &step.target {
        Target::Squad(name) => (
            format!("#{name}"),
            squads
                .online(name, peers)
                .unwrap_or_default()
                .into_iter()
                .map(|peer| peer.name.clone())
                .collect(),
        ),
        Target::Peer(name) => (name.clone(), BTreeSet::from([name.clone()])),
        Target::Workiq => (step.workiq_name(), BTreeSet::new()),
    }
}

/// A plan run's steps in the boss's [`Line`] (#1839): the run looks at each of its steps that
/// waits for room, or would take a member, as it tries to place it, and settles who stays in
/// line once it has looked at them all. A step whose task went to a member keeps its wait until
/// its model starts there, whatever kind of step it is, and when its task is sent again after a
/// restart of the boss: its task waits there at its place, moves by hand among the boss's steps
/// queued there, and moves up once it has waited past the limit.
pub(super) struct RunLine {
    line: Line,
    order: RunOrder,
    spots: HashMap<String, LineSpot>,
    /// The steps that looked, and wait, since the run last settled.
    waited: HashSet<String>,
    /// Its steps whose task went to a member and whose model hasn't started there, each with
    /// whether that member says it waits in its queue (for a slot or its folder, not for its
    /// machine's resources).
    at_member: HashMap<String, bool>,
}

impl RunLine {
    /// The line of `ctx`'s run: the members `agent` sends its steps' tasks to are told their
    /// new ranks while the run goes on (#1839).
    pub(super) fn new(ctx: &RunContext, agent: &Agent) -> Self {
        let teller = agent.clone();
        ctx.order.set_tell(move |task, rank| {
            teller.rank_task(task, rank);
        });
        Self {
            line: ctx.line.clone(),
            order: ctx.order.clone(),
            spots: HashMap::new(),
            waited: HashSet::new(),
            at_member: HashMap::new(),
        }
    }

    /// The rank step `step`'s task goes to its member at (see [`RunOrder::step_rank`]).
    pub(super) fn rank(&self, step: &str) -> Rank {
        self.order.step_rank(step)
    }

    /// Step `step`'s task `task_id` went to its member at rank `told`: its member is told when
    /// that changes, until the task ends (see [`RunOrder::sent_task`]), and the step keeps its
    /// wait in line until its model starts there.
    pub(super) fn sent(&mut self, step: &str, task_id: u64, told: Rank) {
        self.at_member.insert(step.to_owned(), false);
        self.order.sent_task(step, task_id, told);
    }

    /// What step `step`'s member says of its task (`progress`): it waits in that member's queue,
    /// or its model started there, which ends its wait in line.
    pub(super) fn saw(&mut self, step: &str, progress: &Progress) {
        let Some(queued) = self.at_member.get_mut(step) else {
            return;
        };
        match progress.phase {
            Phase::Queued => *queued = !crate::resources::is_wait(&progress.text),
            Phase::PeerPaused | Phase::Reconnecting => *queued = false,
            _ => {
                self.at_member.remove(step);
            }
        }
    }

    /// Step `step`'s task ended.
    pub(super) fn ended(&mut self, step: &str) {
        self.at_member.remove(step);
        self.order.task_ended(step);
    }

    /// Whether one of its steps waits in its member's queue: the run looks again soon, to move
    /// it up once it has waited past the limit.
    pub(super) fn queued_at_member(&self) -> bool {
        self.at_member.values().any(|queued| *queued)
    }

    /// Its steps queued at their member move up one priority once they have waited past the
    /// limit, as those that wait here do; their members are told (#1839).
    pub(super) fn raise_queued(&self) {
        let (now, limit) = (Clock::now(), self.line.raise_after());
        let mut raised = false;
        for (step, _) in self.at_member.iter().filter(|(_, queued)| **queued) {
            raised |= self.order.raise_due(step, now.unix_ms, limit);
        }
        if raised {
            self.line.touch();
        }
    }

    /// Step `step` looks in line: it would go to member `wants`, or no member can take it now.
    /// None: it goes; else what its card says while it waits for its turn.
    pub(super) fn look(
        &mut self,
        step: &Step,
        squads: &SquadStore,
        peers: &[PeerInfo],
        wants: Option<&PeerInfo>,
    ) -> Option<String> {
        let now = Clock::now();
        let (of, members) = waits_for(step, squads, peers);
        let (line, order) = (&self.line, &self.order);
        let spot = self
            .spots
            .entry(step.id.clone())
            .or_insert_with(|| line.join(order, &step.id, now));
        let wants = wants.map(|peer| (peer.name.as_str(), super::routing::starts_now(peer)));
        match spot.look(
            Look {
                of: &of,
                members,
                wants,
            },
            now,
        ) {
            Turn::Go => {
                // It leaves the line as it goes.
                self.spots.remove(&step.id);
                None
            }
            Turn::Wait(place) => {
                self.waited.insert(step.id.clone());
                Some(place.waiting())
            }
        }
    }

    /// Once the run looked at its steps: those that wait stay in line, and so do those `spot`
    /// says, queued at a member, to look for one that can start them now. A step whose task
    /// waits at its member keeps when it began to wait; the others' waits are over.
    pub(super) fn settle(&mut self, spot: impl Fn(&str) -> bool) {
        let waited = std::mem::take(&mut self.waited);
        self.spots.retain(|id, _| waited.contains(id) || spot(id));
        let at_member = &self.at_member;
        self.order
            .keep_waits(|id| waited.contains(id) || at_member.contains_key(id) || spot(id));
    }
}

impl Drop for RunLine {
    /// The run is over: its members are told no more ranks.
    fn drop(&mut self) {
        self.order.stop_telling();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Plan;

    fn members(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    /// A look for squad #devs with members `names`, wanting no member.
    fn waits<'a>(names: &[&str]) -> Look<'a> {
        Look {
            of: "#devs",
            members: members(names),
            wants: None,
        }
    }

    /// A look for squad #devs with members `names`, wanting `member`, which can start it now
    /// (`room`) or would queue it.
    fn wants<'a>(names: &[&str], member: &'a str, room: bool) -> Look<'a> {
        Look {
            wants: Some((member, room)),
            ..waits(names)
        }
    }

    fn place(turn: &Turn) -> usize {
        match turn {
            Turn::Wait(place) => place.place,
            Turn::Go => 0,
        }
    }

    /// Issue #1879: the repository's priority labels give a plan's priority, the most urgent
    /// of an issue's; a plan's `priority:` line is set to it, replaced or written after the
    /// draft's header, and the plan still parses with it.
    #[test]
    fn priority_labels_set_a_plans_priority_line() {
        for (labels, want) in [
            (vec!["P0"], Some(("P0", Priority::Urgent))),
            (vec!["bug", "p1"], Some(("p1", Priority::High))),
            (vec!["P2"], Some(("P2", Priority::Normal))),
            (vec!["P3", "Sev1"], Some(("P3", Priority::Low))),
            (vec!["P4"], Some(("P4", Priority::Low))),
            (vec!["P3", "P1"], Some(("P1", Priority::High))),
            (vec!["P5", "Sev2", "bug"], None),
            (vec![], None),
        ] {
            assert_eq!(Priority::of_labels(&labels), want, "{labels:?}");
        }
        let drafted = "// Drafted by copilot: issue acme/app#7\nkind: bug\nfix #devs fix it\n";
        let high = with_priority(drafted, Priority::High);
        assert_eq!(
            high,
            "// Drafted by copilot: issue acme/app#7\npriority: high\nkind: bug\nfix #devs fix it\n"
        );
        assert_eq!(
            with_priority(&high, Priority::Urgent),
            high.replace("priority: high", "priority: urgent")
        );
        let plan = Plan::parse(&with_priority(&high, Priority::Low)).unwrap();
        assert_eq!(plan.priority, Some(Priority::Low));
        assert_eq!(
            with_priority("fix #devs fix it", Priority::High),
            "priority: high\nfix #devs fix it"
        );
    }

    #[test]
    fn a_plans_priority_line_takes_urgent_high_normal_or_low_once() {
        let plan = Plan::parse("priority: Urgent\nfix #devs fix it").unwrap();
        assert_eq!(plan.priority, Some(Priority::Urgent));
        let plain = Plan::parse("fix #devs fix it").unwrap();
        assert_eq!((plain.priority, plain.priority()), (None, Priority::Normal));
        for (text, want) in [
            (
                "priority: asap",
                "priority: takes urgent, high, normal or low, got \"asap\"",
            ),
            (
                "priority: high\npriority: low",
                "priority: is given twice; a plan has one",
            ),
        ] {
            let text = format!("{text}\nfix #devs fix it");
            let err = format!("{:#}", Plan::parse(&text).unwrap_err());
            assert!(err.contains(want), "{text}: {err}");
        }
    }

    /// Issue #1839: two plans' steps wait for #devs, the normal plan's first, then a member
    /// frees up. The normal plan's step, which its run looks at first, waits for the urgent
    /// plan's, ahead of it in line, to look: the urgent one takes the member, then the other
    /// goes.
    #[test]
    fn the_urgent_plans_step_takes_the_first_free_member_of_the_squad_both_wait_for() {
        let line = Line::default();
        let start = Clock::now();
        let (normal, urgent) = (RunOrder::default(), RunOrder::default());
        urgent.set_priority(Priority::Urgent);
        let mut n = line.join(&normal, "n", start);
        let mut u = line.join(&urgent, "u", start.later(Duration::from_secs(1)));
        let at = start.later(Duration::from_secs(2));
        assert_eq!(place(&u.look(waits(&["w1"]), at)), 1);
        assert_eq!(place(&n.look(waits(&["w1"]), at)), 2);

        let freed = start.later(Duration::from_secs(3));
        let turn = n.look(wants(&["w1"], "w1", true), freed);
        let Turn::Wait(waiting) = turn else {
            panic!("the urgent step goes first: {turn:?}");
        };
        assert_eq!(
            waiting.waiting(),
            "waiting for its turn: 2nd in line for #devs"
        );
        let next = freed.later(Duration::from_millis(500));
        assert_eq!(u.look(wants(&["w1"], "w1", true), next), Turn::Go);
        drop(u);
        let then = next.later(Duration::from_secs(1));
        assert_eq!(n.look(wants(&["w1"], "w1", true), then), Turn::Go);
    }

    /// Issue #1839: a step ahead holds back one behind only from the member it would take. Once
    /// it looked since the other found a member that can start work now, and wants another, the
    /// other goes; a member that can't start work now, which a step would only queue at, waits
    /// for no look, only for a step ahead that wants it too. A step whose run stopped looking at
    /// it holds no one back.
    #[test]
    fn a_step_ahead_holds_back_one_behind_only_from_the_member_it_would_take() {
        let line = Line::default();
        let start = Clock::now();
        let (normal, urgent) = (RunOrder::default(), RunOrder::default());
        urgent.set_priority(Priority::Urgent);
        let both = ["w1", "w2"];
        let mut n = line.join(&normal, "n", start);
        let mut u = line.join(&urgent, "u", start);
        u.look(waits(&both), start);

        let t1 = start.later(Duration::from_secs(1));
        assert!(matches!(
            n.look(wants(&both, "w1", true), t1),
            Turn::Wait(_)
        ));
        let t2 = t1.later(Duration::from_secs(1));
        assert_eq!(u.look(wants(&both, "w2", true), t2), Turn::Go);
        let t3 = t2.later(Duration::from_secs(1));
        assert_eq!(n.look(wants(&both, "w1", true), t3), Turn::Go);
        assert!(
            matches!(n.look(wants(&both, "w2", true), t3), Turn::Wait(_)),
            "the step ahead wants w2"
        );

        // To queue at a member, it waits for no look: only for one ahead that wants it too.
        let t4 = t3.later(Duration::from_secs(1));
        u.look(waits(&both), t4);
        let t5 = t4.later(Duration::from_secs(1));
        assert_eq!(n.look(wants(&both, "w2", false), t5), Turn::Go);
        assert!(matches!(
            n.look(wants(&both, "w2", true), t5),
            Turn::Wait(_)
        ));
        let t6 = t5.later(Duration::from_secs(1));
        u.look(wants(&both, "w1", false), t6);
        let t7 = t6.later(Duration::from_secs(1));
        assert!(matches!(
            n.look(wants(&both, "w1", false), t7),
            Turn::Wait(_)
        ));

        // Its run stopped looking at the step ahead: it holds no one back.
        let gone = t7.later(LOOK_HOLDS + Duration::from_secs(1));
        assert_eq!(n.look(wants(&both, "w1", false), gone), Turn::Go);
        assert_eq!(place(&n.look(waits(&both), gone)), 1);
    }

    /// Issue #1839: two normal plans' steps wait for #devs, plan a's first. Raised to high, plan
    /// b's waiting steps go ahead of plan a's, and take the member that frees up first; the plan
    /// keeps its new priority.
    #[test]
    fn raising_a_waiting_plans_priority_reorders_its_waiting_steps() {
        let line = Line::default();
        let start = Clock::now();
        let a = RunOrder::new(Some(1), Priority::Normal, 0, Order::default());
        let b = RunOrder::new(Some(2), Priority::Normal, 0, Order::default());
        let kept = Arc::new(Mutex::new(Order::default()));
        let keeping = kept.clone();
        b.set_keep(move |order| *keeping.lock().unwrap() = order.clone());
        let mut x = line.join(&a, "x", start);
        let mut y1 = line.join(&b, "y1", start.later(Duration::from_secs(1)));
        let mut y2 = line.join(&b, "y2", start.later(Duration::from_secs(2)));
        let at = start.later(Duration::from_secs(3));
        for spot in [&mut x, &mut y1, &mut y2] {
            spot.look(waits(&["w1"]), at);
        }
        let order = |line: &Line| {
            let mut places: Vec<(usize, String)> = line
                .places(at.at)
                .into_iter()
                .map(|(_, step, place)| (place.place, step))
                .collect();
            places.sort();
            places.into_iter().map(|(_, step)| step).collect::<Vec<_>>()
        };
        assert_eq!(order(&line), ["x", "y1", "y2"]);

        assert_eq!(b.set_priority(Priority::High), Some(Priority::Normal));
        assert_eq!(b.set_priority(Priority::High), None, "it already is");
        assert_eq!(order(&line), ["y1", "y2", "x"]);
        assert_eq!(kept.lock().unwrap().priority, Some(Priority::High));
        let high = line
            .places(at.at)
            .into_iter()
            .find(|(_, step, _)| step == "y1")
            .unwrap();
        assert_eq!((high.0, high.2.priority), (Some(2), Priority::High));

        // A member frees up: plan a's step finds it first, and waits for plan b's.
        let freed = at.later(Duration::from_secs(1));
        assert_eq!(place(&x.look(wants(&["w1"], "w1", true), freed)), 3);
        let next = freed.later(Duration::from_millis(500));
        assert_eq!(y1.look(wants(&["w1"], "w1", true), next), Turn::Go);

        // The boss restarts: plan b's run goes on from what it kept, at high, and its step
        // that still waits takes its place in line again, ahead of plan a's.
        drop((y1, y2));
        let restarted = RunOrder::new(Some(2), Priority::Normal, 0, kept.lock().unwrap().clone());
        assert_eq!(restarted.priority(), Priority::High);
        let later = next.later(Duration::from_secs(60));
        let mut again = line.join(&restarted, "y2", later);
        let turn = again.look(waits(&["w1"]), later);
        assert!(
            matches!(&turn, Turn::Wait(p) if p.place == 1 && p.priority == Priority::High),
            "{turn:?}"
        );
        assert_eq!(place(&x.look(waits(&["w1"]), later)), 2);
    }

    /// Issue #1839: a low plan's step waits behind a normal plan's. Past the limit (two hours by
    /// default) it moves up to normal, once, and waits at that priority from then on, ahead of
    /// the normal step that began to wait after it; its card says so, and its plan keeps it.
    #[test]
    fn a_low_priority_step_waiting_past_the_limit_moves_up() {
        let line = Line::default();
        let start = Clock::now();
        let low = RunOrder::new(Some(7), Priority::Low, 0, Order::default());
        let kept = Arc::new(Mutex::new(Order::default()));
        let keeping = kept.clone();
        low.set_keep(move |order| *keeping.lock().unwrap() = order.clone());
        let normal = RunOrder::default();
        let mut l = line.join(&low, "l", start);
        let minute = Duration::from_secs(60);
        let mut n = line.join(&normal, "n", start.later(minute));
        n.look(waits(&["w1"]), start.later(minute));

        let almost = start.later(DEFAULT_RAISE_AFTER - minute);
        n.look(waits(&["w1"]), almost);
        let turn = l.look(waits(&["w1"]), almost);
        assert!(
            matches!(&turn, Turn::Wait(p) if p.place == 2 && p.priority == Priority::Low && !p.raised),
            "{turn:?}"
        );

        let past = start.later(DEFAULT_RAISE_AFTER);
        let Turn::Wait(raised) = l.look(waits(&["w1"]), past) else {
            panic!("it waits");
        };
        assert_eq!(
            (raised.place, raised.priority, raised.raised),
            (1, Priority::Normal, true)
        );
        assert_eq!(
            raised.waiting(),
            "waiting for its turn: 1st in line for #devs (moved up to normal for waiting long)"
        );
        assert_eq!(
            kept.lock().unwrap().steps["l"].raised,
            Some(Priority::Normal)
        );
        n.look(waits(&["w1"]), past);
        assert_eq!(place(&n.look(waits(&["w1"]), past)), 2);

        // It moved up once: later still, it waits at normal.
        let later = past.later(DEFAULT_RAISE_AFTER * 2);
        let Turn::Wait(still) = l.look(waits(&["w1"]), later) else {
            panic!("it waits");
        };
        assert_eq!(still.priority, Priority::Normal);
        // Its plan's priority raised above it, it waits at its plan's; lowered, at normal still.
        low.set_priority(Priority::High);
        let Turn::Wait(high) = l.look(waits(&["w1"]), later) else {
            panic!("it waits");
        };
        assert_eq!((high.priority, high.raised), (Priority::High, false));
        low.set_priority(Priority::Low);
        let Turn::Wait(back) = l.look(waits(&["w1"]), later) else {
            panic!("it waits");
        };
        assert_eq!((back.priority, back.raised), (Priority::Normal, true));
    }

    /// Issue #1839: a step waiting in line moves up, down or to the top among the steps waiting
    /// for the same squad at its priority, and a plan waiting to start among the plans waiting
    /// at its priority: never past one of another priority, and not further than first or last.
    #[test]
    fn steps_in_line_and_waiting_plans_move_by_hand_within_their_priority() {
        let line = Line::default();
        let start = Clock::now();
        let runs: Vec<RunOrder> = (1..=4)
            .map(|n| RunOrder::new(Some(n), Priority::Normal, n * 1000, Order::default()))
            .collect();
        runs[3].set_priority(Priority::Urgent);
        let mut spots: Vec<LineSpot> = runs
            .iter()
            .enumerate()
            .map(|(n, run)| {
                let at = start.later(Duration::from_secs(n as u64));
                let mut spot = line.join(run, "s", at);
                spot.look(waits(&["w1"]), at);
                spot
            })
            .collect();
        let order = |line: &Line| {
            let mut places: Vec<(usize, u64)> = line
                .places(Instant::now())
                .into_iter()
                .map(|(plan, _, place)| (place.place, plan.unwrap()))
                .collect();
            places.sort();
            places.into_iter().map(|(_, plan)| plan).collect::<Vec<_>>()
        };
        for spot in &mut spots {
            spot.look(waits(&["w1"]), Clock::now());
        }
        assert_eq!(order(&line), [4, 1, 2, 3]);
        let moved = line.move_step(&runs[2], "s", Move::Top).unwrap();
        assert_eq!((moved.place, moved.priority), (2, Priority::Normal));
        assert_eq!(order(&line), [4, 3, 1, 2]);
        line.move_step(&runs[0], "s", Move::Down).unwrap();
        assert_eq!(order(&line), [4, 3, 2, 1]);
        line.move_step(&runs[0], "s", Move::Up).unwrap();
        assert_eq!(order(&line), [4, 3, 1, 2]);
        let err = line.move_step(&runs[2], "s", Move::Up).unwrap_err();
        assert_eq!(err.to_string(), "it is first in line already");
        let err = line.move_step(&runs[1], "s", Move::Down).unwrap_err();
        assert_eq!(err.to_string(), "it is last in line already");
        assert!(
            runs[2].now().steps["s"].place.is_some(),
            "its plan keeps it"
        );

        // Plans 1 to 3 wait to start at normal, plan 4 at urgent.
        let starts = |runs: &[RunOrder]| {
            let mut sorted = runs.to_vec();
            sorted.sort_by_key(RunOrder::start_key);
            sorted
                .iter()
                .map(|run| run.plan().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(starts(&runs), [4, 1, 2, 3]);
        assert_eq!(move_waiting_plan(&runs[2], &runs, Move::Top).unwrap(), 1);
        assert_eq!(starts(&runs), [4, 3, 1, 2]);
        assert!(runs[2].starts_before(&runs[0]) && runs[3].starts_before(&runs[2]));
        assert_eq!(move_waiting_plan(&runs[2], &runs, Move::Down).unwrap(), 2);
        assert_eq!(starts(&runs), [4, 1, 3, 2]);
        assert!(move_waiting_plan(&runs[1], &runs, Move::Down).is_err());
        assert!(runs[2].now().place.is_some(), "its plan keeps it");
    }

    /// Issue #1839: plan 1's step fix, sent to its member, waits there at its rank: its member
    /// is told each new rank, once, as another plan's step moves to the top ahead of it, as it
    /// moves up for waiting past the limit, and as its plan's priority changes; nothing once
    /// its task ended.
    #[test]
    fn a_queued_steps_member_is_told_each_new_rank() {
        let line = Line::default();
        let start = Clock::now();
        let (run, other) = (
            RunOrder::new(Some(1), Priority::Low, 0, Order::default()),
            RunOrder::new(Some(2), Priority::Low, 0, Order::default()),
        );
        let told = Arc::new(Mutex::new(Vec::new()));
        let telling = told.clone();
        run.set_tell(move |task, rank| telling.lock().unwrap().push((task, rank)));
        let mut fix = line.join(&run, "fix", start);
        let mut x = line.join(&other, "x", start.later(Duration::from_secs(1)));
        fix.look(waits(&["w1"]), start);
        x.look(waits(&["w1"]), start);
        let since = i64::try_from(start.unix_ms).unwrap();
        let rank = |priority, place| Rank {
            priority,
            place: Some(place),
        };
        let sent = run.step_rank("fix");
        assert_eq!(sent, rank(Priority::Low, since));
        run.sent_task("fix", 7, sent);
        assert!(told.lock().unwrap().is_empty(), "sent at that rank");

        line.move_step(&other, "x", Move::Top).unwrap();
        let later = start.later(DEFAULT_RAISE_AFTER);
        fix.look(waits(&["w1"]), later);
        run.set_priority(Priority::High);
        run.set_priority(Priority::High);
        assert_eq!(
            *told.lock().unwrap(),
            [
                (7, rank(Priority::Low, since + 1)),
                (7, rank(Priority::Normal, since + 1)),
                (7, rank(Priority::High, since + 1)),
            ]
        );

        run.task_ended("fix");
        run.set_priority(Priority::Urgent);
        assert_eq!(told.lock().unwrap().len(), 3, "its task ended");
    }

    /// Issue #1839: plan 1's step a and plan 2's steps b and c, normal, are queued at their
    /// member in that order, and plan 2's step d, moved up to high. Moving c to the top among
    /// the boss's normal steps there gives each its new place, which its member is told; d, at
    /// another priority, keeps its. A step that isn't queued there, or can't move so, doesn't.
    #[test]
    fn moving_a_step_queued_at_its_member_tells_the_member_its_new_place() {
        let start = Clock::now();
        let (one, two) = (
            RunOrder::new(Some(1), Priority::Normal, 0, Order::default()),
            RunOrder::new(Some(2), Priority::Normal, 0, Order::default()),
        );
        let told = Arc::new(Mutex::new(Vec::new()));
        for run in [&one, &two] {
            let telling = told.clone();
            run.set_tell(move |task, rank| telling.lock().unwrap().push((task, rank)));
        }
        let steps = [(&one, "a"), (&two, "b"), (&two, "c"), (&two, "d")];
        for (task, (run, step)) in (1..).zip(steps) {
            run.begin_wait(step, start.unix_ms + task * 1000);
            if step == "d" {
                assert!(run.raise(step, Priority::High));
            }
            run.sent_task(step, task, run.step_rank(step));
        }
        assert!(told.lock().unwrap().is_empty(), "each sent at its rank");
        let queued: Vec<(RunOrder, String)> = steps
            .iter()
            .map(|(run, step)| ((*run).clone(), (*step).to_owned()))
            .collect();

        assert_eq!(move_queued_step(&two, "c", &queued, Move::Top).unwrap(), 1);
        let since = i64::try_from(start.unix_ms).unwrap();
        let normal = |place| Rank {
            priority: Priority::Normal,
            place: Some(since + place),
        };
        assert_eq!(
            *told.lock().unwrap(),
            [(1, normal(1001)), (2, normal(1002)), (3, normal(1000))]
        );
        assert_eq!(
            one.now().steps["a"].place,
            Some(since + 1001),
            "its run keeps it"
        );
        assert_eq!(move_queued_step(&one, "a", &queued, Move::Down).unwrap(), 3);

        for (run, step, to) in [
            (&two, "c", Move::Up),
            (&two, "d", Move::Down),
            (&one, "x", Move::Up),
        ] {
            assert!(move_queued_step(run, step, &queued, to).is_err(), "{step}");
        }
        assert_eq!(told.lock().unwrap().len(), 5);
    }

    /// Issue #1839: the boss restarts while plan 3's steps fix and pr, a pull request step, wait
    /// in their member's queue: fix where its owner moved it by hand, pr since before the limit.
    /// Sent again with no rank, each keeps its wait until its model starts there, whatever kind
    /// of step it is: its member is told its rank again and the run keeps it, pr moves up once
    /// its member says it is queued, and fix still moves by hand. Once its model starts, or its
    /// task ends, a step's wait is over.
    #[test]
    fn a_step_queued_at_its_member_keeps_its_wait_after_a_restart_until_its_model_starts() {
        let now = Clock::now();
        let long_ago = now.unix_ms - millis(DEFAULT_RAISE_AFTER) - 1000;
        let wait = |since_ms, place| InLine {
            since_ms,
            raised: None,
            place,
        };
        let kept = Order {
            steps: BTreeMap::from([
                ("fix".to_owned(), wait(now.unix_ms - 1000, Some(7))),
                ("pr".to_owned(), wait(long_ago, None)),
            ]),
            ..Order::default()
        };
        let order = RunOrder::new(Some(3), Priority::Normal, 0, kept);
        let saved = Arc::new(Mutex::new(Order::default()));
        let saving = saved.clone();
        order.set_keep(move |now| *saving.lock().unwrap() = now.clone());
        let told = Arc::new(Mutex::new(Vec::new()));
        let telling = told.clone();
        order.set_tell(move |task, rank| telling.lock().unwrap().push((task, rank)));
        let mut run = RunLine {
            line: Line::default(),
            order: order.clone(),
            spots: HashMap::new(),
            waited: HashSet::new(),
            at_member: HashMap::new(),
        };
        run.sent("fix", 1, Rank::default());
        run.sent("pr", 2, Rank::default());
        run.settle(|_| false);
        let rank = |priority, place| Rank {
            priority,
            place: Some(place),
        };
        let pr_place = signed(long_ago);
        assert_eq!(
            *told.lock().unwrap(),
            [
                (1, rank(Priority::Normal, 7)),
                (2, rank(Priority::Normal, pr_place)),
            ]
        );
        assert_eq!(
            saved.lock().unwrap().steps["fix"].place,
            Some(7),
            "the run keeps it"
        );

        // Its member says pr waits in its queue: past the limit, it moves up.
        run.raise_queued();
        assert!(!run.queued_at_member(), "not said queued yet");
        let queued = Progress::new(Phase::Queued, "waiting for a free slot on w1");
        run.saw("fix", &queued);
        run.saw("pr", &queued);
        assert!(run.queued_at_member());
        run.raise_queued();
        assert_eq!(
            told.lock().unwrap().last(),
            Some(&(2, rank(Priority::High, pr_place)))
        );
        assert_eq!(
            saved.lock().unwrap().steps["pr"].raised,
            Some(Priority::High)
        );

        // fix still moves by hand among the boss's normal steps queued there.
        let other = RunOrder::new(Some(4), Priority::Normal, 0, Order::default());
        other.begin_wait("x", now.unix_ms);
        let queue = [
            (order.clone(), "fix".to_owned()),
            (other.clone(), "x".to_owned()),
        ];
        assert_eq!(
            move_queued_step(&order, "fix", &queue, Move::Down).unwrap(),
            2
        );
        assert_eq!(
            told.lock().unwrap().last(),
            Some(&(1, rank(Priority::Normal, 8)))
        );

        // Its model starts: fix's wait is over, and pr's goes on until its task ends.
        run.saw("fix", &Progress::new(Phase::Running, "working"));
        run.settle(|_| false);
        assert!(!saved.lock().unwrap().steps.contains_key("fix"));
        assert!(run.queued_at_member(), "pr still waits there");
        run.ended("pr");
        run.settle(|_| false);
        assert!(saved.lock().unwrap().steps.is_empty());
        assert!(!run.queued_at_member());
    }
}
