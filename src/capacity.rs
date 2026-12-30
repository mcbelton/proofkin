//! What each peer can take on, for the boss's AI (issue #1114): its load, its machine (the
//! agents sharing it and what it has now), the last hour of that machine, what its checks
//! typically take there and when it is expected to have room. Numbers only, besides peer,
//! squad, folder and check names: never paths, machine IDs or host names.
//!
//! The boss also reviews its peers' machines with it (see [`review`]): hourly, and when a
//! machine stays under pressure (repeated waits for memory or disk, checks taking twice their
//! usual time, or processor use over its ceiling with harm besides), it proposes changes to
//! their limits with the evidence; and once more after a machine's work folders moved (see
//! [`after_moves`]). A WSL agent its Windows host confirms is on the host's machine (see
//! [`crate::machine_link`]). Each agent enforces its own task budget, so a change to a
//! machine's budget goes to each of its agents that doesn't enforce it yet (#2408). A change
//! the owner dismissed isn't proposed again for a day without new evidence (see [`Dismissal`]).
//! It applies one itself only within the owner's ranges and with automatic limits on (see
//! [`act`]); otherwise the peer's owner gets it, to apply on the peer's own page.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::agent::{Agent, PeerInfo};
use crate::check_history::{TypicalCost, span};
use crate::protocol::{MachineInfo, MachineSample, ResourceLimits, WorkMove};
use crate::resources::{CPU_CEILING, gib, memory_floor};
use crate::telemetry::{HISTORY_MS, crossed};

/// Times in an hour a machine goes past a floor or its ceiling that put it under pressure.
pub const PRESSURE_WAITS: u32 = 3;
/// Checks running past twice their usual time at once that put a machine under pressure.
pub const LONG_CHECKS: usize = 2;
/// The fewest looks in an hour before a peer's waiting tasks say it needs more slots.
pub const FEWEST_LOOKS: u32 = 10;
/// The longest proposal text, and evidence line, a peer keeps; and the most evidence lines.
pub const MAX_TEXT: usize = 1_000;
pub const MAX_EVIDENCE: usize = 8;

/// How busy a peer says it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Load {
    pub running: u32,
    pub queued: u32,
    pub slots: u32,
    pub queue_limit: Option<u32>,
}

/// A peer's machine as it reports it now: the other agents on it, its work and what it has
/// left (its least free volume).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Machine {
    pub shared_with: Vec<String>,
    pub tasks_running: u32,
    pub task_budget: Option<u32>,
    pub checks_running: u32,
    pub checks_waiting: u32,
    pub check_slots: Option<u32>,
    pub processors: Option<u32>,
    pub cpu_percent: Option<u32>,
    pub memory_available: Option<u64>,
    pub memory_total: Option<u64>,
    pub disk_free: Option<u64>,
    pub disk_total: Option<u64>,
}

/// The last hour of a peer's machine: its extremes, and how many times work had to wait
/// because it went under a floor or over its ceiling.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LastHour {
    pub samples: usize,
    pub cpu_percent_max: Option<u32>,
    pub memory_available_min: Option<u64>,
    pub disk_free_min: Option<u64>,
    pub tasks_max: u32,
    pub checks_max: u32,
    pub memory_waits: u32,
    pub disk_waits: u32,
    pub cpu_waits: u32,
}

/// Whether a peer has room for a task now and, if not, in how long it is expected to,
/// from its queue and its checks' typical times (none: it can't say).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Room {
    pub now: bool,
    pub expected_in_ms: Option<u64>,
}

/// What one peer can take on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Capacity {
    pub name: String,
    pub paused: bool,
    pub load: Option<Load>,
    pub machine: Option<Machine>,
    pub last_hour: Option<LastHour>,
    /// Each check's typical time and cost there, by folder.
    pub checks: Vec<TypicalCost>,
    pub room: Room,
}

/// What a squad can take on: its connected members', the members not connected, and the
/// soonest room among them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SquadCapacity {
    pub name: String,
    pub members: Vec<Capacity>,
    pub offline: Vec<String>,
    pub room: Room,
}

/// What `peer` can take on, with the other connected `peers` (for who shares its machine),
/// the boss's machine `history` by machine ID, and its checks' typical `checks`.
pub fn of(
    peer: &PeerInfo,
    peers: &[PeerInfo],
    history: &BTreeMap<String, Vec<MachineSample>>,
    checks: Vec<TypicalCost>,
    now_ms: u64,
) -> Capacity {
    let last_hour = peer.machine.as_ref().and_then(|info| {
        let samples = history.get(&info.id)?;
        Some(last_hour(samples, &info.limits, now_ms))
    });
    let paused = peer.pause().is_some();
    Capacity {
        name: peer.name.clone(),
        paused,
        load: peer.load.map(|load| Load {
            running: load.running,
            queued: load.queued,
            slots: load.slots,
            queue_limit: load.queue_limit,
        }),
        machine: peer.machine.as_ref().map(|info| machine(info, peer, peers)),
        last_hour,
        room: room(peer, paused, typical(&checks)),
        checks,
    }
}

/// What squad `name` can take on, from its `members`' capacities (those of `all` that are
/// connected).
pub fn squad(name: &str, members: &[String], all: &[Capacity]) -> SquadCapacity {
    let (mut online, mut offline) = (Vec::new(), Vec::new());
    for member in members {
        match all.iter().find(|c| &c.name == member) {
            Some(capacity) => online.push(capacity.clone()),
            None => offline.push(member.clone()),
        }
    }
    let room = if online.iter().any(|c| c.room.now) {
        Room {
            now: true,
            expected_in_ms: Some(0),
        }
    } else {
        Room {
            now: false,
            expected_in_ms: online.iter().filter_map(|c| c.room.expected_in_ms).min(),
        }
    };
    SquadCapacity {
        name: name.to_owned(),
        members: online,
        offline,
        room,
    }
}

fn machine(info: &MachineInfo, peer: &PeerInfo, peers: &[PeerInfo]) -> Machine {
    let shared_with = peers
        .iter()
        .filter(|other| {
            other.name != peer.name && other.machine.as_ref().is_some_and(|m| m.id == info.id)
        })
        .map(|other| other.name.clone())
        .collect();
    let resources = info.resources.as_ref();
    let disk = resources.and_then(|r| {
        r.home_disk
            .iter()
            .chain(&r.worktree_disks)
            .min_by_key(|disk| disk.free)
            .copied()
    });
    Machine {
        shared_with,
        tasks_running: info.tasks_running,
        task_budget: info.task_budget,
        checks_running: info.checks_running,
        checks_waiting: info.checks_waiting,
        check_slots: info.check_slots,
        processors: resources.and_then(|r| r.processors),
        cpu_percent: resources.and_then(|r| r.cpu_percent),
        memory_available: resources.and_then(|r| r.memory_available),
        memory_total: resources.and_then(|r| r.memory_total),
        disk_free: disk.map(|disk| disk.free),
        disk_total: disk.map(|disk| disk.total),
    }
}

/// The last hour of `samples` (the boss's, oldest first) by the agent's `limits`: a wait is
/// a run of samples past a floor or the ceiling.
pub fn last_hour(samples: &[MachineSample], limits: &ResourceLimits, now_ms: u64) -> LastHour {
    let since = now_ms.saturating_sub(HISTORY_MS);
    let mut hour = LastHour::default();
    let mut was = crossed(&MachineSample::default(), limits);
    for sample in samples.iter().filter(|s| s.at_ms >= since) {
        hour.samples += 1;
        hour.cpu_percent_max = hour.cpu_percent_max.max(sample.cpu_percent);
        hour.memory_available_min = min_some(hour.memory_available_min, sample.memory_available);
        for disk in &sample.disks {
            hour.disk_free_min = min_some(hour.disk_free_min, Some(disk.free));
        }
        hour.tasks_max = hour.tasks_max.max(sample.tasks);
        hour.checks_max = hour.checks_max.max(sample.checks);
        let now = crossed(sample, limits);
        hour.memory_waits += u32::from(now.memory && !was.memory);
        hour.disk_waits += u32::from(now.disk && !was.disk);
        hour.cpu_waits += u32::from(now.cpu && !was.cpu);
        was = now;
    }
    hour
}

fn min_some(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// The median of the checks' typical times: about how long a slot stays taken.
fn typical(checks: &[TypicalCost]) -> Option<u64> {
    let mut times: Vec<u64> = checks.iter().map(|c| c.millis).collect();
    times.sort_unstable();
    times.get(times.len() / 2).copied()
}

fn room(peer: &PeerInfo, paused: bool, typical: Option<u64>) -> Room {
    let Some(load) = peer.load.filter(|_| !paused) else {
        return Room::default();
    };
    let budget_full = peer.machine.as_ref().is_some_and(|machine| {
        machine
            .task_budget
            .is_some_and(|budget| machine.tasks_running >= budget)
    });
    // A peer that withholds its machine's readings says itself whether it has room (#1214).
    let no_room = budget_full || load.room == Some(false);
    let free = load.slots.saturating_sub(load.running);
    if free > load.queued && !no_room {
        return Room {
            now: true,
            expected_in_ms: Some(0),
        };
    }
    // The tasks ahead of a new one, finishing a slot-full at a time.
    let ahead = load.queued.saturating_sub(free) + 1;
    let rounds = u64::from(ahead.div_ceil(load.slots.max(1)));
    Room {
        now: false,
        expected_in_ms: typical.map(|millis| millis.saturating_mul(rounds)),
    }
}

/// A change to one agent's limits the boss proposes, with why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitProposal {
    /// The agent whose limits change, by the boss's name for it.
    pub peer: String,
    /// The limits to set; those left out stay as they are.
    pub limits: ResourceLimits,
    /// What the boss saw and suggests, in a sentence.
    pub text: String,
    pub evidence: Vec<String>,
}

impl LimitProposal {
    /// Cut to [`MAX_TEXT`] and [`MAX_EVIDENCE`], redacted: as a peer keeps one.
    pub fn bounded(mut self) -> Self {
        let cut = |text: &str| {
            let text: String = text.chars().take(MAX_TEXT).collect();
            crate::redact::redact(&text).0
        };
        self.text = cut(&self.text);
        self.evidence.truncate(MAX_EVIDENCE);
        self.evidence = self.evidence.iter().map(|line| cut(line)).collect();
        self
    }
}

