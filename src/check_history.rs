//! What squads learn about their members from the boss's evidence runs (issue #403): a
//! member whose last run of a step's check timed out is left out while another member can
//! run it, and of equally busy members the one whose checks typically finish sooner goes
//! first (see [`crate::plan::choose_peer`]). It reads the runs saved in the last
//! [`HISTORY_DAYS`] days (`runs/<id>/run.json`), each step's checks as its peer's signed
//! evidence says, and the run going on.
//!
//! It also has what a worker keeps of its own runs of a folder's Rust tests (issue #4668):
//! how long its test binaries and their tests took ([`TestTimes`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::plan::{Step, StepState};
use crate::profile::PlanChecks;
use crate::protocol::{Progress, UsualTime};
use crate::runs::RunRecord;
use crate::shares::DATA_SHARE;

/// How far back squads look: the evidence runs of the last 14 days.
pub const HISTORY_DAYS: u64 = 14;
/// A member's typical time is the median of its last this many passing runs.
pub const TYPICAL_OF: usize = 5;

/// One check a member ran, as its evidence says.
#[derive(Debug, Clone)]
struct Check {
    name: String,
    passed: bool,
    /// It has no exit code: it ran past the runtime's limit (or couldn't start).
    timed_out: bool,
    millis: u64,
    /// What its processes used, where the member's platform measured it.
    cost: Option<crate::evidence::CheckCost>,
}

/// What a check typically costs a member in a folder (issue #1112): over its last
/// [`TYPICAL_OF`] passing runs, the median wall time, and the medians of the peak memory and
/// processor time of those that measured them (none if none did).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TypicalCost {
    pub folder: String,
    pub check: String,
    pub millis: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_memory: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_millis: Option<u64>,
}

/// What a step's checks typically need on a member in its folder (see
/// [`CheckHistory::need`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Need {
    /// Their typical time in all, in milliseconds.
    pub millis: u64,
    /// Bytes of memory the hungriest of them typically took at its peak.
    pub peak_memory: Option<u64>,
    /// Milliseconds of processor time they typically took in all.
    pub cpu_millis: Option<u64>,
}

/// The checks a member ran for a step.
#[derive(Debug, Clone)]
struct Ran {
    /// The member, by the boss's name for it.
    peer: String,
    folder: String,
    /// When it finished (Unix seconds), as its evidence says.
    at: u64,
    signature: String,
    checks: Vec<Check>,
    /// For a pull request step: its pull request's CI checks that passed on the merged head,
    /// with how long each took, as its evidence says.
    ci: Vec<(String, u64)>,
}

impl Ran {
    /// What the checks of `step` did, as its state says: only evidence its peer signed, with
    /// checks in it (or, for a pull request step, timed CI checks), counts.
    fn of(step: &Step, state: &StepState) -> Option<Self> {
        let (peer, evidence) = match state {
            StepState::Done {
                peer,
                evidence: Some(evidence),
                verified: true,
                ..
            }
            | StepState::Failed {
                peer: Some(peer),
                evidence: Some(evidence),
                verified: true,
                ..
            } => (peer, evidence),
            _ => return None,
        };
        let ci: Vec<(String, u64)> = evidence
            .pull_request
            .iter()
            .filter(|pull| pull.has_passing_checks())
            .flat_map(|pull| &pull.checks)
            .filter(|check| check.result == "SUCCESS")
            .filter_map(|check| Some((check.name.clone(), check.millis?)))
            .collect();
        if evidence.checks.is_empty() && ci.is_empty() {
            return None;
        }
        Some(Self {
            peer: peer.clone(),
            folder: evidence
                .share
                .clone()
                .or_else(|| step.share.clone())
                .unwrap_or_else(|| DATA_SHARE.to_owned()),
            at: evidence.finished_unix,
            signature: evidence.signature.clone(),
            checks: evidence
                .checks
                .iter()
                .map(|c| Check {
                    name: c.name.clone(),
                    passed: c.passed,
                    timed_out: c.exit_code.is_none(),
                    millis: c.millis,
                    cost: c.cost,
                })
                .collect(),
            ci,
        })
    }

    /// Its run of check `name`.
    fn check(&self, name: &str) -> Option<&Check> {
        self.checks.iter().rfind(|c| c.name == name)
    }

    /// The time checks `names` took in all, if each of them ran and passed.
    fn passed_in(&self, names: &[&str]) -> Option<u64> {
        names
            .iter()
            .map(|name| self.check(name).filter(|c| c.passed).map(|c| c.millis))
            .sum()
    }

    /// How long its pull request's CI took to run check `name`: the CI job named like it
    /// (GitHub can name an Actions job `workflow / job`), else its longest job, which ran
    /// the check if any did. None for a step without timed CI checks.
    fn ci_time(&self, name: &str) -> Option<u64> {
        let job = |ci: &str| ci.rsplit_once(" / ").map_or(ci, |(_, job)| job).to_owned();
        self.ci
            .iter()
            .find(|(ci, _)| ci == name || job(ci) == name)
            .or_else(|| self.ci.iter().max_by_key(|(_, millis)| *millis))
            .map(|(_, millis)| *millis)
    }
}

/// The steps of `run` that ran checks.
fn ran_in(run: &RunRecord) -> Vec<Ran> {
    run.steps
        .iter()
        .filter_map(|s| Ran::of(&s.step, &s.state))
        .collect()
}

/// A saved run's steps that ran checks, as its `run.json` was when it was read.
#[derive(Debug, Clone, Default)]
struct Saved {
    changed: Option<SystemTime>,
    len: u64,
    steps: Vec<Ran>,
}

/// A check's recent runs by one member in one folder, for [`CheckHistory::summary`].
#[derive(Default)]
struct Times {
    /// Its passing runs' times, newest first.
    passed: Vec<u64>,
    /// Whether its last run timed out.
    last_timed_out: Option<bool>,
}

/// What the boss's evidence runs of the last [`HISTORY_DAYS`] days, and the run going on, say
/// about the members' checks, by member and folder (see [`CheckHistory::timed_out`] and
/// [`CheckHistory::typical`]).
#[derive(Debug, Clone, Default)]
pub struct CheckHistory {
    /// The saved runs, by their folder's name: one is read again only when its `run.json`
    /// changes.
    saved: HashMap<String, Saved>,
    /// The steps of the run going on.
    current: Vec<Ran>,
    /// All of them in the window, each once (a resumed run keeps the evidence of the steps
    /// it reuses), newest first.
    recent: Vec<Ran>,
    /// The window's start (Unix seconds).
    since: u64,
}

impl CheckHistory {
    /// The history the runs saved in `runs_dir` make, as of `now` (Unix seconds).
    pub fn load(runs_dir: &Path, now: u64) -> Self {
        let mut history = Self::default();
        history.refresh(runs_dir, now);
        history
    }

    /// Reads the runs in `runs_dir` again, as of `now`: only those whose `run.json` changed
    /// since the last read (one that doesn't parse counts for nothing). Runs removed since,
    /// or last written before the window, are left out.
    pub fn refresh(&mut self, runs_dir: &Path, now: u64) {
        self.since = now.saturating_sub(HISTORY_DAYS * 86_400);
        let window = SystemTime::UNIX_EPOCH + Duration::from_secs(self.since);
        let mut saved = HashMap::new();
        if let Ok(entries) = std::fs::read_dir(runs_dir) {
            for entry in entries.flatten() {
                let path = entry.path().join("run.json");
                let Ok(meta) = std::fs::metadata(&path) else {
                    continue;
                };
                let changed = meta.modified().ok();
                // Written before the window: none of its steps ended in it.
                if changed.is_some_and(|at| at < window) {
                    continue;
                }
                let id = entry.file_name().to_string_lossy().into_owned();
                let same = self.saved.remove(&id).filter(|was| {
                    changed.is_some() && was.changed == changed && was.len == meta.len()
                });
                let run = same.unwrap_or_else(|| Saved {
                    changed,
                    len: meta.len(),
                    steps: std::fs::read(&path)
                        .ok()
                        .and_then(|bytes| serde_json::from_slice::<RunRecord>(&bytes).ok())
                        .map(|run| ran_in(&run))
                        .unwrap_or_default(),
                });
                saved.insert(id, run);
            }
        }
        self.saved = saved;
        self.merge();
    }

    /// The history of `runs` as of `now`, as if they were saved.
    #[cfg(test)]
    pub(crate) fn of_runs(runs: &[RunRecord], now: u64) -> Self {
        let mut history = Self {
            since: now.saturating_sub(HISTORY_DAYS * 86_400),
            ..Self::default()
        };
        for (i, run) in runs.iter().enumerate() {
            let steps = ran_in(run);
            history.saved.insert(
                i.to_string(),
                Saved {
                    steps,
                    ..Saved::default()
                },
            );
        }
        history.merge();
        history
    }

