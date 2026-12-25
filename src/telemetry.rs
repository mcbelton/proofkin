//! Live machine telemetry (issue #1112). Each serving agent samples its machine every
//! [`SAMPLE_EVERY`] (processor use, memory available, free disk space on its volumes, tasks
//! and checks running) and, while connected, reports the samples every [`REPORT_EVERY`],
//! or at once when a sample crosses one of its floors or its ceiling either way (see
//! [`Reporter`]). The boss keeps the last hour of each machine in memory
//! ([`MachineHistory`]); the web UI's Peers card and `proofkin machines` show it with what
//! each check typically costs there. Numbers only: never paths, process names or host names.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use crate::check_history::TypicalCost;
use crate::protocol::{MachineInfo, MachineSample, ResourceLimits};
use crate::resources::{CPU_CEILING, disk_floor, gib, memory_floor};

/// How often a serving agent samples its machine.
pub const SAMPLE_EVERY: Duration = Duration::from_secs(15);
/// How often it reports the samples taken since its last report.
pub const REPORT_EVERY: Duration = Duration::from_secs(30);
/// How far back the boss keeps each machine's samples, in milliseconds.
pub const HISTORY_MS: u64 = 3_600_000;
/// The release whose agents report their machine's resources.
pub const RESOURCES_SINCE: &str = "0.52.0";
/// The release whose agents report their machine's history and their checks' costs.
pub const TELEMETRY_SINCE: &str = "0.54.0";
/// Samples of one machine closer than this are one reading: agents sharing a machine each
/// report it.
const SAME_READING_MS: u64 = 7_500;
/// The most samples a report carries, and the most volumes a sample does.
const MOST_SAMPLES: usize = 16;
const MOST_DISKS: usize = 16;
/// The hour's charts have this many columns, two minutes each.
pub const CHART_COLUMNS: usize = 30;

/// The floors and the ceiling a sample is past.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Crossed {
    pub(crate) memory: bool,
    pub(crate) disk: bool,
    pub(crate) cpu: bool,
}

/// Which of the floors and the ceiling `sample` is past, by the agent's own `limits` or the
/// defaults, as it holds work back (see [`crate::resources::Gauge::hold_with`]).
pub(crate) fn crossed(sample: &MachineSample, limits: &ResourceLimits) -> Crossed {
    Crossed {
        memory: matches!(
            (sample.memory_total, sample.memory_available),
            (Some(total), Some(available))
                if total > 0 && available < memory_floor(total, limits)
        ),
        disk: sample
            .disks
            .iter()
            .any(|disk| disk.total > 0 && disk.free < disk_floor(disk.total, limits)),
        cpu: sample
            .cpu_percent
            .is_some_and(|cpu| cpu > limits.cpu_ceiling.unwrap_or(CPU_CEILING)),
    }
}

/// When a serving agent samples its machine and reports the samples.
#[derive(Debug, Default)]
pub(crate) struct Reporter {
    sampled: Option<Instant>,
    reported: Option<Instant>,
    crossed: Crossed,
    pending: Vec<(Instant, MachineSample)>,
}

impl Reporter {
    /// At `now`, takes a sample with `sample` if [`SAMPLE_EVERY`] has passed since the last
    /// (the first at once), and returns the samples to report, each dated by how long ago it
    /// was taken: the first sample at once, then every [`REPORT_EVERY`], and at once when a
    /// sample crosses one of `limits`' floors or its ceiling, into it or out of it.
    pub(crate) fn tick(
        &mut self,
        now: Instant,
        limits: &ResourceLimits,
        sample: impl FnOnce() -> MachineSample,
    ) -> Option<Vec<MachineSample>> {
        if self
            .sampled
            .is_some_and(|at| now.duration_since(at) < SAMPLE_EVERY)
        {
            return None;
        }
        self.sampled = Some(now);
        let sample = sample();
        let crossed = crossed(&sample, limits);
        let changed = crossed != self.crossed;
        self.crossed = crossed;
        self.pending.push((now, sample));
        if self.pending.len() > MOST_SAMPLES {
            self.pending.remove(0);
        }
        let due = self
            .reported
            .is_none_or(|at| now.duration_since(at) >= REPORT_EVERY);
        if !due && !changed {
            return None;
        }
        self.reported = Some(now);
        Some(
            self.pending
                .drain(..)
                .map(|(at, mut sample)| {
                    sample.ago = now.duration_since(at).as_secs();
                    sample
                })
                .collect(),
        )
    }

