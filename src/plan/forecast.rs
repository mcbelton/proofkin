//! How much room members' machines have, and the forecast (#1113) of when a squad step
//! should finish on each member: they weigh where it goes.

use std::collections::{BTreeMap, HashMap};

use super::{Step, StepState};
use crate::agent::PeerInfo;
use crate::check_history::CheckHistory;

/// What the forecast allows a step's model before its checks run (issue #1113), and each
/// round of tasks ahead of it on a member whose slots are taken.
const MODEL_ALLOWANCE_MS: u64 = 5 * 60_000;
/// A step whose checks typically take at least this long is heavy: a build.
const HEAVY_MS: u64 = 5 * 60_000;
/// The most a busy machine's processors stretch a step's checks in the forecast.
const MOST_STRETCH: u64 = 4;

/// A heavy step of this boss's running on a member (see [`running_heavy`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeavyWork {
    /// The member running it, by the boss's name for it.
    pub peer: String,
    /// The ID of its machine, if it reports one.
    pub machine: Option<String>,
    /// How long until its checks should end, in milliseconds.
    pub remaining_ms: u64,
}

impl HeavyWork {
    /// Whether it runs on `peer`'s machine (on `peer` itself, for one that reports none).
    fn on(&self, peer: &PeerInfo) -> bool {
        self.peer == peer.name
            || matches!(
                (&self.machine, &peer.machine),
                (Some(id), Some(machine)) if *id == machine.id
            )
    }
}

/// The heavy steps of `steps` running in `states` as of `now_ms` (Unix milliseconds): those
/// whose checks typically take their member at least [`HEAVY_MS`] in their folder, and that
/// don't wait outside it (a pull request waiting on GitHub); `machine_of` gives a member's
/// machine ID. What is left of one is what is left of the check its progress says runs, by
/// that check's usual time there; before that, all of its checks' time.
pub(crate) fn running_heavy(
    steps: &[Step],
    states: &BTreeMap<String, StepState>,
    history: &CheckHistory,
    now_ms: u64,
    machine_of: impl Fn(&str) -> Option<String>,
) -> Vec<HeavyWork> {
    steps
        .iter()
        .filter_map(|step| {
            let Some(StepState::Running { peer, progress }) = states.get(&step.id) else {
                return None;
            };
            if progress.as_ref().is_some_and(|p| p.waiting.is_some()) {
                return None;
            }
            let typical = history.typical(peer, step).filter(|ms| *ms >= HEAVY_MS)?;
            let remaining_ms = progress
                .as_ref()
                .and_then(|progress| {
                    let usual = progress.usual.as_ref()?;
                    let elapsed = now_ms.saturating_sub(progress.since_ms?);
                    Some(usual.millis.saturating_sub(elapsed))
                })
                .unwrap_or(typical);
            Some(HeavyWork {
                peer: peer.clone(),
                machine: machine_of(peer),
                remaining_ms,
            })
        })
        .collect()
}

/// What the forecast expects of a step on one member (see [`forecast`]).
#[derive(Debug, Clone)]
struct Forecast {
    /// From now until it should be done there, in milliseconds.
    finish_ms: u64,
    /// Its checks' typical time there.
    usual_ms: u64,
    /// Percent of the machine's processors idle, as it last reported.
    cpu_free: Option<u32>,
    /// Why its machine has no room for it (see [`no_room`]).
    no_room: Option<String>,
    /// This boss's heavy steps running on its machine, and when the last should end.
    builds: usize,
    builds_end_ms: u64,
}