    /// The run going on counts too: its steps' states in `states`, by step id.
    pub fn with_run(&mut self, steps: &[Step], states: &BTreeMap<String, StepState>) {
        self.current = steps
            .iter()
            .filter_map(|s| Ran::of(s, states.get(&s.id)?))
            .collect();
        self.merge();
    }

    fn merge(&mut self) {
        let mut seen = HashSet::new();
        let mut recent: Vec<Ran> = self
            .saved
            .values()
            .flat_map(|run| &run.steps)
            .chain(&self.current)
            .filter(|ran| ran.at >= self.since && seen.insert(ran.signature.clone()))
            .cloned()
            .collect();
        recent.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.signature.cmp(&b.signature)));
        self.recent = recent;
    }

    /// `peer`'s steps in `folder`, newest first.
    fn runs<'a>(&'a self, peer: &'a str, folder: &'a str) -> impl Iterator<Item = &'a Ran> {
        self.recent
            .iter()
            .filter(move |ran| ran.peer == peer && ran.folder == folder)
    }

    /// The checks of `step` whose last run by `peer`, in the step's folder, timed out.
    pub fn timed_out<'s>(&self, peer: &str, step: &'s Step) -> Vec<&'s str> {
        let folder = folder_of(step);
        names(step)
            .into_iter()
            .filter(|name| {
                self.runs(peer, folder)
                    .find_map(|ran| ran.check(name))
                    .is_some_and(|check| check.timed_out)
            })
            .collect()
    }

    /// How long `step`'s checks typically take `peer` in the step's folder, in milliseconds:
    /// the median, over its last [`TYPICAL_OF`] steps where they all ran and passed, of the
    /// time they took in all. None for a step without checks, or a member without such a run.
    pub fn typical(&self, peer: &str, step: &Step) -> Option<u64> {
        let names = names(step);
        if names.is_empty() {
            return None;
        }
        let totals: Vec<u64> = self
            .runs(peer, folder_of(step))
            .filter_map(|ran| ran.passed_in(&names))
            .take(TYPICAL_OF)
            .collect();
        median(&totals)
    }

    /// What `step`'s checks typically need on `peer` in the step's folder, for the placement
    /// forecast (issue #1113): their time in all ([`Self::typical`]), the most memory one of
    /// them took at its peak, where one measured it, and the processor time they took in
    /// all, where each measured it ([`Self::costs`]). None as for [`Self::typical`].
    pub fn need(&self, peer: &str, step: &Step) -> Option<Need> {
        let millis = self.typical(peer, step)?;
        let folder = folder_of(step);
        let names = names(step);
        let costs: Vec<TypicalCost> = self
            .costs(peer)
            .into_iter()
            .filter(|cost| cost.folder == folder && names.contains(&cost.check.as_str()))
            .collect();
        let cpu_millis: Option<u64> = if costs.len() == names.len() {
            costs.iter().map(|cost| cost.cpu_millis).sum()
        } else {
            None
        };
        Some(Need {
            millis,
            peak_memory: costs.iter().filter_map(|cost| cost.peak_memory).max(),
            cpu_millis,
        })
    }

    /// How long check `name` typically takes `peer` in `folder`, in milliseconds: the median
    /// of its last [`TYPICAL_OF`] passing runs. None without such a run.
    pub fn check_typical(&self, peer: &str, folder: &str, name: &str) -> Option<u64> {
        let times: Vec<u64> = self
            .runs(peer, folder)
            .filter_map(|ran| ran.check(name).filter(|c| c.passed).map(|c| c.millis))
            .take(TYPICAL_OF)
            .collect();
        median(&times)
    }

    /// How long the pull request CI of `folder` typically takes to run check `name`, in
    /// milliseconds: the median, over its last [`TYPICAL_OF`] merged pull requests whose CI
    /// passed, of the time its job took (see [`Ran::ci_time`]). None without such a run.
    pub fn ci_typical(&self, folder: &str, name: &str) -> Option<u64> {
        let times: Vec<u64> = self
            .recent
            .iter()
            .filter(|ran| ran.folder == folder)
            .filter_map(|ran| ran.ci_time(name))
            .take(TYPICAL_OF)
            .collect();
        median(&times)
    }

    /// The longest the pull request CI of `folder` took to run each of its checks, in
    /// milliseconds, by the check's name: over the last [`TYPICAL_OF`] merged pull requests
    /// whose CI passed and timed it. The boss takes a check that runs past twice that for
    /// stuck in progress (#1623).
    pub fn ci_longest(&self, folder: &str) -> BTreeMap<String, u64> {
        let mut times: BTreeMap<String, Vec<u64>> = BTreeMap::new();
        for ran in self.recent.iter().filter(|ran| ran.folder == folder) {
            for (name, millis) in &ran.ci {
                let runs = times.entry(name.clone()).or_default();
                if runs.len() < TYPICAL_OF {
                    runs.push(*millis);
                }
            }
        }
        times
            .into_iter()
            .filter_map(|(name, runs)| Some((name, runs.into_iter().max()?)))
            .collect()
    }

    /// Where a step's check its folder's pull request CI also runs goes, in `mode`, when
    /// `peer` would run it in `folder` (see [`place`]), and the times that decided it.
    pub fn place(
        &self,
        mode: PlanChecks,
        peer: &str,
        folder: &str,
        name: &str,
    ) -> (Place, Option<u64>, Option<u64>) {
        let (worker, ci) = match mode {
            PlanChecks::Auto => (
                self.check_typical(peer, folder, name),
                self.ci_typical(folder, name),
            ),
            _ => (None, None),
        };
        (place(mode, worker, ci), worker, ci)
    }

    /// How long `peer`'s checks typically take, by folder: for each check, the median of its
    /// last [`TYPICAL_OF`] passing runs, and whether its last run timed out, as in `in app:
    /// lint 3.1 s, test 4 min (last run timed out)`. None when no run says.
    pub fn summary(&self, peer: &str) -> Option<String> {
        let mut folders: BTreeMap<&str, BTreeMap<&str, Times>> = BTreeMap::new();
        for ran in self.recent.iter().filter(|ran| ran.peer == peer) {
            let checks = folders.entry(ran.folder.as_str()).or_default();
            for check in &ran.checks {
                let times = checks.entry(check.name.as_str()).or_default();
                if times.last_timed_out.is_none() {
                    times.last_timed_out = Some(check.timed_out);
                }
                if check.passed && times.passed.len() < TYPICAL_OF {
                    times.passed.push(check.millis);
                }
            }
        }
        let parts: Vec<String> = folders
            .into_iter()
            .filter_map(|(folder, checks)| {
                let said: Vec<String> = checks
                    .into_iter()
                    .filter_map(|(name, times)| {
                        let timed_out = if times.last_timed_out == Some(true) {
                            " (last run timed out)"
                        } else {
                            ""
                        };
                        match median(&times.passed) {
                            Some(ms) => Some(format!("{name} {}{timed_out}", span(ms))),
                            None if !timed_out.is_empty() => Some(format!("{name}{timed_out}")),
                            None => None,
                        }
                    })
                    .collect();
                (!said.is_empty()).then(|| format!("in {folder}: {}", said.join(", ")))
            })
            .collect();
        (!parts.is_empty()).then(|| parts.join("; "))
    }

    /// What each check typically costs `peer`, by folder and check (see [`TypicalCost`]),
    /// for the checks with a passing run.
    pub fn costs(&self, peer: &str) -> Vec<TypicalCost> {
        let mut checks: BTreeMap<(&str, &str), Vec<&Check>> = BTreeMap::new();
        for ran in self.recent.iter().filter(|ran| ran.peer == peer) {
            for check in &ran.checks {
                // A step that ran a check more than once counts its last run.
                let last = ran
                    .check(&check.name)
                    .is_some_and(|last| std::ptr::eq(last, check));
                let runs = checks
                    .entry((ran.folder.as_str(), check.name.as_str()))
                    .or_default();
                if last && check.passed && runs.len() < TYPICAL_OF {
                    runs.push(check);
                }
            }
        }
        checks
            .into_iter()
            .filter_map(|((folder, name), runs)| {
                let measured = |of: fn(&crate::evidence::CheckCost) -> Option<u64>| {
                    let values: Vec<u64> = runs.iter().filter_map(|c| of(&c.cost?)).collect();
                    median(&values)
                };
                Some(TypicalCost {
                    folder: folder.to_owned(),
                    check: name.to_owned(),
                    millis: median(&runs.iter().map(|c| c.millis).collect::<Vec<_>>())?,
                    peak_memory: measured(|cost| cost.peak_memory),
                    cpu_millis: measured(|cost| cost.cpu_millis),
                })
            })
            .collect()
    }

    /// Times `progress`, which `peer` just sent for `step`, as of `now_ms` (Unix ms), with
    /// `before` the step's last progress from it: its text has gone on since `before`'s if it
    /// says the same, else since now; and, for a check it says runs (see [`running_check`]),
    /// how long that check usually takes `peer` in the step's folder (issue #1109).
    pub fn time(
        &self,
        progress: &mut Progress,
        before: Option<&Progress>,
        peer: &str,
        step: &Step,
        now_ms: u64,
    ) {
        progress.since_ms = before
            .filter(|before| before.text == progress.text)
            .and_then(|before| before.since_ms)
            .or(Some(now_ms));
        progress.usual = running_check(&progress.text).and_then(|(check, again)| {
            Some(Box::new(UsualTime {
                millis: self.check_typical(peer, folder_of(step), check)?,
                check: check.to_owned(),
                peer: peer.to_owned(),
                again,
            }))
        });
    }
}