    /// With nobody to report to, nothing waits to be sent, and the next sample, once
    /// connected, is taken and reported at once.
    pub(crate) fn reset(&mut self) {
        *self = Self {
            crossed: self.crossed,
            ..Self::default()
        };
    }
}

/// The last hour of each machine's samples, by machine ID, kept in memory.
#[derive(Debug, Default)]
pub struct MachineHistory {
    machines: BTreeMap<String, VecDeque<MachineSample>>,
}

impl MachineHistory {
    /// Adds `samples` of `machine`, received at `now_ms` (Unix milliseconds), each dated by
    /// this clock from how long before it was taken; one of the same reading (another
    /// agent on the machine reported it) is left out. Drops what is older than an hour.
    pub fn add(&mut self, machine: &str, now_ms: u64, samples: Vec<MachineSample>) {
        let since = now_ms.saturating_sub(HISTORY_MS);
        let kept = self.machines.entry(machine.to_owned()).or_default();
        for mut sample in samples.into_iter().take(MOST_SAMPLES) {
            let at = now_ms.saturating_sub(sample.ago.saturating_mul(1000));
            if at < since || kept.iter().any(|s| s.at_ms.abs_diff(at) < SAME_READING_MS) {
                continue;
            }
            sample.ago = 0;
            sample.at_ms = at;
            sample.disks.truncate(MOST_DISKS);
            let place = kept.partition_point(|s| s.at_ms <= at);
            kept.insert(place, sample);
        }
        self.prune(now_ms);
    }

    /// Drops the samples older than an hour at `now_ms`, and machines left without any.
    pub fn prune(&mut self, now_ms: u64) {
        let since = now_ms.saturating_sub(HISTORY_MS);
        for samples in self.machines.values_mut() {
            while samples.front().is_some_and(|s| s.at_ms < since) {
                samples.pop_front();
            }
        }
        self.machines.retain(|_, samples| !samples.is_empty());
    }

    /// Each machine's samples of the last hour at `now_ms`, oldest first.
    pub fn snapshot(&mut self, now_ms: u64) -> BTreeMap<String, Vec<MachineSample>> {
        self.prune(now_ms);
        self.machines
            .iter()
            .map(|(id, samples)| (id.clone(), samples.iter().cloned().collect()))
            .collect()
    }
}

/// What a peer leaves out of `proofkin machines` when its owner withholds its machine's
/// readings from this agent (#1214).
pub const WITHHELD_NOTE: &str = "machine readings not shared with this agent: it sends only \
     its free slots and whether it has room";

/// What a peer on a release that reports less leaves out, and the release to upgrade to:
/// "resources not reported: v0.52.0; upgrade to report them". None for a peer that reports
/// it all, or whose release can't be compared.
pub fn upgrade_note(version: Option<&str>) -> Option<String> {
    let older = |minimum: &str| match version {
        None => true,
        Some(version) => version
            .parse::<crate::upgrade::Version>()
            .ok()
            .zip(minimum.parse().ok())
            .is_some_and(|(version, minimum)| version < minimum),
    };
    if older(RESOURCES_SINCE) {
        Some(format!(
            "resources not reported: v{RESOURCES_SINCE}; upgrade to report them"
        ))
    } else if older(TELEMETRY_SINCE) {
        Some(format!(
            "history and check costs not reported: v{TELEMETRY_SINCE}; upgrade to report them"
        ))
    } else {
        None
    }
}