/// The forecast for `step` on `peer` (issue #1113), with `tasks` the tasks it has and
/// `machine_tasks` those its machine has: a model's allowance for each round of tasks ahead
/// of it past its free slots (or its machine's task budget), one for its own model, then its
/// checks' typical time there, stretched while they want more of the processors than are
/// idle; its checks start no sooner than this boss's heavy steps on its machine should end.
/// None for a member without a recent passing run of the step's checks in its folder, or
/// whose machine reports no resources (an older agent).
fn forecast(
    step: &Step,
    peer: &PeerInfo,
    history: &CheckHistory,
    tasks: u64,
    machine_tasks: u64,
    heavy: &[HeavyWork],
) -> Option<Forecast> {
    let machine = peer.machine.as_ref()?;
    let resources = machine.resources.as_ref()?;
    let need = history.need(&peer.name, step)?;
    let rounds = |ahead: u64, slots: u64| (ahead + 1).saturating_sub(slots).div_ceil(slots);
    let slots = peer
        .load
        .map_or(crate::agent::MAX_CONCURRENT_TASKS as u64, |load| {
            u64::from(load.slots.max(1))
        });
    let mut queued = rounds(tasks, slots);
    if let Some(budget) = machine.task_budget.filter(|budget| *budget > 0) {
        queued = queued.max(rounds(machine_tasks, u64::from(budget)));
    }
    let here: Vec<&HeavyWork> = heavy.iter().filter(|work| work.on(peer)).collect();
    let builds_end_ms = here.iter().map(|work| work.remaining_ms).max().unwrap_or(0);
    let checks_start = (queued + 1)
        .saturating_mul(MODEL_ALLOWANCE_MS)
        .max(builds_end_ms);
    let cpu_free = resources.cpu_percent.map(|cpu| 100 - cpu.min(100));
    let checks_ms = match (need.cpu_millis, resources.processors, cpu_free) {
        (Some(cpu), Some(processors), Some(free)) if need.millis > 0 && processors > 0 => {
            // The share of the machine's processors they keep busy, in percent.
            let wants = cpu.saturating_mul(100) / need.millis.saturating_mul(u64::from(processors));
            let free = u64::from(free);
            if wants > free {
                (need.millis.saturating_mul(wants) / free.max(1))
                    .min(need.millis.saturating_mul(MOST_STRETCH))
            } else {
                need.millis
            }
        }
        _ => need.millis,
    };
    Some(Forecast {
        finish_ms: checks_start.saturating_add(checks_ms),
        usual_ms: need.millis,
        cpu_free,
        no_room: no_room(step, machine, resources, need),
        builds: here.len(),
        builds_end_ms,
    })
}

/// Why `machine` has no room for `step`, whose checks need `need` there, by its agent's
/// limits (its owner's, or those a boss set within them, #1107): the memory they typically
/// take at their peak would leave less available than its floor, or its processors are
/// past its ceiling.
fn no_room(
    step: &Step,
    machine: &crate::protocol::MachineInfo,
    resources: &crate::protocol::MachineResources,
    need: crate::check_history::Need,
) -> Option<String> {
    use crate::resources::{CPU_CEILING, gib, gib_up, memory_floor};
    let memory = need
        .peak_memory
        .zip(resources.memory_total.zip(resources.memory_available))
        .and_then(|(peak, (total, available))| {
            let floor = memory_floor(total, &machine.limits);
            let left = available.saturating_sub(peak);
            (total > 0 && left < floor).then(|| {
                format!(
                    "its {} checks take {} of memory, which would leave {} available, under \
                     its {} floor",
                    crate::check_history::checks_text(step),
                    gib(peak),
                    gib(left),
                    gib_up(floor)
                )
            })
        });
    let ceiling = machine.limits.cpu_ceiling.unwrap_or(CPU_CEILING);
    memory.or_else(|| {
        resources
            .cpu_percent
            .filter(|cpu| *cpu > ceiling)
            .map(|cpu| format!("its processors are {cpu}% busy, past its {ceiling}% ceiling"))
    })
}