/// A check runs long past twice its usual time, when that is at least this much over it.
pub const LONG_MARGIN_MS: u64 = 10 * 60_000;

/// Whether a check that has run `elapsed` ms runs long, against its `usual` ms: past twice
/// that, and at least [`LONG_MARGIN_MS`] over it.
pub fn runs_long(elapsed: u64, usual: u64) -> bool {
    elapsed > usual.saturating_mul(2) && elapsed.saturating_sub(usual) >= LONG_MARGIN_MS
}

/// The check a step's progress text says runs now, and whether it runs again to see whether
/// it fails without the change: `running check NAME (2 of 3)` or `checking whether NAME
/// fails without the change` (not while that waits for a check slot or the machine).
pub fn running_check(text: &str) -> Option<(&str, bool)> {
    let mut parts = text.split("; ");
    while let Some(part) = parts.next() {
        if let Some((_, rest)) = part.split_once("running check ") {
            let name = rest.split_once(" (").map_or(rest, |(name, _)| name);
            return (!name.is_empty()).then_some((name, false));
        }
        if let Some(name) = part
            .split_once("checking whether ")
            .and_then(|(_, rest)| rest.strip_suffix(" fails without the change"))
        {
            let waits = parts
                .next()
                .is_some_and(|next| next.starts_with("waiting") || crate::resources::is_wait(next));
            return (!name.is_empty() && !waits).then_some((name, true));
        }
    }
    None
}

/// What a step's progress line says after its text about how long that has gone on, as of
/// `now_ms` (Unix ms), and whether it runs long (the warning): ` for 9 min · usually 14 min
/// on w1`, ` for 5 min · the whole check again, usually 14 min on w1`, ` for 9 min` without
/// history, or ` · longer than usual: 31 min, usually 14 min on w1`. None for progress the
/// boss didn't time.
pub fn progress_time(progress: &Progress, now_ms: u64) -> Option<(String, bool)> {
    let elapsed = now_ms.saturating_sub(progress.since_ms?);
    let Some(usual) = &progress.usual else {
        return Some((format!(" for {}", span(elapsed)), false));
    };
    let again = if usual.again {
        "the whole check again, "
    } else {
        ""
    };
    let usually = format!("{again}usually {} on {}", span(usual.millis), usual.peer);
    Some(if runs_long(elapsed, usual.millis) {
        (
            format!(" · longer than usual: {}, {usually}", span(elapsed)),
            true,
        )
    } else {
        (format!(" for {} · {usually}", span(elapsed)), false)
    })
}

/// A step's progress text with [`progress_time`], for the CLI.
pub fn progress_line(progress: &Progress, now_ms: u64) -> String {
    let time = progress_time(progress, now_ms)
        .map(|(time, _)| time)
        .unwrap_or_default();
    format!("{}{time}", progress.text)
}

/// Now, in Unix milliseconds.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// Where a check that a folder's pull request CI also runs goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// The worker runs it before the pull request.
    Worker,
    /// It is left to the pull request's CI.
    Ci,
}

/// Where `mode` puts such a check: `local` on the worker, `ci` to CI, and `auto` where it
/// typically finished faster, `worker` and `ci` milliseconds; CI while either is unknown.
pub fn place(mode: PlanChecks, worker: Option<u64>, ci: Option<u64>) -> Place {
    match (mode, worker, ci) {
        (PlanChecks::Local, ..) => Place::Worker,
        (PlanChecks::Auto, Some(worker), Some(ci)) if worker < ci => Place::Worker,
        _ => Place::Ci,
    }
}

/// The checks `step` asks for, each once.
fn names(step: &Step) -> Vec<&str> {
    let mut names: Vec<&str> = Vec::new();
    for name in &step.checks {
        if !names.contains(&name.as_str()) {
            names.push(name);
        }
    }
    names
}

fn folder_of(step: &Step) -> &str {
    step.share.as_deref().unwrap_or(DATA_SHARE)
}

pub(crate) fn median(values: &[u64]) -> Option<u64> {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let mid = sorted.len() / 2;
    match sorted.len() {
        0 => None,
        n if n.is_multiple_of(2) => Some((sorted[mid - 1] + sorted[mid]) / 2),
        _ => Some(sorted[mid]),
    }
}

/// `ms` milliseconds in words: `3.1 s`, `12 s`, `4 min 5 s`, `12 min`, `1 h 5 min`.
pub fn span(ms: u64) -> String {
    if ms < 9_950 {
        return format!("{:.1} s", ms as f64 / 1000.0);
    }
    let secs = (ms + 500) / 1000;
    if secs < 60 {
        return format!("{secs} s");
    }
    if secs < 600 {
        return match secs % 60 {
            0 => format!("{} min", secs / 60),
            s => format!("{} min {s} s", secs / 60),
        };
    }
    let mins = (secs + 30) / 60;
    match (mins / 60, mins % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// [`span`] to the second (to the tenth under a minute), for two spans that read the same.
fn to_the_second(ms: u64) -> String {
    let secs = (ms + 500) / 1000;
    match (secs / 3600, secs % 3600 / 60, secs % 60) {
        (0, 0, _) => format!("{:.1} s", ms as f64 / 1000.0),
        (0, m, s) => format!("{m} min {s} s"),
        (h, m, s) => format!("{h} h {m} min {s} s"),
    }
}

/// `a`, `a and b`, `a, b and c`.
fn and_list(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The checks `step` asks for in words: `test`, `lint and test`.
pub(crate) fn checks_text(step: &Step) -> String {
    and_list(&names(step))
}

/// Why a squad step didn't go to `peer`, the member it would have gone to: its last runs of
/// `checks` timed out, as in `w1's last test check timed out`.
pub(crate) fn timed_out_text(peer: &str, checks: &[&str]) -> String {
    let noun = if checks.len() == 1 { "check" } else { "checks" };
    format!("{peer}'s last {} {noun} timed out", and_list(checks))
}

/// Why `step` went to a member whose checks typically take `mine` milliseconds rather than to
/// `other`, as busy, whose take `theirs` (None: it has no recent passing run of them), as in
/// `its test checks take 4 min, w1's 9 min`.
pub(crate) fn sooner_text(step: &Step, mine: u64, other: &str, theirs: Option<u64>) -> String {
    let checks = and_list(&names(step));
    match theirs {
        Some(theirs) if span(mine) == span(theirs) => format!(
            "its {checks} checks take {}, {other}'s {}",
            to_the_second(mine),
            to_the_second(theirs)
        ),
        Some(theirs) => format!(
            "its {checks} checks take {}, {other}'s {}",
            span(mine),
            span(theirs)
        ),
        None => format!(
            "its {checks} checks take {}, and {other} has no recent passing run of them",
            span(mine)
        ),
    }
}

/// The last runs kept of each test binary.
const BINARY_RUNS_KEPT: usize = 5;
/// The last times kept of each test.
const TEST_TIMES_KEPT: usize = 3;
/// The last runs of checks kept in a folder's [`TestTimes`].
const CHECK_RUNS_KEPT: usize = 30;
/// The test binaries kept in a folder's [`TestTimes`]: those that ran last.
const BINARIES_KEPT: usize = 500;
/// The tests kept in a folder's [`TestTimes`], over all its binaries: those that ran last.
const TESTS_KEPT: usize = 20_000;
/// The longest name of a test kept, in bytes.
const NAME_KEPT: usize = 300;
/// The folders whose [`TestTimes`] a Proofkin home keeps: those that ran tests last.
const FOLDERS_KEPT: usize = 50;

/// How long the Rust tests of a folder took on this worker (issue #4668), kept in the Proofkin
/// home's `check-slots/test-times/`, in a file for each folder. They aren't in the
/// `durations.json` beside it, which an earlier release would then no longer read.
///
/// `cargo test` runs a folder's binaries one after another, and the tests of each in parallel:
/// on the clock a run takes the sum of its binaries' times, not of its tests'. Its test
/// harness says how long a binary took, but not each test. Check changed estimates how long
/// its selection takes from these times ([`crate::changed_tests::choose`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TestTimes {
    /// By the binary's root file in the folder, with `/` (`src/lib.rs`, `tests/ui.rs`).
    pub binaries: BTreeMap<String, BinaryTimes>,
    /// The last runs of checks, oldest first.
    pub runs: Vec<CheckTime>,
}

/// How long a test binary and its tests took.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BinaryTimes {
    /// When it last ran, in Unix milliseconds.
    pub at_ms: u64,
    /// Its last runs, oldest first. None from cargo nextest, which runs the tests of all
    /// binaries together.
    pub runs: Vec<BinaryTime>,
    /// Its tests that finished, by the name the test harness prints.
    pub tests: BTreeMap<String, TestTime>,
}

/// One run of a test binary: its time on the clock, with its tests in parallel.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BinaryTime {
    pub at_ms: u64,
    pub millis: u64,
    /// How many tests it ran, or was to run when it was stopped.
    pub tests: usize,
    /// It ran all its tests, except the ignored ones.
    pub whole: bool,
    /// The check's time limit stopped it: it takes at least `millis`.
    pub at_least: bool,
}