/// Processor use, memory in use and the fullest disk's space in use in `sample`, in percent.
fn uses(sample: &MachineSample) -> [Option<u32>; 3] {
    let percent = |used: u64, total: u64| {
        (total > 0).then(|| (u128::from(used) * 100 / u128::from(total)) as u32)
    };
    let memory = sample
        .memory_total
        .zip(sample.memory_available)
        .and_then(|(total, available)| percent(total.saturating_sub(available), total));
    let disk = sample
        .disks
        .iter()
        .filter_map(|d| percent(d.total.saturating_sub(d.free), d.total))
        .max();
    [sample.cpu_percent.map(|cpu| cpu.min(100)), memory, disk]
}

/// The hour before `now_ms` of `samples` as [`CHART_COLUMNS`] columns, for processor use,
/// memory in use and the fullest disk's space in use: in each, the most of that in percent,
/// or none where no sample fell.
pub fn charts(samples: &[MachineSample], now_ms: u64) -> [Vec<Option<u32>>; 3] {
    let since = now_ms.saturating_sub(HISTORY_MS);
    let mut charts: [Vec<Option<u32>>; 3] = Default::default();
    for chart in &mut charts {
        chart.resize(CHART_COLUMNS, None);
    }
    for sample in samples.iter().filter(|s| s.at_ms >= since) {
        let column = ((sample.at_ms - since) * CHART_COLUMNS as u64 / HISTORY_MS) as usize;
        let column = column.min(CHART_COLUMNS - 1);
        for (chart, value) in charts.iter_mut().zip(uses(sample)) {
            if let Some(value) = value {
                chart[column] = Some(chart[column].map_or(value, |was| was.max(value)));
            }
        }
    }
    charts
}

/// A chart as a line of block characters, a space where no sample fell.
fn sparkline(chart: &[Option<u32>]) -> String {
    const BLOCKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    chart
        .iter()
        .map(|value| match value {
            Some(percent) => BLOCKS[(*percent as usize * 7 + 50) / 100],
            None => ' ',
        })
        .collect()
}

/// The least and most of `values`, and the last, as in "5–90%, now 35%".
fn range_text(values: &[u64], unit: impl Fn(u64) -> String) -> Option<String> {
    let (least, most, last) = (values.iter().min()?, values.iter().max()?, values.last()?);
    Some(if least == most {
        unit(*last)
    } else {
        format!("{}–{}, now {}", unit(*least), unit(*most), unit(*last))
    })
}

/// A size in bytes in words: "12 GiB", "1.4 GiB", "300 MiB".
pub fn size_text(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        gib(bytes)
    } else {
        format!("{} MiB", bytes >> 20)
    }
}

/// What a check typically costs, in words: "claims 13.5 min, 12 GiB peak memory, 40 min of
/// processor time".
pub fn cost_text(cost: &TypicalCost) -> String {
    let mut text = format!("{} {}", cost.check, crate::check_history::span(cost.millis));
    if let Some(bytes) = cost.peak_memory {
        text += &format!(", {} peak memory", size_text(bytes));
    }
    if let Some(ms) = cost.cpu_millis {
        text += &format!(", {} of processor time", crate::check_history::span(ms));
    }
    text
}

/// What `proofkin machines` asks the running agent: its connected peers, with the machines
/// they report, and the last hour of each machine.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachinesReport {
    pub peers: Vec<MachinePeer>,
    #[serde(default)]
    pub history: BTreeMap<String, Vec<MachineSample>>,
}

/// A connected peer and the machine it runs on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachinePeer {
    pub name: String,
    #[serde(flatten)]
    pub rust: crate::toolchain::PeerRust,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub machine: Option<MachineInfo>,
    /// Peers' tasks it runs, and its slots for them.
    #[serde(default)]
    pub running: u32,
    #[serde(default)]
    pub slots: u32,
    /// Its owner withholds its machine's readings from this agent (#1214): it reports its
    /// slots and whether it has room, and no machine.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub withheld: bool,
    /// What its checks typically cost it, by folder (filled in from the boss's runs).
    #[serde(default)]
    pub costs: Vec<TypicalCost>,
}