/// How many times in the last hour a peer was looked at with a load, and how many of
/// those it had tasks waiting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Looks {
    pub looks: u32,
    pub queued: u32,
}

/// A check running now past twice its usual time (see [`crate::check_history::runs_long`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LongCheck {
    pub peer: String,
    pub check: String,
    pub elapsed_ms: u64,
    pub usual_ms: u64,
}

/// Work of `peer` held for its machine's processor ceiling: a task or check whose progress
/// said, last at `at_ms`, that it waited for the processors (#2408).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub peer: String,
    pub at_ms: u64,
}

/// How long the boss doesn't propose a change again for a machine whose owner dismissed it,
/// unless new evidence comes (see [`Dismissal`]).
pub const DISMISSED_MS: u64 = 24 * HISTORY_MS;

/// The owner dismissed the change to `limits` proposed for the machine `machine` (its ID) at
/// `at_ms` (#2408): for [`DISMISSED_MS`] the boss doesn't propose it again for that machine,
/// unless new evidence comes since: memory or disk went short [`PRESSURE_WAITS`] times, or a
/// check went past twice its usual time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dismissal {
    pub machine: String,
    pub limits: ResourceLimits,
    pub at_ms: u64,
}

/// What the boss saw of its peers' machines.
pub struct Observed<'a> {
    pub peers: &'a [PeerInfo],
    pub history: &'a BTreeMap<String, Vec<MachineSample>>,
    pub looks: &'a BTreeMap<String, Looks>,
    pub long_checks: &'a [LongCheck],
    /// The work held for the processor ceiling lately, each peer's latest.
    pub held: &'a [Held],
    /// The changes the owner dismissed.
    pub dismissed: &'a [Dismissal],
    pub now_ms: u64,
}

/// The boss's review of each machine. A machine under pressure (work waited for memory or
/// disk [`PRESSURE_WAITS`] times in the hour, or [`LONG_CHECKS`] of its checks run past twice
/// their usual time, or processor use went over its ceiling [`PRESSURE_WAITS`] times with
/// harm besides, see [`pressure`]) gets a task budget one less than the most tasks that ran
/// at once under that pressure, when that is lower than the budget it works within, for each
/// of its agents that doesn't enforce it yet, and never a slot more. With `hourly`, a peer
/// whose tasks waited in at least half of [`FEWEST_LOOKS`] or more looks while its machine
/// stayed within its limits gets a slot more. A change the owner dismissed for the machine
/// isn't proposed again for a day, without new evidence (see [`Dismissal`]).
pub fn review(observed: &Observed, hourly: bool) -> Vec<LimitProposal> {
    let mut machines: BTreeMap<&str, Vec<&PeerInfo>> = BTreeMap::new();
    for peer in observed.peers {
        if let Some(machine) = &peer.machine {
            machines.entry(machine.id.as_str()).or_default().push(peer);
        }
    }
    let mut proposals = Vec::new();
    for (id, peers) in machines {
        let info = host_report(&peers);
        let samples = observed.history.get(id).map_or(&[][..], Vec::as_slice);
        let hour = last_hour(samples, &info.limits, observed.now_ms);
        let long: Vec<&LongCheck> = observed
            .long_checks
            .iter()
            .filter(|check| peers.iter().any(|peer| peer.name == check.peer))
            .collect();
        let since = observed.now_ms.saturating_sub(HISTORY_MS);
        let held: Vec<&Held> = observed
            .held
            .iter()
            .filter(|held| held.at_ms >= since && peers.iter().any(|peer| peer.name == held.peer))
            .collect();
        // A machine under pressure gets no slot more, even without a lower budget to propose.
        let lower = pressure(&peers, info, samples, &hour, &long, &held, observed.now_ms);
        let mut found = Vec::new();
        if !lower.is_empty() {
            found = lower;
        } else if hourly
            && hour.memory_waits + hour.disk_waits + hour.cpu_waits == 0
            && long.len() < LONG_CHECKS
        {
            found.extend(
                peers
                    .iter()
                    .filter_map(|peer| more_slots(peer, observed, &hour)),
            );
        }
        found.retain(|proposal| {
            !observed.dismissed.iter().any(|dismissal| {
                dismissal.machine == id
                    && dismissal.limits == proposal.limits
                    && observed.now_ms.saturating_sub(dismissal.at_ms) < DISMISSED_MS
                    && !new_evidence(
                        dismissal.at_ms,
                        samples,
                        &info.limits,
                        &long,
                        observed.now_ms,
                    )
            })
        });
        proposals.extend(found);
    }
    proposals
}

/// Whether more evidence came since `since_ms` than a proposal dismissed then had (#2408):
/// memory or disk went short [`PRESSURE_WAITS`] times since in `samples` (by the agent's
/// `limits`), or one of the checks running `long` now went past twice its usual time since.
fn new_evidence(
    since_ms: u64,
    samples: &[MachineSample],
    limits: &ResourceLimits,
    long: &[&LongCheck],
    now_ms: u64,
) -> bool {
    let mut was = samples
        .iter()
        .rev()
        .find(|sample| sample.at_ms <= since_ms)
        .map_or_else(
            || crossed(&MachineSample::default(), limits),
            |sample| crossed(sample, limits),
        );
    let (mut memory, mut disk) = (0, 0);
    for sample in samples.iter().filter(|sample| sample.at_ms > since_ms) {
        let now = crossed(sample, limits);
        memory += u32::from(now.memory && !was.memory);
        disk += u32::from(now.disk && !was.disk);
        was = now;
    }
    let went_long = long.iter().any(|check| {
        let started = now_ms.saturating_sub(check.elapsed_ms);
        started.saturating_add(check.usual_ms.saturating_mul(2)) > since_ms
    });
    memory >= PRESSURE_WAITS || disk >= PRESSURE_WAITS || went_long
}

/// Whether `limits` proposed to `peer` are in effect there (#2408): its own task budget is the
/// one proposed or past it the way the proposal went (lower, when it `lowers` the budget), and
/// it has at least the slots proposed. None of them proposed: no.
pub fn in_effect(limits: &ResourceLimits, lowers: bool, peer: &PeerInfo) -> bool {
    let budget = limits.machine_tasks.map(|proposed| {
        let own = peer
            .machine
            .as_ref()
            .and_then(|machine| machine.budget_of(&peer.name));
        own.is_some_and(|own| {
            if lowers {
                own <= proposed
            } else {
                own >= proposed
            }
        })
    });
    let slots = limits
        .tasks
        .map(|proposed| peer.load.is_some_and(|load| load.slots >= proposed));
    match (budget, slots) {
        (None, None) => false,
        (budget, slots) => budget.unwrap_or(true) && slots.unwrap_or(true),
    }
}

/// Whether `limits` lowers `peer`'s own task budget: it runs without one, or a higher one.
pub fn lowers(limits: &ResourceLimits, peer: &PeerInfo) -> bool {
    limits.machine_tasks.is_some_and(|proposed| {
        peer.machine
            .as_ref()
            .and_then(|machine| machine.budget_of(&peer.name))
            .is_none_or(|own| own > proposed)
    })
}

/// Whether a machine stayed under its floors and ceiling (by its agent's `limits`) in all of
/// its `samples` of the hour before `now_ms`, with one at least: a proposal made for it an
/// hour ago or more no longer applies (#2408).
pub fn calm_hour(samples: &[MachineSample], limits: &ResourceLimits, now_ms: u64) -> bool {
    let since = now_ms.saturating_sub(HISTORY_MS);
    let mut hour = samples
        .iter()
        .filter(|sample| sample.at_ms >= since)
        .peekable();
    hour.peek().is_some()
        && hour.all(|sample| {
            let over = crossed(sample, limits);
            !(over.memory || over.disk || over.cpu)
        })
}

/// "w1's machine", "the machine of w1 and w2".
fn machine_label(peers: &[&PeerInfo]) -> String {
    let mut names: Vec<&str> = peers.iter().map(|peer| peer.name.as_str()).collect();
    names.sort_unstable();
    match names.as_slice() {
        [] => "a machine".to_owned(),
        [one] => format!("{one}'s machine"),
        _ => format!("the machine of {}", and_list(&names)),
    }
}

/// "w1", "w1 and w2", "w1, w2 and w3".
fn and_list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The report of the machine `peers` share (grouped by it): one of its own agents', rather
/// than a WSL guest's (#2268, see [`crate::machine_link`]), with that agent's own limits.
fn host_report<'a>(peers: &[&'a PeerInfo]) -> &'a MachineInfo {
    let reports = || peers.iter().filter_map(|peer| peer.machine.as_ref());
    reports()
        .find(|machine| machine.joined_from.is_none())
        .or_else(|| reports().next())
        .expect("grouped by machine")
}

/// The agents of `peers`' machine whose own task budget counts the machine's tasks, sorted by
/// name, each with the budget it enforces, none for one that runs without a budget (#2408,
/// see [`MachineInfo::budgets`]). Its own agents, never its WSL guests (#2268): a guest's
/// budget counts only its own home's tasks, and when all of `peers` are guests, their host is
/// the boss's own machine.
fn budget_agents<'a>(peers: &[&'a PeerInfo]) -> Vec<(&'a PeerInfo, Option<u32>)> {
    let mut agents: Vec<(&PeerInfo, Option<u32>)> = peers
        .iter()
        .filter_map(|peer| {
            let machine = peer.machine.as_ref()?;
            machine
                .joined_from
                .is_none()
                .then(|| (*peer, machine.budget_of(&peer.name)))
        })
        .collect();
    agents.sort_by(|a, b| a.0.name.cmp(&b.0.name));
    agents
}