/// How long a test took in its last runs: at most [`TEST_TIMES_KEPT`] times over both kinds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TestTime {
    /// When it last finished, in Unix milliseconds.
    pub at_ms: u64,
    /// Its own last times, oldest first, where the runner says them (cargo nextest).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub millis: Vec<u64>,
    /// The most it can have taken in its last runs with `cargo test`, oldest first: from when
    /// the harness had a thread free for it, as the tests before it finished, to its own finish.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub within: Vec<u64>,
    /// With times of both kinds, which each is, oldest first: true for one of `within`. Empty
    /// with one kind, and in a file written before this was kept.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<bool>,
}

impl TestTime {
    /// The median of its last times, of both kinds; none when it has none.
    pub(crate) fn typical_millis(&self) -> Option<u64> {
        let times: Vec<u64> = self.millis.iter().chain(&self.within).copied().collect();
        median(&times)
    }

    /// Adds the time of its last run, and drops the oldest over [`TEST_TIMES_KEPT`], of
    /// whichever kind it is.
    fn add(&mut self, took: Took) {
        let is_within = matches!(took, Took::Within(_));
        let of_within = self.order.iter().filter(|within| **within).count();
        let of_itself = self.order.len() - of_within;
        if (of_itself, of_within) != (self.millis.len(), self.within.len()) {
            // Without a kept order, the other kind's times count as the older ones.
            let (same, others) = if is_within {
                (self.within.len(), self.millis.len())
            } else {
                (self.millis.len(), self.within.len())
            };
            self.order = vec![!is_within; others];
            self.order.resize(others + same, is_within);
        }
        match took {
            Took::Itself(millis) => self.millis.push(millis),
            Took::Within(millis) => self.within.push(millis),
        }
        self.order.push(is_within);
        let over = self.order.len().saturating_sub(TEST_TIMES_KEPT);
        for within in self.order.drain(..over) {
            if within {
                self.within.remove(0);
            } else {
                self.millis.remove(0);
            }
        }
        if self.millis.is_empty() || self.within.is_empty() {
            self.order.clear();
        }
    }
}

/// One run of a check that runs tests, such as `changed`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CheckTime {
    pub check: String,
    pub at_ms: u64,
    /// How long its binaries ran on the clock, without their build or the wait for a slot.
    pub millis: u64,
    /// The binaries it ran, as [`TestTimes::binaries`] names them.
    pub binaries: Vec<String>,
    /// The check's time limit stopped it: they take at least `millis`.
    pub at_least: bool,
    /// One of its tests failed, so it can have ended sooner than its tests take.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
    /// The tests check changed selected for it, as one hash of their targets and names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection: Option<String>,
    /// The binary that ran longest in it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub longest: Option<String>,
}

impl CheckTime {
    /// Whether it says how long its tests take, or that they take longer: not a run that ended
    /// with a failed test, which can have failed at once.
    pub(crate) fn tells_time(&self) -> bool {
        self.at_least || !self.failed
    }
}

/// What the output of a check's run said of how long its tests took.
#[derive(Debug, Default)]
pub(crate) struct TestRun {
    /// None when the output doesn't say reliably which binaries ran.
    pub(crate) check: Option<CheckTime>,
    pub(crate) binaries: Vec<BinaryRun>,
}

/// What the output of a check's run said of one of its binaries.
#[derive(Debug, Default)]
pub(crate) struct BinaryRun {
    pub(crate) name: String,
    pub(crate) time: Option<BinaryTime>,
    /// The output named every test it has, so one not named no longer exists.
    pub(crate) all_named: bool,
    /// The tests named, with what each took: none for one ignored, failed or stopped by its
    /// runner.
    pub(crate) tests: BTreeMap<String, Option<Took>>,
}

/// What a run says of a test's time (see [`TestTime`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Took {
    Itself(u64),
    Within(u64),
}

impl TestTimes {
    fn path(home: &Path, folder: &str) -> PathBuf {
        let name = crate::evidence::sha256_hex(folder.as_bytes());
        home.join("check-slots")
            .join("test-times")
            .join(format!("{name}.json"))
    }

    /// The times kept in the Proofkin home `home` for `folder` (see
    /// [`crate::changed_tests::times_folder`]): none for a folder with no recorded run, or
    /// whose file can't be read.
    pub fn load(home: &Path, folder: &str) -> Self {
        let path = Self::path(home, folder);
        let read = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(anyhow::Error::from),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(e) => Err(e.into()),
        };
        read.unwrap_or_else(|e| {
            eprintln!("ignoring the test times at {}: {e:#}", path.display());
            Self::default()
        })
    }

    /// Adds `run` to the times kept in `home` for `folder`, and drops the binaries that no
    /// longer exist, as `exists` says of their root files.
    pub(crate) fn record(
        home: &Path,
        folder: &str,
        run: TestRun,
        exists: impl Fn(&str) -> bool,
    ) -> Result<()> {
        let path = Self::path(home, folder);
        let _lock = crate::store::FileLock::acquire(&path)?;
        let mut times = Self::load(home, folder);
        times.add(run);
        times.binaries.retain(|name, _| exists(name));
        times.bound();
        crate::store::write_atomic(&path, &serde_json::to_vec(&times)?)
            .with_context(|| format!("writing {}", path.display()))?;
        keep_newest(&path, FOLDERS_KEPT);
        Ok(())
    }

    fn add(&mut self, run: TestRun) {
        let at_ms = now_ms();
        for ran in run.binaries {
            let binary = self.binaries.entry(ran.name).or_default();
            binary.at_ms = at_ms;
            if ran.all_named {
                binary.tests.retain(|name, _| ran.tests.contains_key(name));
            }
            if let Some(time) = ran.time {
                let time = BinaryTime { at_ms, ..time };
                push_last(&mut binary.runs, time, BINARY_RUNS_KEPT);
            }
            for (name, took) in ran.tests {
                let Some(took) = took.filter(|_| name.len() <= NAME_KEPT) else {
                    continue;
                };
                let test = binary.tests.entry(name).or_default();
                test.at_ms = at_ms;
                test.add(took);
            }
        }
        if let Some(check) = run.check {
            let check = CheckTime { at_ms, ..check };
            push_last(&mut self.runs, check, CHECK_RUNS_KEPT);
        }
    }

    /// Drops the binaries and the tests over the limits, those that ran longest ago first.
    fn bound(&mut self) {
        let over = self.binaries.len().saturating_sub(BINARIES_KEPT);
        if over > 0 {
            let mut oldest: Vec<(u64, String)> = self
                .binaries
                .iter()
                .map(|(name, binary)| (binary.at_ms, name.clone()))
                .collect();
            oldest.sort_unstable();
            for (_, name) in &oldest[..over] {
                self.binaries.remove(name);
            }
        }
        let tests: usize = self.binaries.values().map(|b| b.tests.len()).sum();
        let over = tests.saturating_sub(TESTS_KEPT);
        if over > 0 {
            let mut oldest: Vec<(u64, String, String)> = Vec::with_capacity(tests);
            for (binary, times) in &self.binaries {
                let tests = times.tests.iter();
                oldest.extend(tests.map(|(name, t)| (t.at_ms, binary.clone(), name.clone())));
            }
            oldest.sort_unstable();
            for (_, binary, name) in &oldest[..over] {
                if let Some(binary) = self.binaries.get_mut(binary) {
                    binary.tests.remove(name);
                }
            }
        }
    }
}