/// `report` as `proofkin machines` prints it at `now_ms`: each machine with the peers on it,
/// what it has left now, its work, the last hour's charts of processor, memory and disk use,
/// what each check typically costs there, and each peer that reports less with the release
/// to upgrade to. Peers that report no machine come last.
pub fn machines_text(report: &MachinesReport, now_ms: u64) -> String {
    let mut groups: Vec<(Option<&str>, Vec<&MachinePeer>)> = Vec::new();
    for peer in &report.peers {
        let id = peer.machine.as_ref().map(|m| m.id.as_str());
        match groups.iter_mut().find(|(group, _)| *group == id) {
            Some((_, peers)) => peers.push(peer),
            None => groups.push((id, vec![peer])),
        }
    }
    groups.sort_by_key(|(id, _)| id.is_none());
    if groups.is_empty() {
        return "No peers connected.\n".to_owned();
    }
    let mut out = String::new();
    for (id, peers) in groups {
        let names: Vec<&str> = peers.iter().map(|p| p.name.as_str()).collect();
        let Some(id) = id else {
            out += &format!("Machine not reported: {}\n", names.join(", "));
            notes(&mut out, &peers);
            continue;
        };
        out += &format!("Machine {}: {}\n", &id[..id.len().min(8)], names.join(", "));
        let reports: Vec<&MachineInfo> = peers.iter().filter_map(|p| p.machine.as_ref()).collect();
        let info = reports
            .iter()
            .find(|m| m.resources.is_some())
            .unwrap_or(&reports[0]);
        let now = info
            .resources
            .as_ref()
            .map(|r| r.summary())
            .unwrap_or_else(|| "resources not reported".to_owned());
        out += &format!("  Now: {now}\n");
        out += &format!("  Work: {}\n", work_text(info, &reports, &peers));
        let samples = report.history.get(id).map(Vec::as_slice).unwrap_or(&[]);
        if samples.is_empty() {
            out += "  Last hour: no samples yet\n";
        } else {
            out += &format!(
                "  Last hour ({} sample{}, oldest first, {} min a column):\n",
                samples.len(),
                if samples.len() == 1 { "" } else { "s" },
                HISTORY_MS / 60_000 / CHART_COLUMNS as u64
            );
            let [cpu, memory, disk] = charts(samples, now_ms);
            let cpus: Vec<u64> = samples
                .iter()
                .filter_map(|s| s.cpu_percent.map(u64::from))
                .collect();
            let available: Vec<u64> = samples.iter().filter_map(|s| s.memory_available).collect();
            let free: Vec<u64> = samples
                .iter()
                .filter_map(|s| s.disks.iter().map(|d| d.free).min())
                .collect();
            let lines = [
                ("CPU   ", cpu, range_text(&cpus, |n| format!("{n}%"))),
                (
                    "Memory",
                    memory,
                    range_text(&available, size_text).map(|t| format!("{t} available")),
                ),
                (
                    "Disk  ",
                    disk,
                    range_text(&free, size_text).map(|t| format!("{t} free")),
                ),
            ];
            for (label, chart, said) in lines {
                if let Some(said) = said {
                    out += &format!("    {label} |{}| {said}\n", sparkline(&chart));
                }
            }
        }
        let costs: Vec<String> = peers
            .iter()
            .flat_map(|peer| {
                let mut folders: BTreeMap<&str, Vec<String>> = BTreeMap::new();
                for cost in &peer.costs {
                    folders
                        .entry(cost.folder.as_str())
                        .or_default()
                        .push(cost_text(cost));
                }
                folders.into_iter().map(move |(folder, said)| {
                    format!("{} in {folder}: {}", peer.name, said.join("; "))
                })
            })
            .collect();
        if !costs.is_empty() {
            out += "  Typical check costs (median of the last 5 passing runs):\n";
            for line in costs {
                out += &format!("    {line}\n");
            }
        }
        notes(&mut out, &peers);
    }
    out
}