/// "its task budget is 4", or, when not all of its `agents` enforce the `least` one, which do:
/// "office and office2 enforce its task budget of 1, office3 one of 3; reader runs without
/// one" (#2408).
fn budget_text(agents: &[(&PeerInfo, Option<u32>)], least: u32) -> String {
    if agents.iter().all(|(_, own)| *own == Some(least)) {
        return format!("its task budget is {least}");
    }
    let mut by_budget: BTreeMap<u32, Vec<&str>> = BTreeMap::new();
    let mut without = Vec::new();
    for (peer, own) in agents {
        match own {
            Some(budget) => by_budget
                .entry(*budget)
                .or_default()
                .push(peer.name.as_str()),
            None => without.push(peer.name.as_str()),
        }
    }
    let mut parts = Vec::new();
    for (budget, names) in by_budget {
        parts.push(if budget == least {
            let verb = if names.len() == 1 {
                "enforces"
            } else {
                "enforce"
            };
            format!("{} {verb} its task budget of {least}", and_list(&names))
        } else {
            format!("{} one of {budget}", and_list(&names))
        });
    }
    let mut text = parts.join(", ");
    if !without.is_empty() {
        let verb = if without.len() == 1 { "runs" } else { "run" };
        text += &format!("; {} {verb} without one", and_list(&without));
    }
    text
}

/// `proposal` for each of `targets`, the agents of a machine's `agents` that a change to its
/// task budget goes to, as each enforces its own (#2408): when they aren't all of them, its
/// text names them, and says so when they all run without a budget.
fn proposals_for(
    proposal: LimitProposal,
    targets: &[(&PeerInfo, Option<u32>)],
    agents: usize,
) -> Vec<LimitProposal> {
    let mut text = proposal.text.clone();
    if targets.len() < agents {
        let names: Vec<&str> = targets.iter().map(|(peer, _)| peer.name.as_str()).collect();
        text += &format!(" for {}", and_list(&names));
        if targets.iter().all(|(_, own)| own.is_none()) {
            let verb = if names.len() == 1 { "runs" } else { "run" };
            text += &format!(", which {verb} without one");
        }
    }
    targets
        .iter()
        .map(|(peer, _)| LimitProposal {
            peer: peer.name.clone(),
            text: text.clone(),
            ..proposal.clone()
        })
        .collect()
}

/// A lower task budget for a machine under pressure: one less than the most tasks that ran at
/// once under that pressure, so that it would have run fewer. Each agent enforces its own
/// budget, so it goes to each of the machine's agents that doesn't enforce that one or a lower
/// one yet (see [`budget_agents`]): those that run without a budget, and those whose own is
/// higher (#2408). Processor use over the ceiling is pressure only with harm besides in the
/// same hour: memory or disk ran short, a check runs past twice its usual time, or work was
/// `held` for the processor ceiling. A build machine's work keeps its processors busy. None
/// when at most one task ran at once (a single task's pressure is the task's, not the
/// budget's), and when that budget is no lower than the one the machine works within: the
/// least its agents enforce, else its agents' slots but a paused agent's (as in `room`), else
/// the most tasks it ran at once in the hour. Where its agents enforce that budget or a lower
/// one, though, those that don't get the least they enforce, as it is under pressure with harm:
/// never a budget higher than one of its agents already enforces.
fn pressure(
    peers: &[&PeerInfo],
    info: &MachineInfo,
    samples: &[MachineSample],
    hour: &LastHour,
    long: &[&LongCheck],
    held: &[&Held],
    now_ms: u64,
) -> Vec<LimitProposal> {
    let short = hour.memory_waits >= PRESSURE_WAITS || hour.disk_waits >= PRESSURE_WAITS;
    let harmed = short || !long.is_empty() || !held.is_empty();
    let cpu = hour.cpu_waits >= PRESSURE_WAITS && harmed;
    if !short && !cpu && long.len() < LONG_CHECKS {
        return Vec::new();
    }
    // The most tasks at once while it was past a floor or its ceiling, when that counts, and,
    // when only its checks running long put it under pressure, now.
    let since = now_ms.saturating_sub(HISTORY_MS);
    let past = samples
        .iter()
        .filter(|sample| sample.at_ms >= since)
        .filter(|sample| {
            let over = crossed(sample, &info.limits);
            over.memory || over.disk || (cpu && over.cpu)
        })
        .map(|sample| sample.tasks)
        .max()
        .unwrap_or(0);
    let now = if !short && !cpu {
        info.tasks_running
    } else {
        0
    };
    let tasks = past.max(now);
    if tasks <= 1 {
        return Vec::new();
    }
    let one_less = tasks - 1;
    let slots: u32 = peers
        .iter()
        .filter_map(|peer| peer.load.filter(|_| peer.pause().is_none()))
        .map(|load| load.slots)
        .sum();
    let agents = budget_agents(peers);
    let enforced = agents.iter().filter_map(|(_, own)| *own).min();
    let current = enforced
        .or((slots > 0).then_some(slots))
        .unwrap_or(hour.tasks_max);
    // No lower than the budget its agents enforce, it only extends that budget to the agents
    // that don't, never a higher one: under pressure, harm shows (see above).
    if one_less >= current && enforced.is_none() {
        return Vec::new();
    }
    let budget = one_less.min(current);
    let targets: Vec<(&PeerInfo, Option<u32>)> = agents
        .iter()
        .copied()
        .filter(|(_, own)| own.is_none_or(|own| own > budget))
        .collect();
    if targets.is_empty() {
        return Vec::new();
    }
    let mut evidence = Vec::new();
    if hour.memory_waits >= PRESSURE_WAITS {
        let total = samples.iter().rev().find_map(|s| s.memory_total);
        let floor = total.map_or_else(
            || "its floor".to_owned(),
            |total| gib(memory_floor(total, &info.limits)),
        );
        evidence.push(format!(
            "memory went under {floor} {} times in the last hour",
            hour.memory_waits
        ));
    }
    if hour.disk_waits >= PRESSURE_WAITS {
        evidence.push(format!(
            "free disk space went under its floor {} times in the last hour",
            hour.disk_waits
        ));
    }
    if cpu {
        evidence.push(format!(
            "processor use went over {}% {} times in the last hour",
            info.limits.cpu_ceiling.unwrap_or(CPU_CEILING),
            hour.cpu_waits
        ));
        if !held.is_empty() {
            let mut names: Vec<&str> = held.iter().map(|held| held.peer.as_str()).collect();
            names.sort_unstable();
            names.dedup();
            evidence.push(format!(
                "work on {} waited for the processor ceiling in the last hour",
                and_list(&names)
            ));
        }
    }
    if long.len() >= LONG_CHECKS {
        evidence.push(format!(
            "{} checks run past twice their usual time",
            long.len()
        ));
    }
    let headline = evidence[0].clone();
    for check in long {
        evidence.push(format!(
            "check {} on {} has run {}, usually {}",
            check.check,
            check.peer,
            span(check.elapsed_ms),
            span(check.usual_ms)
        ));
    }
    let (ran, when) = if now > past {
        ("run", "while its checks run long")
    } else {
        ("ran", "while it was past a floor or its ceiling")
    };
    evidence.push(if budget == one_less {
        format!("{tasks} tasks {ran} at once {when}: a budget of {budget} is one less")
    } else {
        format!("{tasks} tasks {ran} at once {when}")
    });
    let whose = if peers.iter().any(|peer| peer.pause().is_some()) {
        "its agents that aren't paused"
    } else {
        "its agents"
    };
    evidence.push(match enforced {
        Some(least) => budget_text(&agents, least),
        None if slots == 0 => {
            format!("without a task budget, it ran up to {current} tasks at once in the last hour")
        }
        None => format!("without a task budget, {whose} run up to {current} tasks"),
    });
    let proposal = LimitProposal {
        peer: String::new(),
        limits: ResourceLimits {
            machine_tasks: Some(budget),
            ..ResourceLimits::default()
        },
        text: format!(
            "{}: {headline} while {tasks} tasks {ran} at once; suggest a machine task budget of \
             {budget}",
            machine_label(peers)
        ),
        evidence,
    };
    proposals_for(proposal, &targets, agents.len())
}

/// A slot more for a peer whose tasks kept waiting while its machine had room.
fn more_slots(peer: &PeerInfo, observed: &Observed, hour: &LastHour) -> Option<LimitProposal> {
    let load = peer.load?;
    let looks = observed.looks.get(&peer.name)?;
    if looks.looks < FEWEST_LOOKS || looks.queued * 2 < looks.looks {
        return None;
    }
    let slots = load.slots + 1;
    let mut evidence = vec![
        format!(
            "tasks waited for its slots in {} of {} looks in the last hour",
            looks.queued, looks.looks
        ),
        format!(
            "its machine waited for no memory, disk or processors in {} samples",
            hour.samples
        ),
    ];
    if let Some(memory) = hour.memory_available_min {
        evidence.push(format!("the least memory available was {}", gib(memory)));
    }
    if let Some(cpu) = hour.cpu_percent_max {
        evidence.push(format!("processor use peaked at {cpu}%"));
    }
    Some(LimitProposal {
        peer: peer.name.clone(),
        limits: ResourceLimits {
            tasks: Some(slots),
            ..ResourceLimits::default()
        },
        text: format!(
            "{}: tasks waited in {} of {} looks in the last hour while its machine stayed \
             within its limits; suggest {} run {slots} tasks at once",
            peer.name, looks.queued, looks.looks, peer.name
        ),
        evidence,
    })
}

/// A boss's look at a machine whose work folders moved (#2268): which machine and move, and
/// the higher task budget it suggests, if the move freed processors for more tasks, for each
/// of the machine's agents whose own budget is lower (#2408).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveLook {
    pub machine: String,
    pub at_ms: u64,
    pub proposals: Vec<LimitProposal>,
}