/// Adds `value` to `values`, which keeps its last `kept`.
fn push_last<T>(values: &mut Vec<T>, value: T, kept: usize) {
    values.push(value);
    drop(values.drain(..values.len().saturating_sub(kept)));
}

/// Removes the oldest `.json` files of the folder of `written` over `kept`, never `written`.
fn keep_newest(written: &Path, kept: usize) {
    let Some(entries) = written.parent().and_then(|dir| std::fs::read_dir(dir).ok()) else {
        return;
    };
    let mut others: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path != written && path.extension().is_some_and(|e| e == "json"))
        .filter_map(|path| Some((path.metadata().ok()?.modified().ok()?, path)))
        .collect();
    others.sort_unstable();
    let over = (others.len() + 1).saturating_sub(kept);
    for (_, path) in others.into_iter().take(over) {
        let _ = std::fs::remove_file(path);
    }
}

/// Run records built for tests.
#[cfg(test)]
pub(crate) mod testing {
    use crate::evidence::{CheckResult, Evidence, EvidenceKind};
    use crate::plan::{Plan, StepState};
    use crate::runs::{RunRecord, StepRecord};

    use super::{BinaryRun, TestRun, TestTimes, Took};

    /// A run in which each of `tests`, as (binary, name, milliseconds), took that long itself.
    pub(crate) fn tests_took(tests: &[(&str, &str, u64)]) -> TestRun {
        let mut run = TestRun::default();
        for (binary, name, millis) in tests {
            let at = match run.binaries.iter().position(|b| b.name == *binary) {
                Some(at) => at,
                None => {
                    run.binaries.push(BinaryRun {
                        name: (*binary).to_owned(),
                        ..BinaryRun::default()
                    });
                    run.binaries.len() - 1
                }
            };
            let took = Some(Took::Itself(*millis));
            run.binaries[at].tests.insert((*name).to_owned(), took);
        }
        run
    }

    /// The times of a folder that ran only `tests` ([`tests_took`]).
    pub(crate) fn test_times(tests: &[(&str, &str, u64)]) -> TestTimes {
        let mut times = TestTimes::default();
        times.add(tests_took(tests));
        times
    }

    /// A step `peer` ran in `folder`, finished at `at` (Unix seconds), with `checks` as
    /// (name, seconds, exit code; None: it timed out), in evidence it signed: done if they
    /// all passed, failed otherwise.
    pub(crate) fn step(
        peer: &str,
        folder: &str,
        at: u64,
        checks: &[(&str, u64, Option<i32>)],
    ) -> StepRecord {
        let names: Vec<&str> = checks.iter().map(|(name, ..)| *name).collect();
        let text = format!("s #dev:{folder} verify={} do it", names.join(","));
        let step = Plan::parse(&text).unwrap().steps.remove(0);
        let key = iroh::SecretKey::generate().public();
        let mut evidence = Evidence::new(EvidenceKind::Task, peer, key, key, 1);
        evidence.share = Some(folder.to_owned());
        evidence.finished_unix = at;
        evidence.signature = key.to_string();
        evidence.checks = checks
            .iter()
            .map(|&(name, secs, exit_code)| CheckResult {
                name: name.to_owned(),
                command: format!("run {name}"),
                exit_code,
                passed: exit_code == Some(0),
                fails_without_change: false,
                timed_out_to_ci: false,
                toolchain: None,
                millis: secs * 1000,
                output: String::new(),
                cost: None,
            })
            .collect();
        let state = if evidence.checks.iter().all(|c| c.passed) {
            StepState::Done {
                peer: peer.to_owned(),
                output: "done".into(),
                evidence: Some(evidence),
                verified: true,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            }
        } else {
            StepState::Failed {
                peer: Some(peer.to_owned()),
                error: "a check failed".into(),
                evidence: Some(evidence),
                verified: true,
                model: None,
                note: None,
                machine_stop: None,
                judged: None,
            }
        };
        StepRecord {
            step,
            state,
            cut_work: None,
            kept_work: None,
        }
    }

    /// A pull request step `peer` followed in `folder`, finished at `at`, whose merged
    /// head's CI `jobs` passed, as (name, seconds), in evidence it signed.
    pub(crate) fn merged(peer: &str, folder: &str, at: u64, jobs: &[(&str, u64)]) -> StepRecord {
        let mut record = step(peer, folder, at, &[("build", 1, Some(0))]);
        if let StepState::Done {
            evidence: Some(evidence),
            ..
        } = &mut record.state
        {
            evidence.checks.clear();
            evidence.pull_request = Some(crate::pulls::MergedPullRequest {
                number: 1,
                head: "abc".into(),
                checks: jobs
                    .iter()
                    .map(|&(name, secs)| crate::pulls::PullRequestCheck {
                        name: name.to_owned(),
                        required: false,
                        result: "SUCCESS".into(),
                        millis: Some(secs * 1000),
                    })
                    .collect(),
            });
        }
        record
    }

    /// `record` with what its check `name` took, as measured: `peak_memory` bytes at its peak
    /// and `cpu_millis` of processor time.
    pub(crate) fn costed(
        mut record: StepRecord,
        name: &str,
        peak_memory: u64,
        cpu_millis: u64,
    ) -> StepRecord {
        if let StepState::Done {
            evidence: Some(evidence),
            ..
        }
        | StepState::Failed {
            evidence: Some(evidence),
            ..
        } = &mut record.state
        {
            for check in evidence.checks.iter_mut().filter(|c| c.name == name) {
                check.cost = Some(crate::evidence::CheckCost {
                    peak_memory: Some(peak_memory),
                    cpu_millis: Some(cpu_millis),
                });
            }
        }
        record
    }