/// A machine's tasks out of its budget, its checks out of its slots, and the checks waiting
/// for one, as the web UI's Peers card says them.
fn work_text(info: &MachineInfo, reports: &[&MachineInfo], peers: &[&MachinePeer]) -> String {
    let budget = reports
        .iter()
        .filter_map(|m| m.task_budget)
        .min()
        .unwrap_or_else(|| peers.iter().map(|p| p.slots).sum());
    let mut work = vec![format!("{} of {budget} tasks", info.tasks_running)];
    work.push(match info.check_slots {
        Some(slots) => format!("{} of {slots} checks", info.checks_running),
        None => format!(
            "{} check{}",
            info.checks_running,
            if info.checks_running == 1 { "" } else { "s" }
        ),
    });
    if info.checks_waiting > 0 {
        work.push(format!("{} waiting for a check slot", info.checks_waiting));
    }
    work.join(", ")
}

/// A line for each of `peers` that withholds its machine's readings from this agent, or is
/// on a release that reports less.
fn notes(out: &mut String, peers: &[&MachinePeer]) {
    for peer in peers {
        if peer.withheld {
            *out += &format!("  {}: {WITHHELD_NOTE}\n", peer.name);
        } else if let Some(note) = upgrade_note(peer.version.as_deref()) {
            let on = peer
                .version
                .as_deref()
                .map_or_else(|| "an older release".to_owned(), |v| format!("v{v}"));
            *out += &format!("  {} ({on}): {note}\n", peer.name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::DiskSpace;

    const GIB: u64 = 1 << 30;

    fn roomy(cpu: u32) -> MachineSample {
        MachineSample {
            cpu_percent: Some(cpu),
            memory_total: Some(32 * GIB),
            memory_available: Some(20 * GIB),
            disks: vec![DiskSpace {
                free: 400 * GIB,
                total: 500 * GIB,
            }],
            tasks: 1,
            checks: 2,
            ..MachineSample::default()
        }
    }

    /// Every 15 seconds a sample; the first reported at once, then every 30 seconds with
    /// the samples since, each dated by how long ago it was taken; nothing in between.
    #[tokio::test(start_paused = true)]
    async fn samples_come_every_15_seconds_and_reports_every_30() {
        let limits = ResourceLimits::default();
        let mut reporter = Reporter::default();
        let mut taken = 0;
        let mut reports = Vec::new();
        for second in 0..=90 {
            let report = reporter.tick(Instant::now(), &limits, || {
                taken += 1;
                roomy(10)
            });
            if let Some(samples) = report {
                let agos: Vec<u64> = samples.iter().map(|s| s.ago).collect();
                reports.push((second, agos));
            }
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        assert_eq!(taken, 7, "samples at 0, 15, 30, 45, 60, 75 and 90 s");
        assert_eq!(
            reports,
            [
                (0, vec![0]),
                (30, vec![15, 0]),
                (60, vec![15, 0]),
                (90, vec![15, 0])
            ]
        );
    }

    /// A sample that crosses a floor or the ceiling, either way, is reported at once with
    /// those waiting, by the agent's own limits or the defaults.
    #[tokio::test(start_paused = true)]
    async fn crossing_a_floor_or_the_ceiling_reports_at_once() {
        let limits = ResourceLimits {
            cpu_ceiling: Some(80),
            ..ResourceLimits::default()
        };
        let mut reporter = Reporter::default();
        let mut tick = |sample: MachineSample| reporter.tick(Instant::now(), &limits, || sample);
        assert!(tick(roomy(10)).is_some(), "the first at once");
        tokio::time::advance(SAMPLE_EVERY).await;
        let busy = tick(roomy(85)).expect("over the agent's own ceiling: at once");
        assert_eq!(busy.len(), 1);
        tokio::time::advance(SAMPLE_EVERY).await;
        assert!(tick(roomy(90)).is_none(), "still over it: not again");
        tokio::time::advance(SAMPLE_EVERY).await;
        let calm = tick(roomy(20)).expect("back under it: at once");
        assert_eq!(calm.iter().map(|s| s.ago).collect::<Vec<_>>(), [15, 0]);

        tokio::time::advance(SAMPLE_EVERY).await;
        let mut short = roomy(20);
        short.memory_available = Some(GIB);
        assert!(tick(short).is_some(), "memory under its default floor");
        tokio::time::advance(SAMPLE_EVERY).await;
        let mut full = roomy(20);
        full.disks.push(DiskSpace {
            free: 5 * GIB,
            total: 100 * GIB,
        });
        assert!(tick(full).is_some(), "memory back, a disk under its floor");
    }

    /// Reconnecting after a while without peers samples and reports at once, without the
    /// samples of before.
    #[tokio::test(start_paused = true)]
    async fn after_a_reset_the_next_sample_is_reported_at_once() {
        let limits = ResourceLimits::default();
        let mut reporter = Reporter::default();
        assert!(
            reporter
                .tick(Instant::now(), &limits, || roomy(1))
                .is_some()
        );
        tokio::time::advance(SAMPLE_EVERY).await;
        assert!(
            reporter
                .tick(Instant::now(), &limits, || roomy(2))
                .is_none()
        );
        reporter.reset();
        tokio::time::advance(Duration::from_secs(1)).await;
        let report = reporter.tick(Instant::now(), &limits, || roomy(3)).unwrap();
        assert_eq!(report, [roomy(3)]);
    }

    /// The boss dates each sample by its own clock, keeps one of a reading two agents on the
    /// machine both report, and keeps an hour: older samples, and machines left without any,
    /// are dropped.
    #[test]
    fn the_boss_keeps_an_hour_of_each_machine() {
        let mut history = MachineHistory::default();
        let start = 1_700_000_000_000;
        let at = |ago: u64, cpu: u32| MachineSample { ago, ..roomy(cpu) };
        history.add("m1", start, vec![at(15, 10), at(0, 20)]);
        // Another agent on m1 reports the same readings, a few seconds apart.
        history.add("m1", start + 3_000, vec![at(16, 11), at(1, 21)]);
        history.add("m2", start, vec![at(0, 50)]);
        let now = history.snapshot(start + 3_000);
        let m1: Vec<(u64, Option<u32>)> =
            now["m1"].iter().map(|s| (s.at_ms, s.cpu_percent)).collect();
        assert_eq!(m1, [(start - 15_000, Some(10)), (start, Some(20))]);
        assert!(now["m1"].iter().all(|s| s.ago == 0));

        // Every 30 s for an hour and more: only the last hour stays.
        for i in 1..=130 {
            history.add("m1", start + i * 30_000, vec![at(0, 30)]);
        }
        let later = start + 130 * 30_000;
        let now = history.snapshot(later);
        assert!(now["m1"].iter().all(|s| s.at_ms >= later - HISTORY_MS));
        assert_eq!(now["m1"].len(), 121);
        assert!(!now.contains_key("m2"), "nothing of m2 within the hour");
        // A sample dated before the hour isn't kept.
        history.add("m3", later, vec![at(HISTORY_MS / 1000 + 1, 5)]);
        assert!(!history.snapshot(later).contains_key("m3"));
    }

    fn info(id: &str) -> MachineInfo {
        MachineInfo {
            id: id.to_owned(),
            tasks_running: 2,
            checks_running: 1,
            checks_waiting: 1,
            resources: Some(crate::protocol::MachineResources {
                processors: Some(8),
                cpu_percent: Some(35),
                memory_total: Some(32 * GIB),
                memory_available: Some(20 * GIB),
                home_disk: Some(DiskSpace {
                    free: 400 * GIB,
                    total: 500 * GIB,
                }),
                ..Default::default()
            }),
            task_budget: None,
            check_slots: Some(2),
            limits: ResourceLimits::default(),
            owner: None,
            host: None,
            guests: Vec::new(),
            moved: None,
            joined_from: None,
            budgets: Default::default(),
        }
    }

    /// `proofkin machines` prints each machine with its peers, what it has now, its work,
    /// the last hour's charts and ranges, and each check's typical cost there by member and
    /// folder; numbers only. Peers on older releases are named with the release to upgrade
    /// to, and those that report no machine come last.
    #[test]
    fn proofkin_machines_prints_each_machine_its_hour_and_costs() {
        let now = 1_700_000_000_000;
        let id = "0123456789abcdef";
        let mut history = MachineHistory::default();
        history.add(id, now - 1_800_000, vec![at_cpu(0, 5)]);
        history.add(id, now - 60_000, vec![at_cpu(0, 100)]);
        history.add(id, now, vec![at_cpu(0, 35)]);
        let report = MachinesReport {
            peers: vec![
                MachinePeer {
                    name: "w1".into(),
                    rust: Default::default(),
                    version: Some("0.54.0".into()),
                    machine: Some(info(id)),
                    running: 2,
                    slots: 2,
                    withheld: false,
                    costs: vec![TypicalCost {
                        folder: "app".into(),
                        check: "claims".into(),
                        millis: 810_000,
                        peak_memory: Some(12 * GIB),
                        cpu_millis: Some(2_400_000),
                    }],
                },
                MachinePeer {
                    name: "old".into(),
                    version: Some("0.40.0".into()),
                    ..MachinePeer::default()
                },
                MachinePeer {
                    name: "w2".into(),
                    version: Some("0.53.0".into()),
                    machine: Some(info(id)),
                    slots: 2,
                    ..MachinePeer::default()
                },
            ],
            history: history.snapshot(now),
        };
        let text = machines_text(&report, now);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "Machine 01234567: w1, w2");
        assert!(lines[1].starts_with("  Now: 8 processors"), "{text}");
        assert_eq!(
            lines[2],
            "  Work: 2 of 4 tasks, 1 of 2 checks, 1 waiting for a check slot"
        );
        assert_eq!(
            lines[3],
            "  Last hour (3 samples, oldest first, 2 min a column):"
        );
        // Half an hour ago in column 15 (5%), the last two minutes in the last (100% at most).
        let cpu = format!(
            "    CPU    |{}▁{}█| 5%–100%, now 35%",
            " ".repeat(15),
            " ".repeat(13)
        );
        assert_eq!(lines[4], cpu);
        assert!(lines[5].starts_with("    Memory |"), "{text}");
        assert!(lines[5].ends_with("| 20 GiB available"), "{text}");
        assert!(lines[6].ends_with("| 400 GiB free"), "{text}");
        assert_eq!(
            lines[7..10],
            [
                "  Typical check costs (median of the last 5 passing runs):",
                "    w1 in app: claims 14 min, 12 GiB peak memory, 40 min of processor time",
                "  w2 (v0.53.0): history and check costs not reported: v0.54.0; upgrade to report them",
            ]
        );
        assert_eq!(
            lines[10..],
            [
                "Machine not reported: old",
                "  old (v0.40.0): resources not reported: v0.52.0; upgrade to report them",
            ]
        );
        assert!(!text.contains(id), "only the short id");
        assert_eq!(
            machines_text(&MachinesReport::default(), now),
            "No peers connected.\n"
        );
    }

    fn at_cpu(ago: u64, cpu: u32) -> MachineSample {
        MachineSample { ago, ..roomy(cpu) }
    }

    /// A peer that sends no release is older than any; one on a release that reports it
    /// all, or one that can't be compared, gets no note.
    #[test]
    fn older_peers_are_named_with_the_release_that_reports() {
        assert_eq!(
            upgrade_note(None).as_deref(),
            Some("resources not reported: v0.52.0; upgrade to report them")
        );
        assert_eq!(
            upgrade_note(Some("0.53.9")).as_deref(),
            Some("history and check costs not reported: v0.54.0; upgrade to report them")
        );
        assert_eq!(upgrade_note(Some("0.54.0")), None);
        assert_eq!(upgrade_note(Some("next")), None);
    }
}