/// The boss's look at each machine whose work folders moved (`proofkin setup work-drive`),
/// once checks there since measured it again (#2268): what antivirus kept busy of its
/// processors for each check running, before the move and since (see [`raise`]). A machine
/// that waited for memory, disk or its processors in the last hour, or whose checks run long,
/// gets no look until it is calm again, as it gets no slot more.
pub fn after_moves(observed: &Observed) -> Vec<MoveLook> {
    let mut machines: BTreeMap<&str, Vec<&PeerInfo>> = BTreeMap::new();
    for peer in observed.peers {
        if let Some(machine) = &peer.machine {
            machines.entry(machine.id.as_str()).or_default().push(peer);
        }
    }
    let mut looks = Vec::new();
    for (id, peers) in machines {
        let info = host_report(&peers);
        let Some(moved) = info.moved else {
            continue;
        };
        let samples = observed.history.get(id).map_or(&[][..], Vec::as_slice);
        let hour = last_hour(samples, &info.limits, observed.now_ms);
        let long = observed
            .long_checks
            .iter()
            .filter(|check| peers.iter().any(|peer| peer.name == check.peer))
            .count();
        if hour.memory_waits + hour.disk_waits + hour.cpu_waits > 0 || long >= LONG_CHECKS {
            continue;
        }
        looks.push(MoveLook {
            machine: id.to_owned(),
            at_ms: moved.at_ms,
            proposals: raise(&peers, info, &moved),
        });
    }
    looks
}

/// The higher task budget for the machine of `peers`, as `info` reports it, after its work
/// folders `moved`. The processors the move freed, at the budget the checks since ran under
/// (what antivirus kept busy for each check running before the move, less what it keeps busy
/// since, times that budget), make room for as many more tasks, each taking what a check keeps
/// busy itself with antivirus's share since (or, where the checks' own use wasn't measured, its
/// share of the machine's processors at that budget), at least one processor: up to double the
/// budget. It goes to each of the machine's agents whose own budget is lower (see
/// [`budget_agents`], #2408). None when that is no task, when none of its agents enforces a
/// task budget, and when the least they enforce changed since to below that one or to the one
/// suggested or more.
fn raise(peers: &[&PeerInfo], info: &MachineInfo, moved: &WorkMove) -> Vec<LimitProposal> {
    let agents = budget_agents(peers);
    let (Some(base), Some(current)) = (
        moved.budget,
        agents.iter().filter_map(|(_, own)| *own).min(),
    ) else {
        return Vec::new();
    };
    let (before, after) = (moved.before, moved.after);
    let each = before.antivirus.saturating_sub(after.antivirus);
    let freed = u64::from(each) * u64::from(base);
    let processors = info.resources.as_ref().and_then(|r| r.processors);
    let (per_task, task) = match (after.own, processors) {
        (Some(own), _) => (
            u64::from(own) + u64::from(after.antivirus),
            format!(
                "a check keeps {} processors busy itself, and antivirus {} more",
                thousandths(own.into()),
                thousandths(after.antivirus.into())
            ),
        ),
        (None, Some(processors)) => {
            let share = u64::from(processors) * 1000 / u64::from(base.max(1));
            (
                share,
                format!(
                    "its {processors} processors shared by {base} tasks are {} each",
                    thousandths(share)
                ),
            )
        }
        (None, None) => return Vec::new(),
    };
    let more = u32::try_from(freed / per_task.max(1000))
        .unwrap_or(u32::MAX)
        .min(base);
    let budget = base.saturating_add(more);
    if more == 0 || current < base || current >= budget {
        return Vec::new();
    }
    let mut evidence = vec![
        format!(
            "before its work folders moved, antivirus kept {} processors busy for each check \
             running ({} checks)",
            thousandths(before.antivirus.into()),
            before.checks
        ),
        format!(
            "since, {} ({} checks): {} fewer for each",
            thousandths(after.antivirus.into()),
            after.checks,
            thousandths(each.into())
        ),
        format!(
            "at its task budget of {base}, the move freed {} processors",
            thousandths(freed)
        ),
        task,
        format!(
            "{more} more {} in what it freed: a budget of {budget}",
            if more == 1 { "task fits" } else { "tasks fit" }
        ),
    ];
    if current != base {
        evidence.push(format!("its task budget is {current} now"));
    }
    let targets: Vec<(&PeerInfo, Option<u32>)> = agents
        .iter()
        .copied()
        .filter(|(_, own)| own.is_some_and(|own| own < budget))
        .collect();
    let proposal = LimitProposal {
        peer: String::new(),
        limits: ResourceLimits {
            machine_tasks: Some(budget),
            ..ResourceLimits::default()
        },
        text: format!(
            "{}: since its work folders moved, antivirus keeps {} fewer processors busy at its \
             task budget of {base}; suggest a machine task budget of {budget}",
            machine_label(peers),
            thousandths(freed)
        ),
        evidence,
    };
    proposals_for(proposal, &targets, agents.len())
}

/// `n` thousandths of a processor, to a tenth: "2.8".
fn thousandths(n: u64) -> String {
    let tenths = n.saturating_add(50) / 100;
    format!("{}.{}", tenths / 10, tenths % 10)
}

/// Whether `peer` lets this agent change its limits: its control grant covers them.
pub fn may_set_limits(peer: &PeerInfo) -> bool {
    peer.can_control && peer.control_scope.limits
}

/// Why this agent can't set the limits of `name`, which doesn't let it (see
/// [`may_set_limits`]).
pub fn not_allowed(name: &str) -> String {
    format!("{name} doesn't let this agent change its limits")
}

/// The command that sets `limits` on an agent, for its owner to run on its machine: "proofkin
/// agent limits --machine-tasks 2 --profile <its profile>", as only its owner knows its profile.
pub fn limits_command(limits: &ResourceLimits) -> String {
    let ResourceLimits {
        memory_floor,
        disk_floor,
        cpu_ceiling,
        machine_tasks,
        tasks,
        queue,
    } = *limits;
    let mut command = "proofkin agent limits".to_owned();
    for (flag, value) in [
        ("memory-floor", memory_floor),
        ("disk-floor", disk_floor),
        ("cpu-ceiling", cpu_ceiling.map(u64::from)),
        ("machine-tasks", machine_tasks.map(u64::from)),
        ("tasks", tasks.map(u64::from)),
        ("queue", queue.map(u64::from)),
    ] {
        if let Some(value) = value {
            command += &format!(" --{flag} {value}");
        }
    }
    command + " --profile <its profile>"
}

/// Whether the boss may apply `proposal` to `peer` itself: automatic limits are on (`auto`),
/// the peer lets it change its limits, and the change is within its owner's ranges. If not,
/// why.
pub fn decide(proposal: &LimitProposal, peer: Option<&PeerInfo>, auto: bool) -> Result<(), String> {
    if !auto {
        return Err("automatic limits are off".to_owned());
    }
    let name = &proposal.peer;
    let peer = peer.ok_or_else(|| format!("{name} is not connected"))?;
    if !may_set_limits(peer) {
        return Err(not_allowed(name));
    }
    let bounds = peer
        .machine
        .as_ref()
        .and_then(|machine| machine.owner.as_ref())
        .map(|owner| owner.bounds);
    match bounds.map(|bounds| bounds.check(&proposal.limits)) {
        Some(Err(error)) => Err(format!("it is outside its owner's ranges: {error:#}")),
        _ => Ok(()),
    }
}

/// What became of a proposal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    /// The boss set the limits.
    Applied,
    /// Sent to the peer, whose owner may apply it on its own page; why the boss didn't.
    Offered { why: String },
    /// Neither: only the boss shows it; why.
    Kept { why: String },
}

/// Applies `proposal` if [`decide`] allows it and the peer takes it; otherwise sends it to
/// the peer for its owner.
pub async fn act(agent: &Agent, proposal: &LimitProposal, auto: bool) -> Outcome {
    let peer = agent
        .peers()
        .into_iter()
        .find(|peer| peer.name == proposal.peer);
    let why = match decide(proposal, peer.as_ref(), auto) {
        Ok(()) => {
            match agent
                .request_peer_limits(&proposal.peer, proposal.limits, false)
                .await
            {
                Ok(_) => return Outcome::Applied,
                Err(error) => format!("{} refused it: {error:#}", proposal.peer),
            }
        }
        Err(why) => why,
    };
    match agent.send_limit_proposal(&proposal.peer, proposal) {
        Ok(()) => Outcome::Offered { why },
        Err(error) => Outcome::Kept {
            why: format!("{why}; {error:#}"),
        },
    }
}

/// A proposal this agent received, for its owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Received {
    /// The agent that proposed it, by this agent's name for it.
    pub from: String,
    pub at_ms: u64,
    pub proposal: LimitProposal,
}

/// What drafting a plan is told about capacity: the rules, then each connected peer's load,
/// machine and checks' typical times, in numbers.
pub fn prompt_text(capacities: &[Capacity]) -> String {
    let mut text = String::new();
    for capacity in capacities {
        text += &format!("- @{}:", capacity.name);
        if capacity.paused {
            text += " paused;";
        }
        match capacity.load {
            Some(load) => {
                text += &format!(
                    " {} of {} slots busy, {} queued",
                    load.running, load.slots, load.queued
                );
            }
            None => text += " load unknown",
        }
        if let Some(machine) = &capacity.machine {
            if !machine.shared_with.is_empty() {
                text += &format!(
                    "; shares its machine with {}",
                    machine.shared_with.join(", ")
                );
            }
            text += &format!("; machine runs {} tasks", machine.tasks_running);
            if let Some(budget) = machine.task_budget {
                text += &format!(" of a budget of {budget}");
            }
            text += &format!(", {} checks", machine.checks_running);
            if let Some(memory) = machine.memory_available {
                text += &format!(", {} memory free", gib(memory));
            }
            if let Some(processors) = machine.processors {
                text += &format!(", {processors} processors");
            }
        }
        if let Some(hour) = &capacity.last_hour {
            let waits = hour.memory_waits + hour.disk_waits + hour.cpu_waits;
            if waits > 0 {
                text += &format!("; work waited for resources {waits} times in the last hour");
            }
        }
        for check in capacity.checks.iter().take(6) {
            text += &format!(
                "; {}:{} usually {}",
                check.folder,
                check.check,
                span(check.millis)
            );
            if let Some(memory) = check.peak_memory {
                text += &format!(" and {} memory", gib(memory));
            }
        }
        text += "\n";
    }
    if capacities.is_empty() {
        text += "- none: no peer is connected\n";
    }
    text
}