/// Of `kept`, the member `step` is expected to finish on soonest, what the forecast says of it
/// and the members it skipped, when the forecast can say for each of them (see [`forecast`]);
/// None otherwise, for today's order. A member whose machine has no room for the step is
/// skipped while one has room; for a heavy step (its checks typically take [`HEAVY_MS`] or
/// more), so is one whose machine runs a heavy step of this boss's while a member with room
/// has none. Ties go to the less busy machine, then member, then the first by name.
pub(super) fn by_forecast<'a>(
    step: &Step,
    kept: &[&'a PeerInfo],
    history: &CheckHistory,
    heavy: &[HeavyWork],
    load: &impl Fn(&PeerInfo) -> usize,
    machine_load: &impl Fn(&PeerInfo) -> u64,
) -> Option<(&'a PeerInfo, String, Vec<String>)> {
    let forecasts: HashMap<&str, Forecast> = kept
        .iter()
        .filter_map(|p| {
            let tasks = load(p) as u64;
            let forecast = forecast(step, p, history, tasks, machine_load(p), heavy)?;
            Some((p.name.as_str(), forecast))
        })
        .collect();
    if forecasts.is_empty() || forecasts.len() < kept.len() {
        return None;
    }
    let of = |p: &PeerInfo| &forecasts[p.name.as_str()];
    let roomy = |p: &PeerInfo| of(p).no_room.is_none();
    let mut pool: Vec<&'a PeerInfo> = kept.to_vec();
    let mut skipped = Vec::new();
    if pool.iter().any(|p| roomy(p)) {
        for p in &pool {
            if let Some(why) = &of(p).no_room {
                skipped.push(format!("{} skipped: {why}", p.name));
            }
        }
        pool.retain(|p| roomy(p));
    }
    let builds = |p: &PeerInfo| heavy.iter().filter(|work| work.on(p)).count();
    let heavy_step = forecasts.values().any(|f| f.usual_ms >= HEAVY_MS);
    if heavy_step && pool.iter().any(|p| builds(p) == 0 && roomy(p)) {
        for p in &pool {
            let n = builds(p);
            if n > 0 {
                let plural = if n == 1 { "" } else { "s" };
                skipped.push(format!(
                    "{} skipped: {n} build{plural} running on its machine",
                    p.name
                ));
            }
        }
        pool.retain(|p| builds(p) == 0);
    }
    pool.sort_by_key(|&p| (of(p).finish_ms, machine_load(p), load(p), p.name.as_str()));
    let picked = *pool.first()?;
    let mine = of(picked);
    let mut said = Vec::new();
    if let Some(free) = mine.cpu_free {
        said.push(format!("{free}% CPU free"));
    }
    said.push(format!(
        "{} usually {} there",
        crate::check_history::checks_text(step),
        crate::check_history::span(mine.usual_ms)
    ));
    if mine.builds > 0 {
        let (builds, end) = if mine.builds == 1 {
            ("1 build".to_owned(), "ends")
        } else {
            (format!("{} builds", mine.builds), "end")
        };
        said.push(format!(
            "{builds} running on its machine {end} in about {}",
            crate::check_history::span(mine.builds_end_ms)
        ));
    }
    let finish = crate::check_history::span(mine.finish_ms);
    match pool.get(1) {
        Some(next) => said.push(format!(
            "expected to finish in {finish}, {}'s in {}",
            next.name,
            crate::check_history::span(of(next).finish_ms)
        )),
        None => said.push(format!("expected to finish in {finish}")),
    }
    Some((picked, said.join(", "), skipped))
}

/// How much more room, in thousandths (see [`crate::protocol::MachineInfo::headroom`]), a
/// machine needs to be preferred: ten points, so readings taken a moment apart don't decide.
const ROOM_MARGIN: u64 = 100;

/// Why `peer`'s agent holds tasks back: its machine is under one of its floors, by what it
/// reported, or, withholding its machine's readings from this agent (#1214), it says it has
/// no room for a task with a slot free.
pub(super) fn held_back(peer: &PeerInfo) -> Option<String> {
    if let Some(machine) = &peer.machine {
        return machine.under_floor();
    }
    let load = peer
        .load
        .filter(|load| load.room == Some(false) && !load.paused)?;
    (load.slots.saturating_sub(load.running) > load.queued)
        .then(|| "its machine has no room for a task now".to_owned())
}

fn headroom(peer: &PeerInfo) -> Option<u64> {
    peer.machine
        .as_ref()
        .and_then(crate::protocol::MachineInfo::headroom)
}

/// Whether `peer`'s machine has clearly more room than `rival`'s, both having reported it.
pub(super) fn clearly_roomier(peer: &PeerInfo, rival: &PeerInfo) -> bool {
    match (headroom(peer), headroom(rival)) {
        (Some(mine), Some(theirs)) => mine >= theirs.saturating_add(ROOM_MARGIN),
        _ => false,
    }
}