    /// A run of `steps`.
    pub(crate) fn run(steps: Vec<StepRecord>) -> RunRecord {
        let text = "s @x do it";
        let plan = Plan::parse(text).unwrap();
        let mut run = RunRecord::new("boss", "boss-id", text, &plan, &Default::default(), 0);
        run.steps = steps;
        run
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{run, step};
    use super::*;
    use crate::plan::Plan;

    /// A run of `check` that ran `binary` for `millis`, naming `tests`, each done within 5 ms.
    fn tests_run(check: &str, binary: &str, millis: u64, whole: bool, tests: &[&str]) -> TestRun {
        TestRun {
            check: Some(CheckTime {
                check: check.to_owned(),
                millis,
                binaries: vec![binary.to_owned()],
                ..CheckTime::default()
            }),
            binaries: vec![BinaryRun {
                name: binary.to_owned(),
                time: Some(BinaryTime {
                    millis,
                    tests: tests.len(),
                    whole,
                    ..BinaryTime::default()
                }),
                all_named: whole,
                tests: tests
                    .iter()
                    .map(|name| ((*name).to_owned(), Some(Took::Within(5))))
                    .collect(),
            }],
        }
    }

    fn test_names(times: &TestTimes, binary: &str) -> Vec<String> {
        times.binaries[binary].tests.keys().cloned().collect()
    }

    /// Issue #4668: a worker that restarts still has the times of its tests, by folder, with
    /// each run of `changed` and the binaries it ran. A file it can't read counts as none,
    /// and the next run is recorded.
    #[test]
    fn test_times_are_kept_across_a_restart_and_an_unreadable_file_counts_as_none() {
        let home = tempfile::tempdir().unwrap();
        let record = |folder: &str, millis| {
            let run = tests_run("changed", "src/lib.rs", millis, false, &["tests::a"]);
            TestTimes::record(home.path(), folder, run, |_| true).unwrap();
        };
        record("one", 40);
        record("one", 60);
        record("two", 7);

        // Nothing is kept in memory: each load reads what a new process would.
        let one = TestTimes::load(home.path(), "one");
        let millis = |times: &TestTimes| -> Vec<u64> {
            let runs = &times.binaries["src/lib.rs"].runs;
            runs.iter().map(|run| run.millis).collect()
        };
        assert_eq!(millis(&one), [40, 60]);
        assert_eq!(one.binaries["src/lib.rs"].tests["tests::a"].within, [5, 5]);
        assert_eq!(one.runs.len(), 2);
        assert_eq!(one.runs[1].check, "changed");
        assert_eq!(one.runs[1].millis, 60);
        assert_eq!(one.runs[1].binaries, ["src/lib.rs"]);
        assert_eq!(millis(&TestTimes::load(home.path(), "two")), [7]);

        std::fs::write(TestTimes::path(home.path(), "one"), "{\"binaries\": 3").unwrap();
        assert_eq!(TestTimes::load(home.path(), "one"), TestTimes::default());
        record("one", 80);
        assert_eq!(millis(&TestTimes::load(home.path(), "one")), [80]);
    }

    /// Issue #4668: a test's newer times count whichever runner said them, so one that has
    /// become slow isn't held to what it once took.
    #[test]
    fn a_tests_newer_times_replace_its_older_ones_from_the_other_runner() {
        let mut times = TestTimes::default();
        let mut typical = |took: Took| {
            times.add(TestRun {
                check: None,
                binaries: vec![BinaryRun {
                    name: "src/lib.rs".to_owned(),
                    tests: BTreeMap::from([("a".to_owned(), Some(took))]),
                    ..BinaryRun::default()
                }],
            });
            let test = &times.binaries["src/lib.rs"].tests["a"];
            assert!(test.millis.len() + test.within.len() <= TEST_TIMES_KEPT);
            test.typical_millis().unwrap()
        };
        for _ in 0..TEST_TIMES_KEPT {
            assert_eq!(typical(Took::Itself(1_000)), 1_000);
        }
        // One slow run can be the machine's; a second one is the test's.
        assert_eq!(typical(Took::Within(720_000)), 1_000);
        assert_eq!(typical(Took::Within(720_000)), 720_000);
        assert_eq!(typical(Took::Within(720_000)), 720_000);
        assert_eq!(typical(Took::Itself(2_000)), 720_000);
        assert_eq!(typical(Took::Itself(2_000)), 2_000);

        // Interleaved, the oldest goes, not the oldest of the other runner's.
        let mut test = TestTime::default();
        test.add(Took::Itself(1_000));
        test.add(Took::Within(720_000));
        test.add(Took::Within(720_000));
        // The order is still known after a restart.
        let kept = serde_json::to_string(&test).unwrap();
        let mut test: TestTime = serde_json::from_str(&kept).unwrap();
        test.add(Took::Itself(2_000));
        assert_eq!(test.millis, [2_000]);
        assert_eq!(test.within, [720_000, 720_000]);
        assert_eq!(test.typical_millis(), Some(720_000));

        // A file from before the order was kept is still read: the other runner's go first.
        let old = r#"{"at_ms":1,"millis":[1000],"within":[720000,720000]}"#;
        let mut test: TestTime = serde_json::from_str(old).unwrap();
        test.add(Took::Within(3_000));
        assert!(test.millis.is_empty());
        assert_eq!(test.within, [720_000, 720_000, 3_000]);
    }

    /// Issue #4668: the times kept are bounded: the last runs of each binary, test and check,
    /// the binaries and tests that ran last, and the folders that ran tests last.
    #[test]
    fn test_times_keep_only_the_last_runs_binaries_tests_and_folders() {
        let mut times = TestTimes::default();
        for millis in 0..100 {
            times.add(tests_run("changed", "src/lib.rs", millis, false, &["a"]));
        }
        times.bound();
        let lib = &times.binaries["src/lib.rs"];
        assert_eq!(lib.runs.len(), BINARY_RUNS_KEPT);
        assert_eq!(lib.runs.last().unwrap().millis, 99);
        assert_eq!(lib.tests["a"].within.len(), TEST_TIMES_KEPT);
        assert_eq!(times.runs.len(), CHECK_RUNS_KEPT);
        assert_eq!(times.runs.last().unwrap().millis, 99);

        let long = "n".repeat(NAME_KEPT + 1);
        times.add(tests_run("changed", "src/lib.rs", 1, false, &[&long]));
        assert_eq!(test_names(&times, "src/lib.rs"), ["a"]);

        // What ran longest ago goes first.
        let test = |at_ms| TestTime {
            at_ms,
            ..TestTime::default()
        };
        let lib = times.binaries.get_mut("src/lib.rs").unwrap();
        lib.tests = (0..TESTS_KEPT as u64 + 2)
            .map(|at| (format!("t{at}"), test(at)))
            .collect();
        times.bound();
        let tests = &times.binaries["src/lib.rs"].tests;
        assert_eq!(tests.len(), TESTS_KEPT);
        assert!(!tests.contains_key("t0") && !tests.contains_key("t1") && tests.contains_key("t2"));
        times.binaries = (0..BINARIES_KEPT as u64 + 1)
            .map(|at_ms| {
                let binary = BinaryTimes {
                    at_ms,
                    ..BinaryTimes::default()
                };
                (format!("tests/{at_ms}.rs"), binary)
            })
            .collect();
        times.bound();
        assert_eq!(times.binaries.len(), BINARIES_KEPT);
        assert!(!times.binaries.contains_key("tests/0.rs"));

        let home = tempfile::tempdir().unwrap();
        for folder in 0..FOLDERS_KEPT + 3 {
            let run = tests_run("test", "src/lib.rs", 1, true, &["a"]);
            TestTimes::record(home.path(), &folder.to_string(), run, |_| true).unwrap();
        }
        let last = (FOLDERS_KEPT + 2).to_string();
        let path = TestTimes::path(home.path(), &last);
        assert!(path.is_file());
        let kept = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(kept, FOLDERS_KEPT);
    }

    /// Issue #4668: a whole run of a binary drops the tests it no longer has, though not an
    /// ignored one; a run of some of its tests drops none; and a binary whose file is gone is
    /// dropped.
    #[test]
    fn a_whole_run_drops_the_tests_that_are_gone_and_a_partial_run_drops_none() {
        let home = tempfile::tempdir().unwrap();
        let record = |run, exists: &dyn Fn(&str) -> bool| {
            TestTimes::record(home.path(), "app", run, exists).unwrap();
            TestTimes::load(home.path(), "app")
        };
        let all = |_: &str| true;
        record(tests_run("test", "tests/ui.rs", 9, true, &["x"]), &all);
        record(
            tests_run("test", "src/lib.rs", 90, true, &["a", "b", "c"]),
            &all,
        );

        let partial = record(tests_run("changed", "src/lib.rs", 3, false, &["b"]), &all);
        assert_eq!(test_names(&partial, "src/lib.rs"), ["a", "b", "c"]);
        assert_eq!(test_names(&partial, "tests/ui.rs"), ["x"]);
        let whole: Vec<bool> = partial.binaries["src/lib.rs"]
            .runs
            .iter()
            .map(|run| run.whole)
            .collect();
        assert_eq!(whole, [true, false]);

        let mut run = tests_run("test", "src/lib.rs", 80, true, &["b"]);
        run.binaries[0].tests.insert("c".to_owned(), None);
        let after = record(run, &|name| name != "tests/ui.rs");
        assert_eq!(test_names(&after, "src/lib.rs"), ["b", "c"]);
        assert!(!after.binaries.contains_key("tests/ui.rs"));
    }

    /// Issue #4668: a Proofkin home an earlier release wrote, with its checks' durations and no
    /// test times, still loads, and recording test times leaves those durations as they were,
    /// for that release to read. Test times without a field, or with one this release doesn't
    /// know, load too.
    #[tokio::test]
    async fn an_earlier_releases_history_still_loads_beside_the_test_times() {
        let home = tempfile::tempdir().unwrap();
        let slots = crate::check_slots::CheckSlots {
            home: home.path().to_owned(),
            ..crate::check_slots::CheckSlots::for_user().unwrap()
        };
        let dir = home.path().join("check-slots");
        std::fs::create_dir_all(&dir).unwrap();
        let id = crate::evidence::sha256_hex(b"cargo test");
        let older = format!("{{\"test:{id}\":[{{\"millis\":1234,\"finished\":true}}]}}");
        std::fs::write(dir.join("durations.json"), &older).unwrap();
        let typical = || slots.history("test", "cargo test").typical_millis();
        assert_eq!(typical(), Some(1234));
        assert_eq!(TestTimes::load(home.path(), "app"), TestTimes::default());

        let run = tests_run("test", "src/lib.rs", 5, true, &["a"]);
        TestTimes::record(home.path(), "app", run, |_| true).unwrap();
        assert_eq!(typical(), Some(1234));
        let kept = std::fs::read_to_string(dir.join("durations.json")).unwrap();
        assert_eq!(kept, older);

        std::fs::write(
            TestTimes::path(home.path(), "app"),
            r#"{"binaries":{"src/lib.rs":{"runs":[{"millis":7}],"new":1}},"later":[]}"#,
        )
        .unwrap();
        let times = TestTimes::load(home.path(), "app");
        assert_eq!(times.binaries["src/lib.rs"].runs[0].millis, 7);
        assert!(times.runs.is_empty());
    }

    const HOUR: u64 = 3600;

    fn verify(text: &str) -> Step {
        Plan::parse(&format!("s #dev:app verify={text} do it"))
            .unwrap()
            .steps
            .remove(0)
    }

    /// Issue #1112: what a check typically costs a member in a folder is, over its last five
    /// passing runs, the median time, and the medians of the peak memory and processor time
    /// of those that measured them. Failed runs, older runs, other members' and other
    /// folders' don't count, and a check never measured has its time only.
    #[test]
    fn typical_costs_are_the_median_of_the_last_five_passing_runs_by_member_and_folder() {
        const GIB: u64 = 1 << 30;
        let now = crate::runs::unix_now();
        let measured = |mut record: crate::runs::StepRecord, gib: Option<u64>, cpu_secs: u64| {
            if let StepState::Done {
                evidence: Some(evidence),
                ..
            }
            | StepState::Failed {
                evidence: Some(evidence),
                ..
            } = &mut record.state
            {
                let claims = evidence.checks.iter_mut().find(|c| c.name == "claims");
                claims.unwrap().cost = gib.map(|gib| crate::evidence::CheckCost {
                    peak_memory: Some(gib * GIB),
                    cpu_millis: Some(cpu_secs * 1000),
                });
            }
            record
        };
        let claims = |at: u64, secs: u64, gib: Option<u64>, cpu_secs: u64| {
            let checks = [("claims", secs, Some(0)), ("lint", 2, Some(0))];
            measured(step("w1", "app", at, &checks), gib, cpu_secs)
        };
        let failed = step("w1", "app", now - HOUR, &[("claims", 999, Some(1))]);
        let steps = vec![
            measured(failed, Some(60), 9000),
            claims(now - HOUR * 2, 800, Some(12), 2400),
            claims(now - HOUR * 3, 820, Some(10), 2000),
            claims(now - HOUR * 4, 790, None, 0),
            claims(now - HOUR * 5, 810, Some(14), 2600),
            claims(now - HOUR * 6, 805, Some(11), 2200),
            claims(now - HOUR * 7, 10, Some(1), 10),
            step("w1", "docs", now - HOUR, &[("claims", 30, Some(0))]),
            step("w2", "app", now - HOUR, &[("claims", 60, Some(0))]),
        ];
        let history = CheckHistory::of_runs(&[run(steps)], now);
        let cost = |folder: &str, check: &str, secs: u64| TypicalCost {
            folder: folder.into(),
            check: check.into(),
            millis: secs * 1000,
            peak_memory: None,
            cpu_millis: None,
        };
        assert_eq!(
            history.costs("w1"),
            [
                TypicalCost {
                    peak_memory: Some(GIB * 23 / 2),
                    cpu_millis: Some(2_300_000),
                    ..cost("app", "claims", 805)
                },
                cost("app", "lint", 2),
                cost("docs", "claims", 30),
            ]
        );
        assert_eq!(history.costs("w2"), [cost("app", "claims", 60)]);
        assert!(history.costs("w3").is_empty());
    }

    /// A member's typical time for a step's checks is the median, over its last five steps
    /// where they all ran and passed in the step's folder, of the time they took in all; the
    /// summary says each check's by folder, and which last timed out, in words.
    #[test]
    fn typical_times_are_the_median_of_the_last_five_passing_runs() {
        let now = crate::runs::unix_now();
        let both = |secs: u64| [("test", secs, Some(0)), ("lint", 3, Some(0))];
        // Newest first: a failed run, five passing ones, then an older, slow one.
        let mut steps = vec![step("w1", "app", now - HOUR, &[("test", 5, Some(1))])];
        for (i, secs) in [50, 10, 40, 20, 30].into_iter().enumerate() {
            steps.push(step("w1", "app", now - HOUR * (2 + i as u64), &both(secs)));
        }
        steps.extend([
            step("w1", "app", now - HOUR * 9, &[("test", 1000, Some(0))]),
            step("w1", "web", now - HOUR, &[("lint", 1, Some(0))]),
            step("w2", "app", now - HOUR, &[("test", 240, Some(0))]),
            step("w2", "app", now - HOUR * 2, &[("test", 360, Some(0))]),
            // w3's last test run timed out, after one that passed.
            step("w3", "app", now - HOUR, &[("test", 1800, None)]),
            step("w3", "app", now - HOUR * 2, &[("test", 540, Some(0))]),
            step("w4", "app", now - HOUR, &[("test", 1800, None)]),
        ]);
        let history = CheckHistory::of_runs(&[run(steps)], now);

        assert_eq!(history.typical("w1", &verify("test")), Some(30_000));
        assert_eq!(history.typical("w1", &verify("test,lint")), Some(33_000));
        assert_eq!(
            history.typical("w2", &verify("test")),
            Some(300_000),
            "even: the mean of the middle two"
        );
        assert_eq!(history.typical("w1", &verify("fmt")), None, "never ran");
        assert_eq!(history.typical("w5", &verify("test")), None);
        assert_eq!(history.typical("w3", &verify("test")), Some(540_000));
        assert_eq!(history.timed_out("w3", &verify("lint,test")), ["test"]);
        assert!(
            history.timed_out("w1", &verify("test")).is_empty(),
            "its last one failed"
        );
        assert_eq!(
            history.summary("w1").as_deref(),
            Some("in app: lint 3.0 s, test 30 s; in web: lint 1.0 s")
        );
        assert_eq!(
            history.summary("w3").as_deref(),
            Some("in app: test 9 min (last run timed out)")
        );
        assert_eq!(
            history.summary("w4").as_deref(),
            Some("in app: test (last run timed out)")
        );
        assert_eq!(history.summary("w5"), None);

        let spans = [
            (3_140, "3.1 s"),
            (12_400, "12 s"),
            (59_600, "1 min"),
            (245_000, "4 min 5 s"),
            (600_000, "10 min"),
            (720_000, "12 min"),
            (3_600_000, "1 h"),
            (3_900_000, "1 h 5 min"),
        ];
        for (ms, words) in spans {
            assert_eq!(span(ms), words);
        }
        let checked = verify("lint,test");
        assert_eq!(
            sooner_text(&checked, 730_000, "w1", Some(740_000)),
            "its lint and test checks take 12 min 10 s, w1's 12 min 20 s"
        );
        assert_eq!(
            sooner_text(&checked, 3_000, "w1", None),
            "its lint and test checks take 3.0 s, and w1 has no recent passing run of them"
        );
        assert_eq!(
            timed_out_text("w1", &["lint", "test"]),
            "w1's last lint and test checks timed out"
        );
    }

    /// The history reads the runs saved in the runs folder once, and again only those whose
    /// record changed (one that doesn't parse counts for nothing); a resumed run's reused
    /// steps count once, a removed run no more, and the run going on counts too.
    #[test]
    fn the_history_reads_saved_runs_again_only_when_they_change() {
        let dir = tempfile::tempdir().unwrap();
        let now = crate::runs::unix_now();
        let first = step("w1", "app", now - HOUR * 3, &[("test", 10, Some(0))]);
        let mut earlier = run(vec![first.clone()]);
        earlier.id = "run-1".into();
        earlier.save(dir.path()).unwrap();
        std::fs::create_dir(dir.path().join("run-2")).unwrap();
        std::fs::write(dir.path().join("run-2").join("run.json"), "{ not a run").unwrap();
        let mut history = CheckHistory::load(dir.path(), now);
        let test = verify("test");
        assert_eq!(history.typical("w1", &test), Some(10_000));

        // run-3 resumes run-1: its step from there is the same one.
        let second = step("w1", "app", now - HOUR * 2, &[("test", 20, Some(0))]);
        let mut resumed = run(vec![first, second]);
        resumed.id = "run-3".into();
        resumed.save(dir.path()).unwrap();
        history.refresh(dir.path(), now);
        assert_eq!(
            history.typical("w1", &test),
            Some(15_000),
            "10 s and 20 s, once each"
        );

        let latest = step("w1", "app", now - HOUR, &[("test", 60, Some(0))]);
        let mut fixed = run(vec![latest]);
        fixed.id = "run-2".into();
        fixed.save(dir.path()).unwrap();
        history.refresh(dir.path(), now);
        assert_eq!(
            history.typical("w1", &test),
            Some(20_000),
            "run-2 is read again"
        );

        std::fs::remove_dir_all(dir.path().join("run-1")).unwrap();
        std::fs::remove_dir_all(dir.path().join("run-3")).unwrap();
        history.refresh(dir.path(), now);
        assert_eq!(history.typical("w1", &test), Some(60_000));

        // The run going on: w1's test just timed out.
        let ongoing = step("w1", "app", now, &[("test", 1800, None)]);
        let states = BTreeMap::from([(ongoing.step.id.clone(), ongoing.state.clone())]);
        history.with_run(&[ongoing.step], &states);
        assert_eq!(history.timed_out("w1", &test), ["test"]);
        assert_eq!(history.typical("w1", &test), Some(60_000));
    }

    /// Issue #1049: `local` runs a check its folder's pull request CI also runs on the
    /// worker, `ci` leaves it to that CI, and `auto` puts it where it typically finished
    /// faster: the worker's passing runs of it against the CI job named like it (else the
    /// longest job) on merged pull requests of that folder, CI while either is unknown.
    #[test]
    fn auto_puts_a_check_where_its_recorded_times_say_it_finished_faster() {
        use super::testing::merged;
        let now = crate::runs::unix_now();
        let steps = vec![
            step(
                "slow",
                "app",
                now - HOUR,
                &[("claims", 1200, Some(0)), ("fmt", 60, Some(0))],
            ),
            step("slow", "app", now - HOUR * 2, &[("claims", 1300, Some(0))]),
            step(
                "quick",
                "app",
                now - HOUR,
                &[("claims", 300, Some(0)), ("fmt", 10, Some(0))],
            ),
            // A failed run isn't a time.
            step("failing", "app", now - HOUR, &[("claims", 5, Some(1))]),
            step("slow", "web", now - HOUR, &[("claims", 100, Some(0))]),
            merged(
                "pr",
                "app",
                now - HOUR,
                &[("CI / test", 600), ("CI / fmt", 30)],
            ),
            merged(
                "pr",
                "app",
                now - HOUR * 2,
                &[("CI / test", 700), ("CI / fmt", 30)],
            ),
        ];
        let history = CheckHistory::of_runs(&[run(steps)], now);
        let at = |mode, peer, folder, name| history.place(mode, peer, folder, name);

        assert_eq!(
            history.ci_typical("app", "claims"),
            Some(650_000),
            "the longest job"
        );
        assert_eq!(
            history.ci_typical("app", "fmt"),
            Some(30_000),
            "the job named like it"
        );
        assert_eq!(history.ci_typical("web", "claims"), None);
        for (peer, folder) in [("slow", "app"), ("quick", "app"), ("new", "web")] {
            assert_eq!(
                at(PlanChecks::Local, peer, folder, "claims").0,
                Place::Worker
            );
            assert_eq!(at(PlanChecks::Ci, peer, folder, "claims").0, Place::Ci);
        }
        assert_eq!(
            at(PlanChecks::Auto, "slow", "app", "claims"),
            (Place::Ci, Some(1_250_000), Some(650_000)),
            "CI is faster"
        );
        assert_eq!(
            at(PlanChecks::Auto, "quick", "app", "claims"),
            (Place::Worker, Some(300_000), Some(650_000)),
            "the worker is faster"
        );
        assert_eq!(at(PlanChecks::Auto, "slow", "app", "fmt").0, Place::Ci);
        assert_eq!(at(PlanChecks::Auto, "quick", "app", "fmt").0, Place::Worker);
        assert_eq!(
            at(PlanChecks::Auto, "failing", "app", "claims"),
            (Place::Ci, None, Some(650_000)),
            "no passing run on the worker"
        );
        assert_eq!(
            at(PlanChecks::Auto, "slow", "web", "claims"),
            (Place::Ci, Some(100_000), None),
            "no CI time"
        );
        assert_eq!(
            place(PlanChecks::Auto, Some(5), Some(5)),
            Place::Ci,
            "a tie"
        );
    }

    const MIN: u64 = 60_000;

    /// A history where w1's claims check usually takes 14 min in app.
    fn claims_history() -> CheckHistory {
        let now = crate::runs::unix_now();
        let steps = [12, 14, 15]
            .into_iter()
            .enumerate()
            .map(|(i, mins)| {
                let at = now - HOUR * (1 + i as u64);
                step("w1", "app", at, &[("claims", mins * 60, Some(0))])
            })
            .collect();
        CheckHistory::of_runs(&[run(steps)], now)
    }

    fn checking(text: &str) -> Progress {
        Progress::new(crate::protocol::Phase::Checking, text)
    }

    /// A step's progress has gone on since the boss first got its text: the same text again
    /// (a reconnect, the model's activity) keeps that time, a new text starts it again.
    #[test]
    fn a_progress_line_times_its_text_from_when_it_last_changed() {
        let history = CheckHistory::default();
        let step = verify("claims");
        let mut first = checking("running check claims (3 of 3)");
        history.time(&mut first, None, "w1", &step, 1_000);
        assert_eq!(first.since_ms, Some(1_000));
        let mut same = checking("running check claims (3 of 3)");
        history.time(&mut same, Some(&first), "w1", &step, 9 * MIN);
        assert_eq!(
            same.since_ms,
            Some(1_000),
            "the same text: still since then"
        );
        let mut next = checking("checking whether claims fails without the change");
        history.time(&mut next, Some(&same), "w1", &step, 10 * MIN);
        assert_eq!(next.since_ms, Some(10 * MIN), "a new text starts again");
        assert_eq!(
            progress_line(&same, 1_000 + 9 * MIN),
            "running check claims (3 of 3) for 9 min"
        );
    }

    /// The usual time is the member's median for the check the text says runs, in the
    /// step's folder: none for another member, folder or check, or text naming no check.
    #[test]
    fn the_usual_time_is_the_members_history_for_the_running_check() {
        let history = claims_history();
        let usual = |text: &str, peer: &str, step: &Step| {
            let mut progress = checking(text);
            history.time(&mut progress, None, peer, step, 0);
            progress.usual.map(|usual| *usual)
        };
        let text = "lint passed; attempt 2 of 2: running check claims (3 of 3); fmt passed";
        assert_eq!(
            usual(text, "w1", &verify("claims")),
            Some(UsualTime {
                check: "claims".into(),
                peer: "w1".into(),
                millis: 14 * MIN,
                again: false,
            })
        );
        assert_eq!(usual("running check claims", "w2", &verify("claims")), None);
        let web = Plan::parse("s #dev:web verify=claims do it")
            .unwrap()
            .steps
            .remove(0);
        assert_eq!(usual("running check claims", "w1", &web), None);
        assert_eq!(usual("running check fmt", "w1", &verify("fmt")), None);
        assert_eq!(usual("the model is working", "w1", &verify("claims")), None);
        let mut long = checking("running check claims (3 of 3)");
        history.time(&mut long, None, "w1", &verify("claims"), 0);
        assert_eq!(
            progress_line(&long, 9 * MIN),
            "running check claims (3 of 3) for 9 min · usually 14 min on w1"
        );
    }

    /// Past twice its usual time and at least 10 minutes over it, a check's line warns that it
    /// runs longer than usual; not a moment before.
    #[test]
    fn a_check_warns_it_runs_longer_than_usual_at_its_threshold_and_not_before() {
        let history = claims_history();
        let mut progress = checking("running check claims");
        history.time(&mut progress, None, "w1", &verify("claims"), 0);
        assert_eq!(
            progress_time(&progress, 28 * MIN),
            Some((" for 28 min · usually 14 min on w1".into(), false)),
            "twice its usual time is not past it"
        );
        assert_eq!(
            progress_time(&progress, 31 * MIN),
            Some((
                " · longer than usual: 31 min, usually 14 min on w1".into(),
                true
            ))
        );
        assert!(!runs_long(28 * MIN, 14 * MIN));
        assert!(runs_long(28 * MIN + 1, 14 * MIN));
        // A short check must also run 10 minutes over.
        assert!(!runs_long(5 * MIN, 2 * MIN));
        assert!(!runs_long(12 * MIN - 1, 2 * MIN));
        assert!(runs_long(12 * MIN, 2 * MIN));
    }

    /// A check with no history on its member shows only how long it has run, however long.
    #[test]
    fn without_history_only_the_elapsed_time_shows() {
        let mut progress = checking("running check claims");
        CheckHistory::default().time(&mut progress, None, "w1", &verify("claims"), 0);
        assert_eq!(progress.usual, None);
        assert_eq!(
            progress_time(&progress, 300 * MIN),
            Some((" for 5 h".into(), false))
        );
        assert_eq!(progress_time(&checking("running check claims"), 1), None);
    }

    /// Checking whether a check fails without the change runs the whole check again: its line
    /// says the same check's usual time on the member, and warns past it as a check does;
    /// while it waits for a check slot, it says no usual time.
    #[test]
    fn the_fails_without_the_change_phase_uses_the_same_checks_usual_time() {
        let history = claims_history();
        let mut progress = checking("checking whether claims fails without the change");
        history.time(&mut progress, None, "w1", &verify("claims"), 0);
        assert_eq!(
            progress.usual.as_deref(),
            Some(&UsualTime {
                check: "claims".into(),
                peer: "w1".into(),
                millis: 14 * MIN,
                again: true,
            })
        );
        assert_eq!(
            progress_line(&progress, 5 * MIN),
            "checking whether claims fails without the change for 5 min · the whole check \
             again, usually 14 min on w1"
        );
        assert_eq!(
            progress_time(&progress, 40 * MIN),
            Some((
                " · longer than usual: 40 min, the whole check again, usually 14 min on w1".into(),
                true
            ))
        );
        let waits = format!(
            "checking whether claims fails without the change; {}",
            crate::check_slots::waiting_text(2)
        );
        assert_eq!(running_check(&waits), None);
    }
}