/// What drafting and leads are told to do with capacity.
pub const RULES: &str = "Use capacity when you choose where steps run: prefer a squad \
(`#squad:folder`) to a pinned peer unless the plan needs one machine (its steps share a \
worktree or a build cache); stagger heavy steps (long or memory-hungry checks, builds) with \
`after` rather than start them together on one machine; and say in the plan's description \
(`about:`) why work goes where it does.";

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::agent::PeerLoad;
    use crate::protocol::{
        Bounds, ChecksUse, ControlScope, DiskSpace, MachineResources, OwnerLimits,
    };

    const GIB: u64 = 1 << 30;
    pub(crate) const MACHINE: &str = "6c1d2f3a-0000-4000-8000-000000000001";
    pub(crate) const NOW: u64 = 10 * HISTORY_MS;

    /// A peer `name` with `slots`, `running` and `queued` tasks, on [`MACHINE`] with a task
    /// budget of 4.
    pub(crate) fn peer(name: &str, slots: u32, running: u32, queued: u32) -> PeerInfo {
        PeerInfo {
            name: name.into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: Vec::new(),
            shares: Vec::new(),
            owner: None,
            role: None,
            agent: None,
            load: Some(PeerLoad {
                running,
                queued,
                slots,
                queue_limit: Some(10),
                ..PeerLoad::default()
            }),
            paused: false,
            can_control: true,
            control_scope: ControlScope::default(),
            availability: Default::default(),
            machine: Some(MachineInfo {
                id: MACHINE.into(),
                tasks_running: running,
                checks_running: 2,
                checks_waiting: 1,
                resources: Some(MachineResources {
                    processors: Some(8),
                    cpu_percent: Some(70),
                    memory_total: Some(16 * GIB),
                    memory_available: Some(3 * GIB),
                    home_disk: Some(DiskSpace {
                        free: 50 * GIB,
                        total: 500 * GIB,
                    }),
                    worktree_disks: vec![DiskSpace {
                        free: 40 * GIB,
                        total: 200 * GIB,
                    }],
                    worktrees_size: Some(9 * GIB),
                    session_logs_size: None,
                }),
                task_budget: Some(4),
                check_slots: Some(2),
                limits: ResourceLimits::default(),
                owner: Some(OwnerLimits {
                    limits: ResourceLimits::default(),
                    bounds: Bounds::new(
                        &ResourceLimits::default(),
                        &crate::protocol::LimitRanges {
                            tasks_max: Some(3),
                            ..Default::default()
                        },
                        None,
                        Some(4),
                    ),
                    set_by: None,
                }),
                host: None,
                guests: Vec::new(),
                moved: None,
                joined_from: None,
                budgets: Default::default(),
            }),
            models: Default::default(),
            offers: Default::default(),
            refusals: Vec::new(),
        }
    }

    /// A sample `minutes` before [`NOW`] with `memory` GiB available of 16 and `checks`.
    pub(crate) fn sample(minutes: u64, memory: u64, tasks: u32, checks: u32) -> MachineSample {
        MachineSample {
            at_ms: NOW - minutes * 60_000,
            cpu_percent: Some(60),
            memory_total: Some(16 * GIB),
            memory_available: Some(memory * GIB),
            disks: vec![DiskSpace {
                free: 50 * GIB,
                total: 500 * GIB,
            }],
            tasks,
            checks,
            ..MachineSample::default()
        }
    }

    fn cost() -> TypicalCost {
        TypicalCost {
            folder: "app".into(),
            check: "test".into(),
            millis: 600_000,
            peak_memory: Some(3 * GIB),
            cpu_millis: Some(1_200_000),
        }
    }

    /// The object keys of `value`, sorted.
    fn keys(value: &serde_json::Value) -> Vec<&str> {
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        keys
    }

    /// Every string in `value`.
    fn strings(value: &serde_json::Value, found: &mut Vec<String>) {
        match value {
            serde_json::Value::String(s) => found.push(s.clone()),
            serde_json::Value::Array(items) => items.iter().for_each(|v| strings(v, found)),
            serde_json::Value::Object(map) => map.values().for_each(|v| strings(v, found)),
            _ => {}
        }
    }

    #[test]
    fn capacity_has_load_machine_hour_checks_and_room_in_numbers_and_names_only() {
        let peers = [peer("w1", 2, 2, 1), peer("w2", 2, 1, 0)];
        let history = BTreeMap::from([(
            MACHINE.to_owned(),
            vec![
                sample(70, 8, 1, 0),
                sample(30, 1, 3, 2),
                sample(10, 6, 2, 1),
            ],
        )]);
        let capacity = of(&peers[0], &peers, &history, vec![cost()], NOW);
        let json = serde_json::to_value(&capacity).unwrap();
        assert_eq!(
            keys(&json),
            [
                "checks",
                "last_hour",
                "load",
                "machine",
                "name",
                "paused",
                "room"
            ]
        );
        assert_eq!(
            keys(&json["load"]),
            ["queue_limit", "queued", "running", "slots"]
        );
        assert_eq!(
            keys(&json["machine"]),
            [
                "check_slots",
                "checks_running",
                "checks_waiting",
                "cpu_percent",
                "disk_free",
                "disk_total",
                "memory_available",
                "memory_total",
                "processors",
                "shared_with",
                "task_budget",
                "tasks_running",
            ]
        );
        assert_eq!(
            keys(&json["last_hour"]),
            [
                "checks_max",
                "cpu_percent_max",
                "cpu_waits",
                "disk_free_min",
                "disk_waits",
                "memory_available_min",
                "memory_waits",
                "samples",
                "tasks_max",
            ]
        );
        assert_eq!(keys(&json["room"]), ["expected_in_ms", "now"]);
        assert_eq!(json["machine"]["shared_with"], serde_json::json!(["w2"]));
        assert_eq!(
            json["machine"]["disk_free"],
            40 * GIB,
            "the least free volume"
        );
        // The sample from 70 minutes ago is out of the hour; one went under the floor.
        assert_eq!(json["last_hour"]["samples"], 2);
        assert_eq!(json["last_hour"]["memory_waits"], 1);
        assert_eq!(json["last_hour"]["memory_available_min"], GIB);
        // Both slots taken and one queued: a new task starts with it, after a round of its
        // typical check.
        assert_eq!(json["room"]["now"], false);
        assert_eq!(json["room"]["expected_in_ms"], 600_000);
        let mut found = Vec::new();
        strings(&json, &mut found);
        found.sort_unstable();
        assert_eq!(
            found,
            ["app", "test", "w1", "w2"],
            "peer, folder and check names"
        );
        assert!(!json.to_string().contains(MACHINE), "no machine ID");

        let free = of(&peers[1], &peers, &history, Vec::new(), NOW);
        assert_eq!(
            free.room,
            Room {
                now: true,
                expected_in_ms: Some(0)
            }
        );
        let all = [capacity, free];
        let team = squad("devs", &["w1".into(), "w2".into(), "w3".into()], &all);
        assert_eq!(team.members.len(), 2);
        assert_eq!(team.offline, ["w3"]);
        assert!(team.room.now);
        let busy = squad("busy", &["w1".into()], &all);
        assert_eq!(busy.room.expected_in_ms, Some(600_000));
    }

    /// Issue #1214: a peer that withholds its machine's readings from this boss has no machine
    /// or last hour here, and says itself whether it has room.
    #[test]
    fn a_peer_withholding_its_machine_has_room_by_what_it_says() {
        let mut withheld = peer("w1", 2, 0, 0);
        withheld.machine = None;
        let base = withheld.load.unwrap();
        let load = |room| PeerLoad {
            room: Some(room),
            machine_withheld: true,
            ..base
        };
        withheld.load = Some(load(false));
        let history = BTreeMap::new();
        let capacity = of(&withheld, &[], &history, vec![cost()], NOW);
        assert_eq!((capacity.machine, capacity.last_hour), (None, None));
        assert!(!capacity.room.now, "a slot free, but no room");
        withheld.load = Some(load(true));
        assert!(of(&withheld, &[], &history, Vec::new(), NOW).room.now);
    }

    fn pressured() -> BTreeMap<String, Vec<MachineSample>> {
        // Memory under 2 GiB four times, three tasks and two checks at once each time.
        let mut samples = Vec::new();
        for start in [50, 40, 30, 20] {
            samples.push(sample(start, 6, 2, 1));
            samples.push(sample(start - 2, 1, 3, 2));
        }
        BTreeMap::from([(MACHINE.to_owned(), samples)])
    }

    /// Two checks running past twice their usual time, on w2 and w1.
    fn running_long() -> [LongCheck; 2] {
        [
            LongCheck {
                peer: "w2".into(),
                check: "test".into(),
                elapsed_ms: 40 * 60_000,
                usual_ms: 12 * 60_000,
            },
            LongCheck {
                peer: "w1".into(),
                check: "clippy".into(),
                elapsed_ms: 30 * 60_000,
                usual_ms: 10 * 60_000,
            },
        ]
    }

    /// A machine under pressure gets a budget one less than the most tasks that ran at once
    /// under it, with its evidence. Its agents each enforce their own budget of 4, so the lower
    /// one goes to both (#2408).
    #[test]
    fn a_machine_under_pressure_gets_a_lower_budget_with_its_evidence() {
        let peers = [peer("w1", 2, 2, 0), peer("w2", 2, 1, 0)];
        let history = pressured();
        let looks = BTreeMap::new();
        let observed = Observed {
            peers: &peers,
            history: &history,
            looks: &looks,
            long_checks: &[],
            held: &[],
            dismissed: &[],
            now_ms: NOW,
        };
        let proposals = review(&observed, false);
        let to: Vec<&str> = proposals.iter().map(|p| p.peer.as_str()).collect();
        assert_eq!(to, ["w1", "w2"], "{proposals:?}");
        assert_eq!(proposals[0].text, proposals[1].text);
        assert_eq!(proposals[0].evidence, proposals[1].evidence);
        let proposal = &proposals[0];
        // 3 tasks ran at once under that pressure: a budget of 2 would have run fewer.
        assert_eq!(proposal.limits.machine_tasks, Some(2));
        assert_eq!(
            proposal.text,
            "the machine of w1 and w2: memory went under 2 GiB 4 times in the last hour while 3 \
             tasks ran at once; suggest a machine task budget of 2"
        );
        assert_eq!(
            proposal.evidence,
            [
                "memory went under 2 GiB 4 times in the last hour",
                "3 tasks ran at once while it was past a floor or its ceiling: a budget of 2 is \
                 one less",
                "its task budget is 4",
            ]
        );

        // Two checks running past twice their usual time are pressure too.
        let calm = BTreeMap::from([(MACHINE.to_owned(), vec![sample(5, 8, 1, 1)])]);
        let long = running_long();
        let slow = review(
            &Observed {
                history: &calm,
                long_checks: &long,
                ..observed
            },
            false,
        );
        assert_eq!(slow.len(), 2, "{slow:?}");
        // The 2 tasks running them run at once now.
        assert_eq!(
            slow[0].text,
            "the machine of w1 and w2: 2 checks run past twice their usual time while 2 tasks \
             run at once; suggest a machine task budget of 1"
        );
        assert!(
            slow[0]
                .evidence
                .contains(&"check test on w2 has run 40 min, usually 12 min".to_owned()),
            "{slow:?}"
        );
        // Past its floor too, the budget is one less than the 3 tasks that ran then, though 4
        // run now while its checks run long.
        let mut busier = peers.clone();
        busier[0].machine.as_mut().unwrap().tasks_running = 4;
        let both = review(
            &Observed {
                peers: &busier,
                long_checks: &long,
                ..observed
            },
            false,
        );
        assert_eq!(both.len(), 2, "{both:?}");
        assert_eq!(both[0].limits.machine_tasks, Some(2));
        assert_eq!(both[0].text, proposal.text);
        // One long check alone isn't pressure, nor is a calm hour.
        let one = review(
            &Observed {
                history: &calm,
                long_checks: &long[..1],
                ..observed
            },
            false,
        );
        assert!(one.is_empty(), "{one:?}");
    }

    /// Issue #1571: a paused peer's slots run nothing, so they don't count in the budget its
    /// machine works within, and the budget proposed is one less than the most tasks that ran
    /// at once under pressure: 1 while 2 ran, not 3. Neither agent enforces a budget, so both
    /// get it, the paused one too, which runs without one once it resumes (#2408). Processor
    /// use over its ceiling is pressure here as w1's checks waited for it (#2408).
    #[test]
    fn a_paused_peers_slots_dont_count_and_the_budget_is_one_less_than_ran_under_pressure() {
        let mut peers = [
            peer("w1", 2, 2, 0),
            PeerInfo {
                paused: true,
                ..peer("w2", 2, 0, 0)
            },
        ];
        for machine in peers.iter_mut().filter_map(|p| p.machine.as_mut()) {
            machine.task_budget = None;
        }
        // Processor use over 90% four times, `tasks` at once each time.
        let busy = |tasks| {
            let mut samples = Vec::new();
            for start in [50, 40, 30, 20] {
                samples.push(sample(start, 6, 1, 0));
                samples.push(MachineSample {
                    cpu_percent: Some(97),
                    ..sample(start - 2, 6, tasks, 1)
                });
            }
            BTreeMap::from([(MACHINE.to_owned(), samples)])
        };
        let history = busy(2);
        let looks = BTreeMap::new();
        let held = [Held {
            peer: "w1".into(),
            at_ms: NOW - 20 * 60_000,
        }];
        let observed = Observed {
            peers: &peers,
            history: &history,
            looks: &looks,
            long_checks: &[],
            held: &held,
            dismissed: &[],
            now_ms: NOW,
        };
        let proposals = review(&observed, false);
        let to: Vec<&str> = proposals.iter().map(|p| p.peer.as_str()).collect();
        assert_eq!(to, ["w1", "w2"], "{proposals:?}");
        assert_eq!(proposals[0].limits.machine_tasks, Some(1));
        assert_eq!(
            proposals[0].text,
            "the machine of w1 and w2: processor use went over 90% 4 times in the last hour \
             while 2 tasks ran at once; suggest a machine task budget of 1"
        );
        assert_eq!(
            proposals[0].evidence,
            [
                "processor use went over 90% 4 times in the last hour",
                "work on w1 waited for the processor ceiling in the last hour",
                "2 tasks ran at once while it was past a floor or its ceiling: a budget of 1 is \
                 one less",
                "without a task budget, its agents that aren't paused run up to 2 tasks",
            ]
        );

        // 3 ran at once before w2 paused: w1's 2 slots already run fewer than that.
        let before = busy(3);
        let none = review(
            &Observed {
                history: &before,
                ..observed
            },
            false,
        );
        assert!(none.is_empty(), "{none:?}");

        // While w2 finishes its tasks, the machine runs 4 and two checks run long: w1's 2
        // slots run fewer already, and w1, whose tasks wait, gets no slot more meanwhile.
        let mut finishing = peers.clone();
        finishing[0].machine.as_mut().unwrap().tasks_running = 4;
        let calm = BTreeMap::from([(MACHINE.to_owned(), vec![sample(5, 8, 4, 2)])]);
        let long = running_long();
        let waiting = BTreeMap::from([(
            "w1".to_owned(),
            Looks {
                looks: 60,
                queued: 40,
            },
        )]);
        let meanwhile = Observed {
            peers: &finishing,
            history: &calm,
            looks: &waiting,
            long_checks: &long,
            held: &[],
            dismissed: &[],
            now_ms: NOW,
        };
        let quiet = review(&meanwhile, true);
        assert!(quiet.is_empty(), "{quiet:?}");
        // One check running long isn't pressure: then w1 gets its slot more.
        let more = review(
            &Observed {
                long_checks: &long[..1],
                ..meanwhile
            },
            true,
        );
        assert_eq!(more.len(), 1, "{more:?}");
        assert_eq!(more[0].limits.tasks, Some(3));
    }

    /// Issue #1571: a single task's pressure is the task's, not the budget's.
    #[test]
    fn a_machine_under_pressure_that_ran_one_task_at_a_time_gets_no_budget_proposal() {
        let peers = [peer("w1", 2, 1, 0), peer("w2", 2, 0, 0)];
        // Memory under 2 GiB four times, one task at a time.
        let mut samples = Vec::new();
        for start in [50, 40, 30, 20] {
            samples.push(sample(start, 6, 1, 0));
            samples.push(sample(start - 2, 1, 1, 1));
        }
        let history = BTreeMap::from([(MACHINE.to_owned(), samples)]);
        let looks = BTreeMap::new();
        let proposals = review(
            &Observed {
                peers: &peers,
                history: &history,
                looks: &looks,
                long_checks: &[],
                held: &[],
                dismissed: &[],
                now_ms: NOW,
            },
            false,
        );
        assert!(proposals.is_empty(), "{proposals:?}");
    }

    #[test]
    fn tasks_waiting_on_a_calm_machine_get_a_slot_more_at_the_hourly_review() {
        let peers = [peer("w1", 2, 2, 3)];
        let calm = BTreeMap::from([(MACHINE.to_owned(), vec![sample(5, 8, 2, 1)])]);
        let looks = BTreeMap::from([(
            "w1".to_owned(),
            Looks {
                looks: 60,
                queued: 40,
            },
        )]);
        let observed = Observed {
            peers: &peers,
            history: &calm,
            looks: &looks,
            long_checks: &[],
            held: &[],
            dismissed: &[],
            now_ms: NOW,
        };
        assert!(review(&observed, false).is_empty(), "only hourly");
        let proposals = review(&observed, true);
        assert_eq!(proposals.len(), 1, "{proposals:?}");
        assert_eq!(proposals[0].limits.tasks, Some(3));
        assert_eq!(
            proposals[0].evidence[0],
            "tasks waited for its slots in 40 of 60 looks in the last hour"
        );
        // Under pressure, it gets no more slots.
        let history = pressured();
        let busy = review(
            &Observed {
                history: &history,
                ..observed
            },
            true,
        );
        assert!(busy.iter().all(|p| p.limits.tasks.is_none()), "{busy:?}");
    }

    #[test]
    fn the_boss_applies_a_proposal_only_with_automatic_limits_within_the_owners_ranges() {
        let w1 = peer("w1", 2, 2, 0);
        let propose = |limits| LimitProposal {
            peer: "w1".into(),
            limits,
            text: String::new(),
            evidence: Vec::new(),
        };
        let within = propose(ResourceLimits {
            tasks: Some(3),
            ..ResourceLimits::default()
        });
        let outside = propose(ResourceLimits {
            tasks: Some(5),
            ..ResourceLimits::default()
        });
        assert_eq!(decide(&within, Some(&w1), true), Ok(()));
        assert_eq!(
            decide(&outside, Some(&w1), true),
            Err(
                "it is outside its owner's ranges: tasks: 5 is over this agent's maximum of 3"
                    .to_owned()
            )
        );
        assert_eq!(
            decide(&within, Some(&w1), false),
            Err("automatic limits are off".to_owned())
        );
        let availability_only = PeerInfo {
            control_scope: ControlScope {
                availability: true,
                limits: false,
            },
            ..w1.clone()
        };
        assert_eq!(
            decide(&within, Some(&availability_only), true),
            Err("w1 doesn't let this agent change its limits".to_owned())
        );
        assert_eq!(
            decide(&within, None, true),
            Err("w1 is not connected".to_owned())
        );
    }

    #[test]
    fn drafting_is_told_each_peers_capacity_in_numbers() {
        let peers = [peer("w1", 2, 2, 1), peer("w2", 2, 1, 0)];
        let history = pressured();
        let capacities: Vec<Capacity> = peers
            .iter()
            .map(|p| of(p, &peers, &history, vec![cost()], NOW))
            .collect();
        let text = prompt_text(&capacities);
        assert!(
            text.starts_with(
                "- @w1: 2 of 2 slots busy, 1 queued; shares its machine with w2; machine runs 2 \
                 tasks of a budget of 4, 2 checks, 3 GiB memory free, 8 processors; work waited \
                 for resources 4 times in the last hour; app:test usually 10 min and 3 GiB \
                 memory\n"
            ),
            "{text}"
        );
        assert!(!text.contains(MACHINE));
        assert_eq!(prompt_text(&[]), "- none: no peer is connected\n");
    }

    /// #2408: office and office2 enforce a task budget of 1 and reader runs without one, and
    /// reader's report is the busiest: merged as the boss merges them, the machine keeps the
    /// budget of 1. Processor use over the ceiling 4 times while 2 tasks ran at once gets no
    /// proposal: it is no harm alone. With a check running past twice its usual time too,
    /// reader alone gets the budget of 1, and the proposal names it; office and office2
    /// enforce it already. Were office2's own budget 3, it would get it too.
    #[test]
    fn a_budget_the_machines_agents_enforce_goes_only_to_those_running_without_one() {
        let on = |budgets: [Option<u32>; 3]| {
            let mut peers = [
                peer("office", 2, 1, 0),
                peer("office2", 2, 0, 0),
                peer("reader", 2, 1, 0),
            ];
            for (peer, budget) in peers.iter_mut().zip(budgets) {
                let machine = peer.machine.as_mut().unwrap();
                machine.task_budget = budget;
                machine.tasks_running = 2;
            }
            peers[2].machine.as_mut().unwrap().checks_waiting = 2;
            crate::machine_link::merge(&mut peers, None);
            peers
        };
        let peers = on([Some(1), Some(1), None]);
        for peer in &peers {
            assert_eq!(peer.machine.as_ref().unwrap().task_budget, Some(1));
        }
        // Processor use over 90% four times, 2 tasks at once each time.
        let mut samples = Vec::new();
        for start in [50, 40, 30, 20] {
            samples.push(sample(start, 6, 1, 0));
            samples.push(MachineSample {
                cpu_percent: Some(97),
                ..sample(start - 2, 6, 2, 1)
            });
        }
        let history = BTreeMap::from([(MACHINE.to_owned(), samples)]);
        let looks = BTreeMap::new();
        let observed = Observed {
            peers: &peers,
            history: &history,
            looks: &looks,
            long_checks: &[],
            held: &[],
            dismissed: &[],
            now_ms: NOW,
        };
        let none = review(&observed, false);
        assert!(none.is_empty(), "{none:?}");

        let long = [LongCheck {
            peer: "office".into(),
            check: "test".into(),
            elapsed_ms: 40 * 60_000,
            usual_ms: 12 * 60_000,
        }];
        let harmed = Observed {
            long_checks: &long,
            ..observed
        };
        let proposals = review(&harmed, false);
        assert_eq!(proposals.len(), 1, "{proposals:?}");
        assert_eq!(proposals[0].peer, "reader");
        assert_eq!(proposals[0].limits.machine_tasks, Some(1));
        assert_eq!(
            proposals[0].text,
            "the machine of office, office2 and reader: processor use went over 90% 4 times in \
             the last hour while 2 tasks ran at once; suggest a machine task budget of 1 for \
             reader, which runs without one"
        );
        assert_eq!(
            proposals[0].evidence,
            [
                "processor use went over 90% 4 times in the last hour",
                "check test on office has run 40 min, usually 12 min",
                "2 tasks ran at once while it was past a floor or its ceiling: a budget of 1 is \
                 one less",
                "office and office2 enforce its task budget of 1; reader runs without one",
            ]
        );

        let higher = on([Some(1), Some(3), None]);
        let proposals = review(
            &Observed {
                peers: &higher,
                ..harmed
            },
            false,
        );
        let to: Vec<&str> = proposals.iter().map(|p| p.peer.as_str()).collect();
        assert_eq!(to, ["office2", "reader"], "{proposals:?}");
        assert!(
            proposals[0]
                .text
                .ends_with("suggest a machine task budget of 1 for office2 and reader"),
            "{proposals:?}"
        );
        assert_eq!(
            proposals[0].evidence.last().unwrap(),
            "office enforces its task budget of 1, office2 one of 3; reader runs without one"
        );
    }

    /// #2408: office enforces a task budget of 1 and reader runs without one. Memory went short
    /// 3 times while 4 tasks ran at once: reader gets office's budget of 1, not the 3 that is
    /// one less, which would leave the machine running past the budget office enforces.
    #[test]
    fn an_agent_without_a_budget_gets_the_least_its_machine_enforces_not_a_higher_one() {
        let mut peers = [peer("office", 2, 1, 0), peer("reader", 2, 1, 0)];
        peers[1].machine.as_mut().unwrap().task_budget = None;
        peers[0].machine.as_mut().unwrap().task_budget = Some(1);
        crate::machine_link::merge(&mut peers, None);
        let mut samples = Vec::new();
        for minutes in [40, 30, 20] {
            samples.push(sample(minutes, 1, 4, 1));
            samples.push(sample(minutes - 1, 6, 1, 0));
        }
        let history = BTreeMap::from([(MACHINE.to_owned(), samples)]);
        let looks = BTreeMap::new();
        let proposals = review(
            &Observed {
                peers: &peers,
                history: &history,
                looks: &looks,
                long_checks: &[],
                held: &[],
                dismissed: &[],
                now_ms: NOW,
            },
            false,
        );
        let to: Vec<&str> = proposals.iter().map(|p| p.peer.as_str()).collect();
        assert_eq!(to, ["reader"], "{proposals:?}");
        assert_eq!(proposals[0].limits.machine_tasks, Some(1));
        assert!(
            proposals[0]
                .text
                .ends_with("suggest a machine task budget of 1 for reader, which runs without one"),
            "{proposals:?}"
        );
        assert_eq!(
            proposals[0].evidence[1..],
            [
                "4 tasks ran at once while it was past a floor or its ceiling",
                "office enforces its task budget of 1; reader runs without one",
            ]
        );
    }

    /// w1 and w2, without a task budget, on a machine whose processor use went over 90% four
    /// times while 3 tasks ran at once, and 1 GiB of memory left at each of `memory`'s minutes
    /// ago (6 GiB a minute later): the samples, oldest first.
    fn busy_processors(memory: &[u64]) -> ([PeerInfo; 2], BTreeMap<String, Vec<MachineSample>>) {
        let mut peers = [peer("w1", 2, 1, 0), peer("w2", 2, 1, 0)];
        for machine in peers.iter_mut().filter_map(|p| p.machine.as_mut()) {
            machine.task_budget = None;
        }
        let mut samples = Vec::new();
        for start in [50, 40, 30, 20] {
            samples.push(sample(start, 6, 1, 0));
            samples.push(MachineSample {
                cpu_percent: Some(97),
                ..sample(start - 2, 6, 3, 2)
            });
        }
        for &minutes in memory {
            samples.push(sample(minutes, 1, 3, 1));
            samples.push(sample(minutes - 1, 6, 1, 1));
        }
        samples.sort_by_key(|sample| sample.at_ms);
        (peers, BTreeMap::from([(MACHINE.to_owned(), samples)]))
    }

    /// #2408: processor use over the ceiling alone proposes nothing: a build machine keeps its
    /// processors busy. It does with harm besides in the same hour: work held for the
    /// processor ceiling, or a check running past twice its usual time; not with work held
    /// more than an hour ago.
    #[test]
    fn processor_use_over_the_ceiling_alone_proposes_nothing() {
        let (peers, history) = busy_processors(&[]);
        let looks = BTreeMap::new();
        let observed = Observed {
            peers: &peers,
            history: &history,
            looks: &looks,
            long_checks: &[],
            held: &[],
            dismissed: &[],
            now_ms: NOW,
        };
        let alone = review(&observed, false);
        assert!(alone.is_empty(), "{alone:?}");
        let held_at = |minutes: u64| {
            [Held {
                peer: "w2".into(),
                at_ms: NOW - minutes * 60_000,
            }]
        };
        let long_ago = held_at(70);
        let before = review(
            &Observed {
                held: &long_ago,
                ..observed
            },
            false,
        );
        assert!(before.is_empty(), "held more than an hour ago: {before:?}");

        let lately = held_at(10);
        let held = review(
            &Observed {
                held: &lately,
                ..observed
            },
            false,
        );
        let to: Vec<&str> = held.iter().map(|p| p.peer.as_str()).collect();
        assert_eq!(to, ["w1", "w2"], "{held:?}");
        assert_eq!(held[0].limits.machine_tasks, Some(2));
        assert_eq!(
            held[0].evidence[..2],
            [
                "processor use went over 90% 4 times in the last hour",
                "work on w2 waited for the processor ceiling in the last hour",
            ]
        );
        let long = running_long();
        let slow = review(
            &Observed {
                long_checks: &long[..1],
                ..observed
            },
            false,
        );
        assert_eq!(slow.len(), 2, "{slow:?}");
        assert_eq!(slow[0].limits.machine_tasks, Some(2));
    }

    /// #2408: once the owner dismisses a budget proposed for a machine, the boss doesn't
    /// propose it again for that machine within a day for the evidence it had, nor for memory
    /// that went short before the dismissal or a check that ran long before it. It does for new
    /// evidence since: memory going short 3 times, or a check going past twice its usual time.
    /// Another change, or the same one for another machine, isn't held back.
    #[test]
    fn a_dismissed_proposal_isnt_proposed_again_within_a_day_but_is_for_new_memory_pressure() {
        let (peers, history) = busy_processors(&[]);
        let looks = BTreeMap::new();
        let held = [Held {
            peer: "w1".into(),
            at_ms: NOW - 25 * 60_000,
        }];
        let observed = Observed {
            peers: &peers,
            history: &history,
            looks: &looks,
            long_checks: &[],
            held: &held,
            dismissed: &[],
            now_ms: NOW,
        };
        let proposed = review(&observed, false);
        assert_eq!(proposed.len(), 2, "{proposed:?}");
        let budget = proposed[0].limits;
        let dismissed = |machine: &str, limits| {
            [Dismissal {
                machine: machine.into(),
                limits,
                at_ms: NOW - 15 * 60_000,
            }]
        };
        let same = dismissed(MACHINE, budget);
        let after = Observed {
            dismissed: &same,
            ..observed
        };
        let again = review(&after, false);
        assert!(again.is_empty(), "the same evidence: {again:?}");
        // A day later, its hour of samples moved on with it, and it is proposed again.
        let day_later: BTreeMap<String, Vec<MachineSample>> = history
            .iter()
            .map(|(id, samples)| {
                let moved = samples
                    .iter()
                    .map(|s| MachineSample {
                        at_ms: s.at_ms + DISMISSED_MS,
                        ..s.clone()
                    })
                    .collect();
                (id.clone(), moved)
            })
            .collect();
        let held_later = [Held {
            at_ms: held[0].at_ms + DISMISSED_MS,
            ..held[0].clone()
        }];
        let later = review(
            &Observed {
                history: &day_later,
                held: &held_later,
                now_ms: NOW + DISMISSED_MS,
                ..after
            },
            false,
        );
        assert_eq!(later.len(), 2, "a day later: {later:?}");

        let other_change = dismissed(
            MACHINE,
            ResourceLimits {
                machine_tasks: Some(1),
                ..ResourceLimits::default()
            },
        );
        let other_machine = dismissed(ELSEWHERE, budget);
        for kept in [&other_change, &other_machine] {
            let proposals = review(
                &Observed {
                    dismissed: kept,
                    ..observed
                },
                false,
            );
            assert_eq!(proposals.len(), 2, "{kept:?}: {proposals:?}");
        }

        // Memory went short 3 times before the dismissal: not new.
        let (_, earlier) = busy_processors(&[45, 35, 25]);
        let old = review(
            &Observed {
                history: &earlier,
                ..after
            },
            false,
        );
        assert!(old.is_empty(), "memory short before the dismissal: {old:?}");
        // 3 times since: proposed again, the same budget, with the memory evidence first.
        let (_, since) = busy_processors(&[12, 9, 6]);
        let new = review(
            &Observed {
                history: &since,
                ..after
            },
            false,
        );
        let to: Vec<&str> = new.iter().map(|p| p.peer.as_str()).collect();
        assert_eq!(to, ["w1", "w2"], "{new:?}");
        assert_eq!(new[0].limits, budget);
        assert_eq!(
            new[0].evidence[0],
            "memory went under 2 GiB 3 times in the last hour"
        );

        // A check that went past twice its usual time before the dismissal isn't new; one
        // that went past it since is.
        let check = |elapsed: u64| {
            [LongCheck {
                peer: "w1".into(),
                check: "test".into(),
                elapsed_ms: elapsed * 60_000,
                usual_ms: 12 * 60_000,
            }]
        };
        let ran_long = check(40);
        let kept = review(
            &Observed {
                long_checks: &ran_long,
                ..after
            },
            false,
        );
        assert!(kept.is_empty(), "long before the dismissal: {kept:?}");
        let runs_long = check(30);
        let slow = review(
            &Observed {
                long_checks: &runs_long,
                ..after
            },
            false,
        );
        assert_eq!(slow.len(), 2, "long since the dismissal: {slow:?}");
    }

    const GUEST: &str = "6c1d2f3a-0000-4000-8000-000000000002";
    const ELSEWHERE: &str = "6c1d2f3a-0000-4000-8000-000000000003";

    /// #2268: a WSL agent its Windows host confirms is on the host's machine: its capacity
    /// counts both agents' tasks against the host's task budget, so it has no room while they
    /// fill it, though a slot of its own is free; and the boss reviews the two as one machine,
    /// proposing its budget to the host's agent, which holds it, though only the guest lets the
    /// boss change its limits. When the host is the boss's own machine, the guest gets no
    /// proposal for the budget it doesn't hold. An agent on another machine keeps its own room
    /// and review.
    #[test]
    fn a_wsl_agent_and_its_windows_host_get_one_budget_and_one_capacity_check() {
        let mut win = peer("w1", 2, 2, 0);
        win.can_control = false;
        let mut wsl = peer("w2", 3, 2, 0);
        let guest = wsl.machine.as_mut().unwrap();
        guest.id = GUEST.into();
        guest.host = Some(MACHINE.into());
        guest.task_budget = None;
        win.machine.as_mut().unwrap().guests = vec![wsl.id.to_string()];
        let mut other = peer("w3", 2, 0, 0);
        other.machine.as_mut().unwrap().id = ELSEWHERE.into();
        let (host, mut alone) = (win.machine.clone().unwrap(), [wsl.clone()]);
        let mut peers = [win, wsl, other];
        crate::machine_link::merge(&mut peers, None);

        let history = pressured();
        let joined = of(&peers[1], &peers, &history, Vec::new(), NOW);
        let machine = joined.machine.unwrap();
        assert_eq!(
            (machine.tasks_running, machine.task_budget),
            (4, Some(4)),
            "2 tasks of each, of the host's budget"
        );
        assert_eq!(machine.shared_with, ["w1"]);
        assert!(!joined.room.now, "its host's budget is full");
        assert_eq!(joined.last_hour.unwrap().memory_waits, 4);
        assert!(of(&peers[2], &peers, &history, Vec::new(), NOW).room.now);

        let looks = BTreeMap::new();
        let proposals = review(
            &Observed {
                peers: &peers,
                history: &history,
                looks: &looks,
                long_checks: &[],
                held: &[],
                dismissed: &[],
                now_ms: NOW,
            },
            false,
        );
        assert_eq!(proposals.len(), 1, "{proposals:?}");
        assert_eq!(proposals[0].peer, "w1");
        assert_eq!(
            proposals[0].text,
            "the machine of w1 and w2: memory went under 2 GiB 4 times in the last hour while 3 \
             tasks ran at once; suggest a machine task budget of 2"
        );

        crate::machine_link::merge(&mut alone, Some(&host));
        assert_eq!(alone[0].machine.as_ref().unwrap().id, MACHINE);
        let proposals = review(
            &Observed {
                peers: &alone,
                history: &history,
                looks: &looks,
                long_checks: &[],
                held: &[],
                dismissed: &[],
                now_ms: NOW,
            },
            true,
        );
        assert!(proposals.is_empty(), "{proposals:?}");
    }

    /// #2268: once checks since `proofkin setup work-drive` moved a machine's work folders
    /// measured it again, the boss looks at it: antivirus kept 1.5 processors busy for each
    /// check running before the move and 0.2 since, so at its budget of 4 the move freed 5.2
    /// processors, room for 2 more tasks of a check's 2.0 and antivirus's 0.2: it suggests a
    /// budget of 6, to each of the machine's agents, as each enforces its own budget (#2408).
    /// It suggests nothing when antivirus keeps the processors about as busy as before,
    /// without a task budget, or once the budget changed since to less, or to 6 or more; and
    /// it doesn't look while the machine is under pressure, nor at a machine whose work folders
    /// didn't move.
    #[test]
    fn a_move_that_freed_processors_gets_a_higher_budget_and_one_that_didnt_gets_none() {
        let moved = WorkMove {
            at_ms: NOW - 2 * HISTORY_MS,
            budget: Some(4),
            before: ChecksUse {
                checks: 8,
                antivirus: 1_500,
                own: Some(2_100),
            },
            after: ChecksUse {
                checks: 3,
                antivirus: 200,
                own: Some(2_000),
            },
        };
        let on = |moved: Option<WorkMove>, budget: Option<u32>| {
            let mut peers = [peer("w1", 2, 0, 0), peer("w2", 2, 0, 0)];
            for machine in peers.iter_mut().filter_map(|p| p.machine.as_mut()) {
                machine.moved = moved;
                machine.task_budget = budget;
            }
            peers
        };
        let calm = BTreeMap::from([(MACHINE.to_owned(), vec![sample(5, 8, 1, 1)])]);
        let looks = BTreeMap::new();
        let look = |peers: &[PeerInfo], history: &BTreeMap<String, Vec<MachineSample>>| {
            after_moves(&Observed {
                peers,
                history,
                looks: &looks,
                long_checks: &[],
                held: &[],
                dismissed: &[],
                now_ms: NOW,
            })
        };
        let looked = look(&on(Some(moved), Some(4)), &calm);
        assert_eq!(looked.len(), 1, "{looked:?}");
        assert_eq!(
            (looked[0].machine.as_str(), looked[0].at_ms),
            (MACHINE, moved.at_ms)
        );
        let proposals = &looked[0].proposals;
        let to: Vec<&str> = proposals.iter().map(|p| p.peer.as_str()).collect();
        assert_eq!(to, ["w1", "w2"], "each enforces its own budget of 4");
        assert_eq!(proposals[0].text, proposals[1].text);
        let proposal = &proposals[0];
        assert_eq!(proposal.limits.machine_tasks, Some(6));
        assert_eq!(
            proposal.text,
            "the machine of w1 and w2: since its work folders moved, antivirus keeps 5.2 fewer \
             processors busy at its task budget of 4; suggest a machine task budget of 6"
        );
        assert_eq!(
            proposal.evidence,
            [
                "before its work folders moved, antivirus kept 1.5 processors busy for each \
                 check running (8 checks)",
                "since, 0.2 (3 checks): 1.3 fewer for each",
                "at its task budget of 4, the move freed 5.2 processors",
                "a check keeps 2.0 processors busy itself, and antivirus 0.2 more",
                "2 more tasks fit in what it freed: a budget of 6",
            ]
        );
        // Raised to 5 since, it still suggests 6; where the checks' own use wasn't measured, a
        // task takes its share of the 8 processors.
        let unmeasured = WorkMove {
            after: ChecksUse {
                own: None,
                ..moved.after
            },
            ..moved
        };
        let looked = look(&on(Some(unmeasured), Some(5)), &calm);
        let proposal = &looked[0].proposals[0];
        assert_eq!(proposal.limits.machine_tasks, Some(6));
        assert_eq!(
            proposal.evidence[3..],
            [
                "its 8 processors shared by 4 tasks are 2.0 each",
                "2 more tasks fit in what it freed: a budget of 6",
                "its task budget is 5 now",
            ]
        );

        let same = WorkMove {
            after: ChecksUse {
                antivirus: 1_300,
                ..moved.after
            },
            ..moved
        };
        let nothing = look(&on(Some(same), Some(4)), &calm);
        assert_eq!(nothing.len(), 1, "{nothing:?}");
        assert_eq!(nothing[0].proposals, [], "0.8 processors freed: no task's");
        for budget in [None, Some(3), Some(6)] {
            let looked = look(&on(Some(moved), budget), &calm);
            assert_eq!(looked[0].proposals, [], "{budget:?}");
        }
        assert!(look(&on(Some(moved), Some(4)), &pressured()).is_empty());
        assert!(look(&on(None, Some(4)), &calm).is_empty());
    }
}