/// Of the `members` that tie with `picked` by `tie`, the one whose machine has the most room,
/// if that is clearly more than `picked`'s (first by name of equals); else `picked`.
pub(super) fn roomier<'a, K: PartialEq>(
    picked: &'a PeerInfo,
    members: &[&'a PeerInfo],
    tie: impl Fn(&PeerInfo) -> K,
) -> &'a PeerInfo {
    members
        .iter()
        .copied()
        .filter(|p| tie(p) == tie(picked) && clearly_roomier(p, picked))
        .max_by(|a, b| {
            headroom(a)
                .cmp(&headroom(b))
                .then_with(|| b.name.cmp(&a.name))
        })
        .unwrap_or(picked)
}

/// Why a member whose machine has as much work as `rival`'s was picked: it has more room.
pub(super) fn roomier_machine(picked: &PeerInfo, rival: &PeerInfo) -> String {
    let resources = |peer: &PeerInfo| {
        peer.machine.as_ref().map_or_else(
            || "resources not reported".to_owned(),
            |m| m.resources_summary(),
        )
    };
    format!(
        "its machine has more room than {}'s ({}, against {})",
        rival.name,
        resources(picked),
        resources(rival)
    )
}

pub(super) fn lighter_machine(
    picked: &PeerInfo,
    rival: &PeerInfo,
    pending: impl Fn(&crate::protocol::MachineInfo) -> u64,
) -> Option<String> {
    let summary = |machine: &crate::protocol::MachineInfo| {
        let mut summary = machine.summary();
        let pending = pending(machine);
        if pending > 0 {
            summary.push_str(&format!(", {pending} pending from this agent"));
        }
        summary
    };
    if let Some(machine) = &picked.machine {
        return Some(format!(
            "this machine has less work than {}'s ({})",
            rival.name,
            summary(machine)
        ));
    }
    rival
        .machine
        .as_ref()
        .map(|machine| format!("{}'s machine is busier ({})", rival.name, summary(machine)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::placement::choose_peer_with;
    use crate::plan::testing::{checked_peers, learned, machine_with};
    use crate::plan::{Plan, SquadStore};

    #[test]
    fn peers_without_machine_reports_keep_the_task_count_order() {
        let peers = checked_peers(&["w1", "w2"]);
        let step = Plan::parse("work #any:app check it")
            .unwrap()
            .steps
            .remove(0);
        let squads = SquadStore::default();
        let history = CheckHistory::default();
        let busy = [("w1", 2), ("w2", 1)];
        assert_eq!(
            learned(&step, &peers, &squads, &history, &busy),
            ("w2".into(), None)
        );
        assert_eq!(
            learned(&step, &peers, &squads, &history, &[]),
            ("w1".into(), None)
        );

        // With a new peer in the mix, the old peer's task count is still its load.
        let mut mixed = peers;
        mixed[1].machine = Some(crate::protocol::MachineInfo {
            id: uuid::Uuid::new_v4().to_string(),
            tasks_running: 1,
            checks_running: 0,
            checks_waiting: 0,
            resources: None,
            task_budget: None,
            check_slots: None,
            limits: Default::default(),
            owner: None,
            host: None,
            guests: Vec::new(),
            moved: None,
            joined_from: None,
            budgets: Default::default(),
        });
        assert_eq!(
            learned(&step, &mixed, &squads, &history, &busy),
            ("w2".into(), None)
        );
    }

    /// Of members as busy as each other, a squad step goes to the one whose machine has
    /// clearly more room (memory, disk and processors), and says why; a few points more
    /// don't count, and a busier machine stays behind. A member whose machine is under a
    /// floor is skipped while another can run it, and the step's progress says so.
    #[test]
    fn squad_steps_prefer_machines_with_more_room_and_skip_those_under_a_floor() {
        let mut peers = checked_peers(&["w1", "w2", "w3"]);
        // Headroom: w1 20% (disk), w2 75% (memory), w3 22% (disk).
        peers[0].machine = Some(machine_with("m1", (4, 16), (100, 500), 50));
        peers[1].machine = Some(machine_with("m2", (12, 16), (400, 500), 10));
        peers[2].machine = Some(machine_with("m3", (5, 16), (110, 500), 40));
        let mut squads = SquadStore::default();
        squads.set("close", vec!["w1".into(), "w3".into()]).unwrap();
        squads.set("short", vec!["w2".into()]).unwrap();
        let history = CheckHistory::default();
        let parse = |text: &str| Plan::parse(text).unwrap().steps.remove(0);
        let any = parse("work #any:app check it");

        let (peer, why) = learned(&any, &peers, &squads, &history, &[]);
        assert_eq!(peer, "w2");
        let why = why.unwrap();
        assert!(
            why.starts_with(
                "on w2: its machine has more room than w1's (8 processors, 10% busy over the last minute; memory: 12 GiB of 16 GiB available"
            ),
            "{why}"
        );
        let close = parse("work #close:app check it");
        assert_eq!(
            learned(&close, &peers, &squads, &history, &[]),
            ("w1".into(), None),
            "two points more room don't decide"
        );
        peers[1].machine.as_mut().unwrap().tasks_running = 1;
        assert_eq!(
            learned(&any, &peers, &squads, &history, &[("w2", 1)]),
            ("w1".into(), None),
            "more room comes after less work"
        );

        peers[1].machine = Some(machine_with("m2", (12, 16), (6, 50), 10));
        assert_eq!(
            learned(&any, &peers, &squads, &history, &[]),
            (
                "w1".into(),
                Some("on w1: w2 skipped: 6 GiB free disk, under its 10 GiB floor".into())
            )
        );
        let short = parse("work #short:app check it");
        assert_eq!(
            learned(&short, &peers, &squads, &history, &[]),
            ("w2".into(), None),
            "the only member runs it, and waits there"
        );
    }

    /// Issue #1214: a member that withholds its machine's readings from this boss says whether
    /// it has room. Saying it has none with a slot free, its machine holds tasks back: a squad
    /// step goes to another member that can run it, and says why.
    #[test]
    fn a_member_withholding_its_machine_readings_is_placed_by_its_room() {
        let mut peers = checked_peers(&["w1", "w2"]);
        let withheld = crate::agent::PeerLoad {
            slots: 2,
            queue_limit: Some(10),
            room: Some(false),
            machine_withheld: true,
            ..Default::default()
        };
        peers[0].load = Some(withheld);
        let squads = SquadStore::default();
        let history = CheckHistory::default();
        let any = Plan::parse("work #any:app check it")
            .unwrap()
            .steps
            .remove(0);
        assert_eq!(
            learned(&any, &peers, &squads, &history, &[]),
            (
                "w2".into(),
                Some("on w2: w1 skipped: its machine has no room for a task now".into())
            )
        );
        peers[0].load = Some(crate::agent::PeerLoad {
            room: Some(true),
            ..withheld
        });
        assert_eq!(learned(&any, &peers, &squads, &history, &[]).0, "w1");
    }

    /// Peers `names`, as [`checked_peers`], the first on machine m1, the second on m2 and so
    /// on, each with 12 of 16 GiB of memory available, 400 of 500 GiB of disk free and its
    /// processors 10% busy.
    fn roomy_peers(names: &[&str]) -> Vec<PeerInfo> {
        let mut peers = checked_peers(names);
        for (i, peer) in peers.iter_mut().enumerate() {
            let id = format!("m{}", i + 1);
            peer.machine = Some(machine_with(&id, (12, 16), (400, 500), 10));
        }
        peers
    }

    /// Issue #1113: with telemetry for each member (its machine's resources and its checks'
    /// history in the step's folder), a squad step goes where it is expected to finish
    /// soonest: a model's allowance for each round of tasks ahead of it and one for its own,
    /// then its checks' typical time there, stretched while they want more of the processors
    /// than are idle. The choice says why when that isn't the least busy member first by name.
    #[test]
    fn the_forecast_sends_a_squad_step_where_it_should_finish_first_and_says_why() {
        use crate::check_history::testing::{costed, run, step as ran};
        let (now, hour) = (crate::runs::unix_now(), 3600);
        let mut peers = roomy_peers(&["w1", "w2"]);
        let squads = SquadStore::default();
        let fix = Plan::parse("fix #any:app verify=test fix it")
            .unwrap()
            .steps
            .remove(0);
        let history = CheckHistory::of_runs(
            &[run(vec![
                ran("w1", "app", now - hour, &[("test", 900, Some(0))]),
                ran("w2", "app", now - hour, &[("test", 540, Some(0))]),
            ])],
            now,
        );
        let why = |name: &str, text: &str| (name.to_owned(), Some(format!("on {name}: {text}")));
        // w2 has a task, but its checks take 9 minutes to w1's 15.
        assert_eq!(
            learned(&fix, &peers, &squads, &history, &[("w2", 1)]),
            why(
                "w2",
                "90% CPU free, test usually 9 min there, expected to finish in 14 min, w1's in \
                 20 min"
            )
        );
        // Two rounds of tasks ahead of it on w2 (four tasks for two slots): w1 is sooner.
        assert_eq!(
            learned(&fix, &peers, &squads, &history, &[("w2", 4)]),
            ("w1".to_owned(), None)
        );

        // w2's checks keep half of its 8 processors busy, and only 20% of them are idle.
        let w2 = ran("w2", "app", now - hour, &[("test", 540, Some(0))]);
        let costly = CheckHistory::of_runs(
            &[run(vec![
                ran("w1", "app", now - hour, &[("test", 900, Some(0))]),
                costed(w2, "test", 1 << 30, 2_160_000),
            ])],
            now,
        );
        peers[1].machine = Some(machine_with("m2", (12, 16), (400, 500), 80));
        assert_eq!(
            learned(&fix, &peers, &squads, &costly, &[("w1", 1)]),
            why(
                "w1",
                "90% CPU free, test usually 15 min there, expected to finish in 20 min, w2's in \
                 28 min"
            )
        );
    }

    /// Issue #1113: a heavy step (its checks typically take 5 minutes or more) doesn't go to
    /// a machine where the boss's heavy steps run while another machine has room, though its
    /// checks would finish sooner there, and the choice says so; when no other machine has
    /// room it goes there, counting what is left of the builds. A running step counts as a
    /// build by its checks' typical time, less what its check has run of its usual time; one
    /// with light checks or waiting on GitHub doesn't.
    #[test]
    fn heavy_steps_are_not_put_on_one_machine_while_another_has_room() {
        use crate::check_history::testing::{costed, run, step as ran};
        use crate::protocol::{Progress, UsualTime, Waiting};
        let (now, hour) = (crate::runs::unix_now(), 3600);
        let mut peers = roomy_peers(&["w1", "w2", "w3"]);
        // w1 and w2 are agents on one machine, where w1 runs four of the boss's tasks.
        for peer in &mut peers[..2] {
            let mut machine = machine_with("m1", (12, 16), (400, 500), 10);
            machine.tasks_running = 4;
            peer.machine = Some(machine);
        }
        let squads = SquadStore::default();
        let records = || {
            vec![
                ran("w1", "app", now - hour, &[("test", 600, Some(0))]),
                ran("w1", "app", now - 2 * hour, &[("lint", 60, Some(0))]),
                ran("w2", "app", now - hour, &[("test", 540, Some(0))]),
                ran("w3", "app", now - hour, &[("test", 900, Some(0))]),
            ]
        };
        let history = CheckHistory::of_runs(&[run(records())], now);
        let plan = Plan::parse(
            "build #any:app verify=test build it\n\
             more #any:app verify=test build more\n\
             tidy #any:app verify=lint tidy it\n\
             watch #any:app verify=test watch it\n\
             fix #any:app verify=test fix it",
        )
        .unwrap();
        let now_ms = now * 1000;
        let running = |progress: Option<Progress>| StepState::Running {
            peer: "w1".into(),
            progress,
        };
        let states = BTreeMap::from([
            (
                "build".to_owned(),
                running(Some(Progress {
                    text: "running test".into(),
                    since_ms: Some(now_ms - 60_000),
                    usual: Some(Box::new(UsualTime {
                        check: "test".into(),
                        peer: "w1".into(),
                        millis: 600_000,
                        again: false,
                    })),
                    ..Default::default()
                })),
            ),
            ("more".to_owned(), running(None)),
            ("tidy".to_owned(), running(None)),
            (
                "watch".to_owned(),
                running(Some(Progress {
                    waiting: Some(Waiting::Github),
                    ..Default::default()
                })),
            ),
        ]);
        let machine_of = |name: &str| {
            let peer = peers.iter().find(|p| p.name == name)?;
            Some(peer.machine.as_ref()?.id.clone())
        };
        let heavy = running_heavy(&plan.steps, &states, &history, now_ms, machine_of);
        let build = |remaining_ms| HeavyWork {
            peer: "w1".into(),
            machine: Some("m1".into()),
            remaining_ms,
        };
        assert_eq!(heavy, [build(540_000), build(600_000)]);

        let fix = plan.steps.iter().find(|s| s.id == "fix").unwrap();
        let busy = HashMap::from([("w1".to_owned(), 4)]);
        let choose = |peers: &[PeerInfo], history: &CheckHistory| {
            let choice = choose_peer_with(
                fix,
                peers,
                &squads,
                &busy,
                &HashMap::new(),
                &heavy,
                None,
                history,
                None,
                false,
                &HashMap::new(),
                None,
                None,
                |_| None,
            )
            .unwrap();
            (choice.peer.name, choice.why)
        };
        // w2 would finish in 19 minutes, w3 in 20.
        let skipped = "w1 skipped: 2 builds running on its machine; w2 skipped: 2 builds \
                       running on its machine";
        assert_eq!(
            choose(&peers, &history),
            (
                "w3".to_owned(),
                Some(format!(
                    "on w3: 90% CPU free, test usually 15 min there, expected to finish in 20 \
                     min; {skipped}"
                ))
            )
        );

        // w3's checks would take its machine under its memory floor.
        peers[2].machine = Some(machine_with("m3", (3, 16), (400, 500), 10));
        let mut tight = records();
        let w3 = tight.pop().unwrap();
        tight.push(costed(w3, "test", 2 << 30, 1000));
        let tight = CheckHistory::of_runs(&[run(tight)], now);
        assert_eq!(
            choose(&peers, &tight),
            (
                "w2".to_owned(),
                Some(
                    "on w2: 90% CPU free, test usually 9 min there, 2 builds running on its \
                     machine end in about 10 min, expected to finish in 19 min, w1's in 25 min; \
                     w3 skipped: its test checks take 2 GiB of memory, which would leave 1 GiB \
                     available, under its 2 GiB floor"
                        .into()
                )
            )
        );
    }

    /// Issue #1113: the forecast only orders the members the gates and limits leave. A member
    /// whose machine is under a floor, whose queue is full, whose last run of the check timed
    /// out or that is on the boss's own machine is left out though it would finish first; one
    /// whose machine the step's checks would take under its owner's memory floor, or whose
    /// processors are past its ceiling, is skipped while another has room. With no room
    /// anywhere, the forecast orders them all.
    #[test]
    fn floors_limits_and_gates_still_win_over_the_forecast() {
        use crate::check_history::testing::{costed, run, step as ran};
        const GIB: u64 = 1 << 30;
        let (now, hour) = (crate::runs::unix_now(), 3600);
        let peers = roomy_peers(&["w1", "w2"]);
        let squads = SquadStore::default();
        let fix = Plan::parse("fix #any:app verify=test fix it")
            .unwrap()
            .steps
            .remove(0);
        let w1 = || ran("w1", "app", now - hour, &[("test", 60, Some(0))]);
        let w2 = || ran("w2", "app", now - hour, &[("test", 540, Some(0))]);
        let history = CheckHistory::of_runs(&[run(vec![w1(), w2()])], now);
        let pick = |peers: &[PeerInfo], history: &CheckHistory| {
            learned(&fix, peers, &squads, history, &[])
        };
        let on_w2 = |why: &str| ("w2".to_owned(), Some(format!("on w2: {why}")));
        let forecast = "90% CPU free, test usually 9 min there, expected to finish in 14 min";
        assert_eq!(pick(&peers, &history), ("w1".to_owned(), None));

        let mut under = peers.clone();
        under[0].machine = Some(machine_with("m1", (1, 16), (400, 500), 10));
        assert_eq!(
            pick(&under, &history),
            on_w2("w1 skipped: 1 GiB available memory, under its 2 GiB floor")
        );
        let mut full = peers.clone();
        full[0].load = Some(crate::agent::PeerLoad {
            running: 2,
            queued: 10,
            slots: 2,
            queue_limit: Some(10),
            ..Default::default()
        });
        assert_eq!(
            pick(&full, &history),
            on_w2("w1 skipped: its queue is full, 10 of 10")
        );
        let timed_out = ran("w1", "app", now - 60, &[("test", 1800, None)]);
        let timed_out = CheckHistory::of_runs(&[run(vec![w1(), w2(), timed_out])], now);
        assert_eq!(
            pick(&peers, &timed_out),
            on_w2(&format!("w1's last test check timed out; {forecast}"))
        );
        let own = choose_peer_with(
            &fix,
            &peers,
            &squads,
            &HashMap::new(),
            &HashMap::new(),
            &[],
            None,
            &history,
            Some("m1"),
            false,
            &HashMap::new(),
            None,
            None,
            |_| None,
        )
        .unwrap();
        assert_eq!((own.peer.name.as_str(), own.why), ("w2", None));

        // w1's owner keeps 10 GiB of memory free, and its checks take 4 GiB of the 12.
        let costly =
            CheckHistory::of_runs(&[run(vec![costed(w1(), "test", 4 * GIB, 1000), w2()])], now);
        let mut floor = peers.clone();
        floor[0].machine.as_mut().unwrap().limits.memory_floor = Some(10 * GIB);
        assert_eq!(
            pick(&floor, &costly),
            on_w2(&format!(
                "{forecast}; w1 skipped: its test checks take 4 GiB of memory, which would \
                 leave 8 GiB available, under its 10 GiB floor"
            ))
        );
        let mut ceiling = peers.clone();
        ceiling[0].machine = Some(machine_with("m1", (12, 16), (400, 500), 60));
        ceiling[0].machine.as_mut().unwrap().limits.cpu_ceiling = Some(50);
        assert_eq!(
            pick(&ceiling, &history),
            on_w2(&format!(
                "{forecast}; w1 skipped: its processors are 60% busy, past its 50% ceiling"
            ))
        );
        let mut busy = peers.clone();
        busy[0].machine = Some(machine_with("m1", (12, 16), (400, 500), 95));
        assert_eq!(
            pick(&busy, &history),
            on_w2(&format!(
                "{forecast}; w1 skipped: its processors are 95% busy, past its 90% ceiling"
            ))
        );
        busy[1].machine = Some(machine_with("m2", (12, 16), (400, 500), 95));
        assert_eq!(
            pick(&busy, &history),
            ("w1".to_owned(), None),
            "no room anywhere: the forecast orders them all"
        );
    }

    /// Issue #1113: without telemetry for each member, squad steps keep today's order (the
    /// least busy machine, then member, then the fastest typical check time): for peers that
    /// report no machine or no resources (older agents), in a folder without history, or
    /// with one member that has no run there yet.
    #[test]
    fn without_telemetry_squad_members_keep_todays_order() {
        use crate::check_history::testing::{run, step as ran};
        let (now, hour) = (crate::runs::unix_now(), 3600);
        let squads = SquadStore::default();
        let parse = |text: &str| Plan::parse(text).unwrap().steps.remove(0);
        let fix = parse("fix #any:app verify=test fix it");
        // With telemetry, w2 would finish first (see the forecast test above).
        let history = CheckHistory::of_runs(
            &[run(vec![
                ran("w1", "app", now - hour, &[("test", 900, Some(0))]),
                ran("w2", "app", now - hour, &[("test", 540, Some(0))]),
            ])],
            now,
        );
        let busy = [("w2", 1)];
        let usual = ("w1".to_owned(), None);

        let older = checked_peers(&["w1", "w2"]);
        assert_eq!(learned(&fix, &older, &squads, &history, &busy), usual);
        let mut unmeasured = roomy_peers(&["w1", "w2"]);
        for peer in &mut unmeasured {
            peer.machine.as_mut().unwrap().resources = None;
        }
        assert_eq!(learned(&fix, &unmeasured, &squads, &history, &busy), usual);
        let peers = roomy_peers(&["w1", "w2", "w3"]);
        let web = parse("fix #any:web verify=test fix it");
        assert_eq!(learned(&web, &peers, &squads, &history, &busy), usual);
        assert_eq!(
            learned(&fix, &peers, &squads, &history, &busy),
            usual,
            "w3 has no run in app"
        );
    }
}
