//! Where a boss's plan runs' time and premium requests went (#2267): what `proofkin runs
//! stats` prints and the web UI's `GET /api/runs/stats` answers, read from the runs' ledgers
//! ([`crate::run_ledger`]).
//!
//! Per run ([`RunStats`]): its time split into what it went to, largest first (the plan's
//! waits, slot and hourly-limit waits, member waits, the model, each check by name, the pull
//! request's CI and anything else), its premium requests by step, largest first, its totals,
//! and its bottleneck flags ([`crate::run_bottlenecks`]). Per day (UTC) and per member
//! ([`Counts`]): the tasks the runs placed then and there, those done and cancelled, their
//! premium requests and their model's and checks' time. Each run counts only what it recorded
//! itself: a run that resumes another doesn't count that run's tasks again, and a member's
//! tasks for other bosses are in no ledger of this one. A sign-off isn't a task: its time is
//! the plan's waits.
//!
//! It reads only the ledgers in the boss's runs folder, `runs/<id>/metrics.json`, each in its
//! run's own folder: never through a link, nor at a path a run id or a plan's ID names. A run
//! without a ledger (from before the ledger was kept, or not a plan run) is left out and
//! counted ([`Stats::without_ledger`]); a ledger that is malformed, larger than
//! [`MAX_LEDGER_BYTES`], of more than [`crate::run_ledger::MAX_VALUES`] values or names another
//! run is skipped with a note ([`Stats::skipped`]).
//! Nothing it reads fails it, and with a time to look back to it reads no ledger last written
//! before then, but those its runs' check medians need: the ledgers written in the
//! [`crate::run_bottlenecks::MEDIAN_LOOKBACK_MS`] before the earliest of its runs started,
//! so a run's flags are the same whatever time the stats look back to.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::run_bottlenecks::{CheckTimes, Flag, MEDIAN_LOOKBACK_MS};
use crate::run_ledger::{
    EventKind, Execution, FILE, Part, RunLedger, Split, StepKind, TaskEnd, Usage,
};

/// The largest ledger it reads, and run record it reads a plan's ID from: a larger ledger is
/// skipped with a note.
pub const MAX_LEDGER_BYTES: u64 = crate::run_ledger::MAX_BYTES;
/// How long before the time it looks back to a ledger's file may have been written and still
/// be read: a ledger is written a moment after the time it says it was.
const WRITTEN_SLACK_MS: u64 = 60_000;
/// The longest time it says in words: a malformed ledger's larger figures say no more.
pub(crate) const MAX_SPAN_MS: u64 = u64::MAX / 4;
const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * MINUTE_MS;
const DAY_MS: u64 = 24 * HOUR_MS;

/// How far back the stats look: a duration, as `--since` and the API's `since` take it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Since {
    /// As given, like `7d`.
    pub text: String,
    pub ms: u64,
}

/// The duration `text` gives: a whole number and a unit, m (minutes), h (hours) or d (days),
/// like 7d; refused, saying so, when it is something else or no time at all.
pub fn parse_since(text: &str) -> Result<Since, String> {
    let text = text.trim();
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    let (number, unit) = text.split_at(digits);
    let unit_ms = match unit {
        "m" => Some(MINUTE_MS),
        "h" => Some(HOUR_MS),
        "d" => Some(DAY_MS),
        _ => None,
    };
    unit_ms
        .zip(number.parse::<u64>().ok())
        .and_then(|(unit_ms, n)| n.checked_mul(unit_ms))
        .filter(|ms| *ms > 0)
        .map(|ms| Since {
            text: text.to_owned(),
            ms,
        })
        .ok_or_else(|| {
            format!("a duration is a number and a unit (m, h or d), like 7d, not {text:?}")
        })
}

/// Which runs the stats keep.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Only the runs that went on in this time, up to now (their ledgers were written in it),
    /// and of their tasks those placed in it.
    pub since: Option<Since>,
    /// Only the runs of the plan with this ID (the number on its card in the web UI).
    pub plan: Option<u64>,
}

impl Filter {
    /// The filter the web UI asks for: `since` as `--since` takes it, `plan` a plan's ID. One
    /// given empty asks for nothing.
    pub fn of_query(since: Option<&str>, plan: Option<&str>) -> Result<Self, String> {
        let since = given(since).map(parse_since).transpose()?;
        let plan = given(plan)
            .map(|plan| {
                plan.parse::<u64>()
                    .map_err(|_| format!("plan is a plan's ID, a number like 12, not {plan:?}"))
            })
            .transpose()?;
        Ok(Self { since, plan })
    }
}

fn given(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// What the stats say (see the module's doc), as `proofkin runs stats --json` prints them and
/// `GET /api/runs/stats` answers: each field is always there, `null` when it has no value.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Stats {
    /// How far back they look, as given (`7d`), and since when that is; none: all runs.
    pub since: Option<String>,
    pub since_unix_ms: Option<u64>,
    /// The plan whose runs they keep; none: every plan's.
    pub plan: Option<u64>,
    /// Each run they keep, newest first.
    pub runs: Vec<RunStats>,
    /// Each day (UTC) those runs placed a task on, newest first: a task counts on the day it
    /// was placed.
    pub days: Vec<DayStats>,
    /// Each member those runs placed a task on, the one with the most first.
    pub members: Vec<MemberStats>,
    /// The runs left out for having no ledger.
    pub without_ledger: u64,
    /// The ledgers skipped, each with why, newest run first.
    pub skipped: Vec<Skipped>,
}

/// A ledger skipped, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Skipped {
    pub run: String,
    pub why: String,
}

/// A run's stats.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct RunStats {
    pub run: String,
    /// Its plan's ID in the web UI, the run it resumes, and its issue.
    pub plan: Option<u64>,
    pub resumes: Option<String>,
    pub issue: Option<String>,
    pub started_unix_ms: u64,
    /// When its ledger was last written, and when it finished (none: not yet, or it stopped
    /// before it could say).
    pub updated_unix_ms: u64,
    pub finished_unix_ms: Option<u64>,
    /// Where its time went, largest first: its steps' wall time (steps that ran at once each
    /// count) split into what it went to, each check by name.
    pub time_by_part: Vec<TimePart>,
    /// Where its premium requests went: each step's whose tasks reported some, largest first.
    pub premium_requests_by_step: Vec<StepPremium>,
    pub totals: RunTotals,
    /// Its bottleneck flags, each with its evidence and the plan change it suggests (see
    /// [`crate::run_bottlenecks`]).
    pub bottlenecks: Vec<Flag>,
}

/// A part of a run's time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TimePart {
    /// What it went to, as the ledger names it: `plan_waits`, `slot` (a free slot or the
    /// member's hourly limit), `member`, `model`, `checks`, `ci` or `other`.
    pub part: Part,
    /// For `checks`: the check's name.
    pub check: Option<String>,
    pub ms: u64,
}

/// A step's premium requests in a run.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepPremium {
    pub step: String,
    pub premium_requests: f64,
}

/// What a run took in all.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct RunTotals {
    /// Its steps' wall time added up: steps that ran at once each count.
    pub wall_ms: u64,
    /// Its tasks (each placement of a step on a member), and of them those done and those
    /// cancelled (by the run, a pause or a timeout).
    pub tasks: u64,
    pub done: u64,
    pub cancelled: u64,
    pub attempts: u64,
    pub rounds: u64,
    pub moves: u64,
    pub refusals: u64,
    /// What its tasks' results say they used: none when none said.
    pub premium_requests: Option<f64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
}

/// The tasks of a day or of a member.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Counts {
    pub tasks: u64,
    pub done: u64,
    pub cancelled: u64,
    /// What their results say they used: none when none said.
    pub premium_requests: Option<f64>,
    /// Their model's time, and their checks'.
    pub model_ms: u64,
    pub checks_ms: u64,
}

impl Counts {
    fn of(execution: &Execution) -> Self {
        let cancelled = matches!(
            execution.end,
            Some(TaskEnd::Cancelled | TaskEnd::Paused | TaskEnd::TimedOut)
        );
        Self {
            tasks: 1,
            done: u64::from(execution.end == Some(TaskEnd::Finished)),
            cancelled: u64::from(cancelled),
            premium_requests: execution.usage.as_ref().and_then(|u| u.premium_requests),
            model_ms: execution.split.model_ms,
            checks_ms: execution.split.checks_ms,
        }
    }

    fn add(&mut self, other: &Counts) {
        self.tasks = self.tasks.saturating_add(other.tasks);
        self.done = self.done.saturating_add(other.done);
        self.cancelled = self.cancelled.saturating_add(other.cancelled);
        self.premium_requests = match (self.premium_requests, other.premium_requests) {
            (Some(a), Some(b)) => Some(a + b),
            (a, b) => a.or(b),
        };
        self.model_ms = self.model_ms.saturating_add(other.model_ms);
        self.checks_ms = self.checks_ms.saturating_add(other.checks_ms);
    }
}

/// A day's tasks.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DayStats {
    /// Like `2026-12-12` (UTC).
    pub day: String,
    #[serde(flatten)]
    pub counts: Counts,
}

/// A member's tasks.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MemberStats {
    pub member: String,
    #[serde(flatten)]
    pub counts: Counts,
}

/// The stats of the ledgers in `runs_dir` (the boss's runs folder) that `filter` keeps.
pub fn gather(runs_dir: &Path, filter: &Filter) -> Stats {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    gather_at(runs_dir, filter, now)
}

/// [`gather`], `now_ms` being now.
fn gather_at(runs_dir: &Path, filter: &Filter, now_ms: u64) -> Stats {
    let since_ms = filter
        .since
        .as_ref()
        .map(|since| now_ms.saturating_sub(since.ms));
    let mut stats = Stats {
        since: filter.since.as_ref().map(|since| since.text.clone()),
        since_unix_ms: since_ms,
        plan: filter.plan,
        ..Stats::default()
    };
    let mut days: BTreeMap<String, Counts> = BTreeMap::new();
    let mut members: BTreeMap<String, Counts> = BTreeMap::new();
    // The runs kept, for their flags once every ledger their checks' medians need is read.
    let mut kept: Vec<Box<RunLedger>> = Vec::new();
    let mut times = CheckTimes::default();
    // The run folders whose ledgers were last written before the time looked back to.
    let mut earlier: Vec<(String, PathBuf)> = Vec::new();
    for (id, dir) in run_folders(runs_dir) {
        match ledger_in(&dir, &id, since_ms) {
            Found::Ledger(ledger) => {
                times.add(&ledger);
                let planned = filter.plan.is_none_or(|plan| ledger.plan == Some(plan));
                let lately = since_ms.is_none_or(|at| ledger.updated_unix_ms >= at);
                if planned && lately {
                    stats
                        .runs
                        .push(of_run(&ledger, since_ms, &mut days, &mut members));
                    kept.push(ledger);
                }
            }
            Found::Earlier => earlier.push((id, dir)),
            Found::Missing => {
                if without_ledger(&dir, since_ms, filter.plan) {
                    stats.without_ledger += 1;
                }
            }
            Found::Skipped(why) => stats.skipped.push(Skipped { run: id, why }),
        }
    }
    // The medians of the kept runs' checks look back before the time the stats look back to:
    // to the ledgers written in the look-back before the earliest of them started.
    if let Some(started) = kept.iter().map(|ledger| ledger.started_unix_ms).min() {
        let from = started.saturating_sub(MEDIAN_LOOKBACK_MS);
        for (id, dir) in earlier {
            if let Found::Ledger(ledger) = ledger_in(&dir, &id, Some(from)) {
                times.add(&ledger);
            }
        }
    }
    for (run, ledger) in stats.runs.iter_mut().zip(&kept) {
        run.bottlenecks = crate::run_bottlenecks::flags(ledger, &times);
    }
    stats.runs.sort_by(|a, b| b.run.cmp(&a.run));
    stats.skipped.sort_by(|a, b| b.run.cmp(&a.run));
    stats.days = days
        .into_iter()
        .rev()
        .map(|(day, counts)| DayStats { day, counts })
        .collect();
    stats.members = members
        .into_iter()
        .map(|(member, counts)| MemberStats { member, counts })
        .collect();
    // The most tasks first; a tie in the members' names' order.
    stats
        .members
        .sort_by_key(|member| std::cmp::Reverse(member.counts.tasks));
    stats
}

/// What a run's folder has of a ledger.
enum Found {
    Ledger(Box<RunLedger>),
    /// One last written before the time looked back to: not read.
    Earlier,
    Missing,
    /// One that can't be read, and why.
    Skipped(String),
}

/// The run folders of `runs_dir`, each with its run's id: a run's own folder, by a run's name,
/// never one a link leads to.
fn run_folders(runs_dir: &Path) -> impl Iterator<Item = (String, PathBuf)> {
    let entries = std::fs::read_dir(runs_dir).into_iter().flatten().flatten();
    entries.filter_map(|entry| {
        let id = entry.file_name().to_str()?.to_owned();
        let folder = entry.file_type().is_ok_and(|t| t.is_dir());
        (crate::profile::name_ok(&id) && folder).then(|| (id, entry.path()))
    })
}

/// Run `id`'s ledger in `runs_dir`, read as the stats read one: none when it has none that can
/// be read.
pub(crate) fn ledger_of(runs_dir: &Path, id: &str) -> Option<RunLedger> {
    if !crate::profile::name_ok(id) {
        return None;
    }
    let dir = runs_dir.join(id);
    // Its own folder: never one a link leads to.
    if !std::fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_dir()) {
        return None;
    }
    match ledger_in(&dir, id, None) {
        Found::Ledger(ledger) => Some(*ledger),
        Found::Earlier | Found::Missing | Found::Skipped(_) => None,
    }
}

/// The checks' times of the ledgers in `runs_dir` last written since `from_ms`, read as the
/// stats read them, for the medians of the bottleneck flags: a ledger that can't be read is
/// passed over.
pub(crate) fn check_times(runs_dir: &Path, from_ms: u64) -> CheckTimes {
    let mut times = CheckTimes::default();
    for (id, dir) in run_folders(runs_dir) {
        if let Found::Ledger(ledger) = ledger_in(&dir, &id, Some(from_ms)) {
            times.add(&ledger);
        }
    }
    times
}

/// The ledger in run `id`'s folder `dir`, unless it was last written before `since_ms`.
fn ledger_in(dir: &Path, id: &str, since_ms: Option<u64>) -> Found {
    let path = dir.join(FILE);
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Found::Missing,
        Err(e) => return Found::Skipped(format!("its ledger can't be read: {e}")),
    };
    // Its own file: never one a link leads to, nor a pipe that would hold the read up.
    if !meta.is_file() {
        return Found::Skipped("its ledger isn't a file, so it isn't read".into());
    }
    if let (Some(since), Some(written)) = (since_ms, modified_ms(&meta))
        && written.saturating_add(WRITTEN_SLACK_MS) < since
    {
        return Found::Earlier;
    }
    let bytes = match read_at_most(&path, meta.len()) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            return Found::Skipped(format!(
                "its ledger is larger than the {} MB read",
                MAX_LEDGER_BYTES / (1024 * 1024)
            ));
        }
        Err(e) => return Found::Skipped(format!("its ledger can't be read: {e}")),
    };
    if crate::run_ledger::too_many_values(&bytes) {
        return Found::Skipped(format!(
            "its ledger holds more than the {} values read",
            crate::run_ledger::MAX_VALUES
        ));
    }
    match serde_json::from_slice::<RunLedger>(&bytes) {
        Ok(ledger) if ledger.run == id => Found::Ledger(Box::new(ledger)),
        Ok(_) => Found::Skipped("its ledger names another run".into()),
        Err(e) => Found::Skipped(malformed(&e)),
    }
}

/// Why a ledger doesn't read, saying where in it, never what it says there.
fn malformed(error: &serde_json::Error) -> String {
    use serde_json::error::Category;
    let what = match error.classify() {
        Category::Io => "can't be read",
        Category::Syntax => "isn't valid JSON",
        Category::Eof => "ends before it is complete",
        Category::Data => "isn't a run ledger",
    };
    format!(
        "its ledger {what} (line {}, column {})",
        error.line(),
        error.column()
    )
}

/// The bytes of the file at `path`, `len` long as it was looked at: none when it holds more
/// than [`MAX_LEDGER_BYTES`].
fn read_at_most(path: &Path, len: u64) -> std::io::Result<Option<Vec<u8>>> {
    if len > MAX_LEDGER_BYTES {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_LEDGER_BYTES + 1)
        .read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= MAX_LEDGER_BYTES).then_some(bytes))
}

fn modified_ms(meta: &std::fs::Metadata) -> Option<u64> {
    let since_epoch = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(u64::try_from(since_epoch.as_millis()).unwrap_or(u64::MAX))
}

/// Whether run folder `dir` holds a run without a ledger that the stats would keep: its
/// record (`run.json`) was saved since `since_ms`, and says it ran plan `plan`.
fn without_ledger(dir: &Path, since_ms: Option<u64>, plan: Option<u64>) -> bool {
    #[derive(Deserialize)]
    struct Saved {
        #[serde(default)]
        plan: Option<u64>,
    }
    let path = dir.join("run.json");
    let Ok(meta) = std::fs::symlink_metadata(&path) else {
        return false;
    };
    let saved_before = match (since_ms, modified_ms(&meta)) {
        (Some(since), Some(saved)) => saved < since,
        _ => false,
    };
    if !meta.is_file() || saved_before {
        return false;
    }
    let Some(plan) = plan else { return true };
    read_at_most(&path, meta.len())
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<Saved>(&bytes).ok())
        .is_some_and(|saved| saved.plan == Some(plan))
}

/// Run `ledger`'s stats, from what it recorded itself, adding its tasks placed since
/// `since_ms` to their `days` and `members`.
fn of_run(
    ledger: &RunLedger,
    since_ms: Option<u64>,
    days: &mut BTreeMap<String, Counts>,
    members: &mut BTreeMap<String, Counts>,
) -> RunStats {
    let run = ledger.run.as_str();
    let mut time = Split::default();
    let mut usage = Usage::default();
    let mut totals = RunTotals::default();
    let mut premium_requests_by_step = Vec::new();
    for (id, step) in &ledger.steps {
        if let Some(split) = step.time.get(run) {
            time.plus(split);
        }
        let mut premium: Option<f64> = None;
        for execution in step.executions.iter().filter(|e| e.run == run) {
            if let Some(used) = &execution.usage {
                usage.plus(used);
                if let Some(n) = used.premium_requests {
                    premium = Some(premium.unwrap_or(0.0) + n);
                }
            }
            let in_rounds: usize = execution.rounds.iter().map(|r| r.attempts.len()).sum();
            totals.attempts += (execution.attempts.len() + in_rounds) as u64;
            totals.rounds += execution.rounds.len() as u64;
            if step.kind == StepKind::SignOff {
                continue;
            }
            let counts = Counts::of(execution);
            totals.tasks += 1;
            totals.done += counts.done;
            totals.cancelled += counts.cancelled;
            if since_ms.is_none_or(|at| execution.placed_unix_ms >= at) {
                let day = day_of(execution.placed_unix_ms);
                days.entry(day).or_default().add(&counts);
                let member = members.entry(execution.member.clone()).or_default();
                member.add(&counts);
            }
        }
        if let Some(premium_requests) = premium {
            premium_requests_by_step.push(StepPremium {
                step: id.clone(),
                premium_requests,
            });
        }
        for event in step.events.iter().filter(|e| e.run == run) {
            match event.kind {
                EventKind::Moved => totals.moves += 1,
                EventKind::Refused => totals.refusals += 1,
                EventKind::Cancelled | EventKind::Other => {}
            }
        }
    }
    // The most first; a tie in the steps' order.
    premium_requests_by_step.sort_by(|a, b| b.premium_requests.total_cmp(&a.premium_requests));
    totals.wall_ms = time.wall_ms;
    totals.premium_requests = usage.premium_requests;
    totals.input_tokens = usage.input_tokens;
    totals.output_tokens = usage.output_tokens;
    totals.cost_usd = usage.cost_usd;
    RunStats {
        run: ledger.run.clone(),
        plan: ledger.plan,
        resumes: ledger.resumes.clone(),
        issue: ledger.issue.clone(),
        started_unix_ms: ledger.started_unix_ms,
        updated_unix_ms: ledger.updated_unix_ms,
        finished_unix_ms: ledger.finished_unix_ms,
        time_by_part: time_by_part(&time),
        premium_requests_by_step,
        totals,
        // Once the ledgers its checks' medians need are read.
        bottlenecks: Vec::new(),
    }
}

/// `split`'s parts, each check by name, largest first; a tie in the ledger's order of parts.
fn time_by_part(split: &Split) -> Vec<TimePart> {
    let of = |part, ms| TimePart {
        part,
        check: None,
        ms,
    };
    let mut parts = vec![
        of(Part::PlanWaits, split.plan_waits_ms),
        of(Part::Slot, split.slot_ms),
        of(Part::Member, split.member_ms),
        of(Part::Model, split.model_ms),
    ];
    for (name, ms) in &split.checks {
        parts.push(TimePart {
            part: Part::Checks,
            check: Some(name.clone()),
            ms: *ms,
        });
    }
    // Check time without a name, as only a malformed ledger has.
    let named = split
        .checks
        .values()
        .fold(0u64, |sum, ms| sum.saturating_add(*ms));
    parts.push(of(Part::Checks, split.checks_ms.saturating_sub(named)));
    parts.push(of(Part::Ci, split.ci_ms));
    parts.push(of(Part::Other, split.other_ms));
    parts.retain(|part| part.ms > 0);
    parts.sort_by_key(|part| std::cmp::Reverse(part.ms));
    parts
}

/// The day (UTC) of `unix_ms`, like `2026-12-12`.
fn day_of(unix_ms: u64) -> String {
    let at = crate::runs::utc(unix_ms / 1000);
    at.split(' ').next().unwrap_or_default().to_owned()
}

/// The stats as `proofkin runs stats` prints them.
pub fn render(stats: &Stats) -> String {
    let mut out = String::new();
    let mut which = match stats.plan {
        Some(plan) => format!("Plan {plan}'s runs"),
        None => "Plan runs".to_owned(),
    };
    if let (Some(text), Some(since)) = (&stats.since, stats.since_unix_ms) {
        which += &format!(" in the last {text} (since {})", when(since));
    }
    let runs = count(stats.runs.len() as u64, "run", "runs");
    line(&mut out, format!("{which}, from their ledgers: {runs}"));
    if stats.without_ledger > 0 {
        let left = count(stats.without_ledger, "run", "runs");
        line(
            &mut out,
            format!(
                "Left out: {left} without a ledger (from before ledgers were kept, or not plan \
                 runs)"
            ),
        );
    }
    if !stats.skipped.is_empty() {
        let skipped = count(stats.skipped.len() as u64, "ledger", "ledgers");
        line(&mut out, format!("Skipped {skipped}:"));
        for skipped in &stats.skipped {
            line(&mut out, format!("  run {}: {}", skipped.run, skipped.why));
        }
    }
    for run in &stats.runs {
        out.push('\n');
        render_run(&mut out, run);
    }
    if !stats.days.is_empty() {
        out.push_str("\nPer day (UTC, each task on the day it was placed):\n");
        let days = stats.days.iter().map(|d| (d.day.as_str(), &d.counts));
        table(&mut out, "day", days.collect());
    }
    if !stats.members.is_empty() {
        out.push_str("\nPer member:\n");
        let members = &stats.members;
        let rows = members.iter().map(|m| (m.member.as_str(), &m.counts));
        table(&mut out, "member", rows.collect());
    }
    out
}

fn render_run(out: &mut String, run: &RunStats) {
    let mut head = format!("Run {}", run.run);
    if let Some(plan) = run.plan {
        head += &format!(" · plan {plan}");
    }
    if let Some(earlier) = &run.resumes {
        head += &format!(" · resumes run {earlier}");
    }
    if let Some(issue) = &run.issue {
        head += &format!(" · {issue}");
    }
    head += &format!(" · started {}", when(run.started_unix_ms));
    head += &match run.finished_unix_ms {
        Some(at) => format!(" · finished {}", when(at)),
        None => " · not finished".to_owned(),
    };
    line(out, head);
    let totals = &run.totals;
    line(
        out,
        format!(
            "  Time: {} in all, its steps' times added up",
            span(totals.wall_ms)
        ),
    );
    let labels: Vec<String> = run.time_by_part.iter().map(part_label).collect();
    let width = labels.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    for (label, part) in labels.iter().zip(&run.time_by_part) {
        let share = match totals.wall_ms {
            0 => String::new(),
            wall => format!("{:.0}%", part.ms as f64 * 100.0 / wall as f64),
        };
        line(
            out,
            format!("    {label:<width$}  {:>12}  {share:>4}", span(part.ms)),
        );
    }
    match totals.premium_requests {
        Some(premium) => {
            line(
                out,
                format!("  Premium requests: {} in all", amount(premium)),
            );
            let steps = &run.premium_requests_by_step;
            let width = steps.iter().map(|s| s.step.chars().count()).max();
            let width = width.unwrap_or(0);
            for step in steps {
                let premium = amount(step.premium_requests);
                line(out, format!("    {:<width$}  {premium:>8}", step.step));
            }
        }
        None => line(out, "  Premium requests: none reported".to_owned()),
    }
    let mut tasks = format!(
        "  Tasks: {} ({} done, {} cancelled) · {} · {} · {} · {}",
        totals.tasks,
        totals.done,
        totals.cancelled,
        count(totals.attempts, "attempt", "attempts"),
        count(totals.rounds, "round", "rounds"),
        count(totals.moves, "move", "moves"),
        count(totals.refusals, "refusal", "refusals")
    );
    if totals.input_tokens.is_some() || totals.output_tokens.is_some() {
        let tokens = |n: Option<u64>| n.map_or_else(|| "?".to_owned(), |n| n.to_string());
        tasks += &format!(
            " · tokens {} in, {} out",
            tokens(totals.input_tokens),
            tokens(totals.output_tokens)
        );
    }
    if let Some(cost) = totals.cost_usd {
        tasks += &format!(" · ${cost:.2}");
    }
    line(out, tasks);
    if !run.bottlenecks.is_empty() {
        line(out, format!("  Bottlenecks: {}", run.bottlenecks.len()));
        for flag in &run.bottlenecks {
            line(out, format!("    - {}", flag.says));
            line(out, format!("      Fix: {}", flag.fix));
        }
    }
}

/// A table of `rows`' counts, each named in its first column, headed `key`.
fn table(out: &mut String, key: &str, rows: Vec<(&str, &Counts)>) {
    let names = rows.iter().map(|(name, _)| name.chars().count());
    let width = names.chain([key.len()]).max().unwrap_or(0);
    line(
        out,
        format!("  {key:<width$}   tasks    done  cancelled   premium   model h   check h"),
    );
    for (name, counts) in rows {
        let premium = counts.premium_requests.map_or_else(|| "-".into(), amount);
        line(
            out,
            format!(
                "  {name:<width$}  {:>6}  {:>6}  {:>9}  {premium:>8}  {:>8}  {:>8}",
                counts.tasks,
                counts.done,
                counts.cancelled,
                hours(counts.model_ms),
                hours(counts.checks_ms)
            ),
        );
    }
}

fn line(out: &mut String, text: String) {
    writeln!(out, "{}", text.trim_end()).expect("writing to a String");
}

fn part_label(part: &TimePart) -> String {
    match (part.part, &part.check) {
        (Part::PlanWaits, _) => "plan's waits".into(),
        (Part::Slot, _) => "slot and hourly-limit waits".into(),
        (Part::Member, _) => "member waits".into(),
        (Part::Model, _) => "model".into(),
        (Part::Checks, Some(name)) => format!("check {name}"),
        (Part::Checks, None) => "checks".into(),
        (Part::Ci, _) => "CI".into(),
        (Part::Other, _) => "other".into(),
    }
}

fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// A number of premium requests: to the hundredth, without trailing zeros.
fn amount(n: f64) -> String {
    let text = format!("{n:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn hours(ms: u64) -> String {
    format!("{:.2}", ms as f64 / HOUR_MS as f64)
}

fn span(ms: u64) -> String {
    crate::check_history::span(ms.min(MAX_SPAN_MS))
}

fn when(unix_ms: u64) -> String {
    format!("{} UTC", crate::runs::utc(unix_ms / 1000))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::run_bottlenecks::Found;
    use crate::run_ledger::{Attempt, CheckRun, Event, Reason, Round, StepLedger, VERSION};

    const MIN: u64 = MINUTE_MS;
    /// 2026-12-01 10:00:00 UTC.
    const DEC_1: u64 = 1_796_119_200_000;

    fn now() -> u64 {
        let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        u64::try_from(since_epoch.as_millis()).unwrap()
    }

    /// A split of `parts` and of checks by name, in minutes.
    fn split(parts: &[(Part, u64)], checks: &[(&str, u64)]) -> Split {
        let mut split = Split::default();
        for (part, minutes) in parts {
            let at = match part {
                Part::PlanWaits => &mut split.plan_waits_ms,
                Part::Slot => &mut split.slot_ms,
                Part::Member => &mut split.member_ms,
                Part::Model => &mut split.model_ms,
                Part::Ci => &mut split.ci_ms,
                Part::Checks | Part::Other => &mut split.other_ms,
            };
            *at += minutes * MIN;
            split.wall_ms += minutes * MIN;
        }
        for (name, minutes) in checks.iter().filter(|(_, minutes)| *minutes > 0) {
            split.checks.insert((*name).to_owned(), minutes * MIN);
            split.checks_ms += minutes * MIN;
            split.wall_ms += minutes * MIN;
        }
        split
    }

    /// Run `run`'s task on `member`, placed at `placed` and ended as `end`.
    fn task(run: &str, member: &str, placed: u64, end: TaskEnd) -> Execution {
        Execution {
            run: run.into(),
            task: Some(placed),
            member: member.into(),
            placed_unix_ms: placed,
            ended_unix_ms: Some(placed + MIN),
            end: Some(end),
            ..Execution::default()
        }
    }

    /// `execution`, its model at work for `model` minutes and its check `test` for `checks`,
    /// its result saying it used `premium` premium requests.
    fn worked(
        mut execution: Execution,
        model: u64,
        checks: u64,
        premium: Option<f64>,
    ) -> Execution {
        execution.split = split(&[(Part::Model, model)], &[("test", checks)]);
        execution.usage = premium.map(|n| Usage {
            premium_requests: Some(n),
            ..Usage::default()
        });
        execution
    }

    /// A step of `kind`: its time in each run, and its tasks.
    fn step(kind: StepKind, time: &[(&str, Split)], executions: Vec<Execution>) -> StepLedger {
        StepLedger {
            kind,
            time: time
                .iter()
                .map(|(run, split)| ((*run).to_owned(), split.clone()))
                .collect(),
            executions,
            ..StepLedger::default()
        }
    }

    /// Run `run`'s ledger, of plan `plan`, last written (and finished) at `updated`, 4 hours
    /// after it started.
    fn ledger(
        run: &str,
        plan: Option<u64>,
        updated: u64,
        steps: Vec<(&str, StepLedger)>,
    ) -> RunLedger {
        RunLedger {
            version: VERSION,
            run: run.into(),
            plan,
            started_unix_ms: updated - 240 * MIN,
            updated_unix_ms: updated,
            finished_unix_ms: Some(updated),
            steps: steps
                .into_iter()
                .map(|(id, step)| (id.to_owned(), step))
                .collect(),
            ..RunLedger::default()
        }
    }

    /// Keeps `ledger` in its run's folder of the runs folder `runs`, as the boss writes it.
    fn keep(runs: &Path, ledger: &RunLedger) {
        let path = RunLedger::path(runs, &ledger.run);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, serde_json::to_vec_pretty(ledger).unwrap()).unwrap();
    }

    /// Run `run`'s time by part, in minutes.
    fn minutes(run: &RunStats) -> Vec<(Part, Option<&str>, u64)> {
        run.time_by_part
            .iter()
            .map(|part| (part.part, part.check.as_deref(), part.ms / MIN))
            .collect()
    }

    /// Run `run`'s premium requests by step.
    fn premium(run: &RunStats) -> Vec<(&str, f64)> {
        run.premium_requests_by_step
            .iter()
            .map(|step| (step.step.as_str(), step.premium_requests))
            .collect()
    }

    /// The counts of `tasks` tasks, `done` done and `cancelled` cancelled, with `premium`
    /// premium requests, their model's minutes and their checks'.
    fn counts(
        tasks: u64,
        done: u64,
        cancelled: u64,
        premium: f64,
        model: u64,
        checks: u64,
    ) -> Counts {
        Counts {
            tasks,
            done,
            cancelled,
            premium_requests: Some(premium),
            model_ms: model * MIN,
            checks_ms: checks * MIN,
        }
    }

    /// Issue #2267: the stats say where each run's time went, largest first, each check by
    /// name, and its premium requests by step, largest first, with its totals: its tasks (a
    /// sign-off isn't one), those done and cancelled, its attempts, rounds, moves and
    /// refusals. Per day and per member they count each task once, in the run that placed it:
    /// a run that resumes another goes on from that run's ledger, and doesn't count its tasks
    /// again. `proofkin runs stats` prints them so.
    #[test]
    fn each_runs_time_and_premium_requests_go_largest_first_and_tasks_count_once() {
        let dir = tempfile::tempdir().unwrap();
        let (r1, r2) = ("20261201-100000-000aa", "20261203-090000-000bb");
        let attempt = |n| Attempt {
            n,
            ..Attempt::default()
        };
        let round = |n| Round {
            n,
            ..Round::default()
        };
        // Run r1 of plan 7: build was moved off w2, then done on w1 in two attempts; ship's
        // pull request waited for its CI over two rounds; ok is a sign-off.
        let moved = worked(task(r1, "w2", DEC_1, TaskEnd::Moved), 4, 0, None);
        let built = task(r1, "w1", DEC_1 + 10 * MIN, TaskEnd::Finished);
        let mut built = worked(built, 40, 35, Some(15.0));
        built.attempts = vec![attempt(1), attempt(2)];
        let shipped = task(r1, "w1", DEC_1 + 120 * MIN, TaskEnd::Finished);
        let mut shipped = worked(shipped, 10, 0, Some(30.0));
        shipped.rounds = vec![round(1), round(2)];
        let signed = task(r1, "you", DEC_1 + 180 * MIN, TaskEnd::Finished);
        let parts = [
            (Part::Slot, 9),
            (Part::Member, 7),
            (Part::Model, 44),
            (Part::Other, 2),
        ];
        let time = split(&parts, &[("test", 30), ("fmt", 5)]);
        let mut build = step(StepKind::Model, &[(r1, time)], vec![moved, built]);
        build.events.push(Event {
            run: r1.into(),
            at_unix_ms: DEC_1 + 5 * MIN,
            kind: EventKind::Moved,
            member: "w2".into(),
            reason: Reason::Boss,
        });
        let time = split(&[(Part::Ci, 48), (Part::Model, 10)], &[]);
        let ship = step(StepKind::PullRequest, &[(r1, time)], vec![shipped]);
        let time = split(&[(Part::PlanWaits, 20)], &[]);
        let ok = step(StepKind::SignOff, &[(r1, time)], vec![signed]);
        let steps = vec![("build", build), ("ship", ship), ("ok", ok)];
        let mut first = ledger(r1, Some(7), DEC_1 + 240 * MIN, steps);
        first.issue = Some("acme/app#10".into());
        keep(dir.path(), &first);
        // Run r2 of plan 8 resumes r1: its ledger goes on from r1's, r1's tasks in it too.
        // Ship ran again and was cancelled on w2; check was done on w1.
        let dec_3 = DEC_1 + 2 * DAY_MS - HOUR_MS;
        let mut second = first.clone();
        second.run = r2.into();
        second.plan = Some(8);
        second.resumes = Some(r1.into());
        second.updated_unix_ms = dec_3 + 120 * MIN;
        second.finished_unix_ms = Some(dec_3 + 120 * MIN);
        let ship = second.steps.get_mut("ship").unwrap();
        let time = split(&[(Part::Model, 6), (Part::Member, 4)], &[]);
        ship.time.insert(r2.into(), time);
        let cancelled = task(r2, "w2", dec_3, TaskEnd::Cancelled);
        ship.executions.push(worked(cancelled, 6, 0, Some(3.0)));
        let checked = task(r2, "w1", dec_3 + 60 * MIN, TaskEnd::Finished);
        let checked = worked(checked, 12, 8, Some(1.5));
        let time = split(&[(Part::Model, 12)], &[("test", 8)]);
        let check = step(StepKind::Model, &[(r2, time)], vec![checked]);
        second.steps.insert("check".into(), check);
        keep(dir.path(), &second);

        let stats = gather(dir.path(), &Filter::default());
        assert_eq!((stats.without_ledger, stats.skipped.len()), (0, 0));
        let [later, earlier] = stats.runs.as_slice() else {
            panic!("{:?}", stats.runs);
        };
        assert_eq!((later.run.as_str(), earlier.run.as_str()), (r2, r1));
        assert_eq!(
            minutes(earlier),
            [
                (Part::Model, None, 54),
                (Part::Ci, None, 48),
                (Part::Checks, Some("test"), 30),
                (Part::PlanWaits, None, 20),
                (Part::Slot, None, 9),
                (Part::Member, None, 7),
                (Part::Checks, Some("fmt"), 5),
                (Part::Other, None, 2),
            ]
        );
        assert_eq!(premium(earlier), [("ship", 30.0), ("build", 15.0)]);
        let totals = RunTotals {
            wall_ms: 175 * MIN,
            tasks: 3,
            done: 2,
            attempts: 2,
            rounds: 2,
            moves: 1,
            premium_requests: Some(45.0),
            ..RunTotals::default()
        };
        assert_eq!(earlier.totals, totals);
        assert_eq!(
            (earlier.plan, earlier.issue.as_deref()),
            (Some(7), Some("acme/app#10"))
        );
        assert_eq!(
            minutes(later),
            [
                (Part::Model, None, 18),
                (Part::Checks, Some("test"), 8),
                (Part::Member, None, 4),
            ]
        );
        assert_eq!(premium(later), [("ship", 3.0), ("check", 1.5)]);
        let totals = RunTotals {
            wall_ms: 30 * MIN,
            tasks: 2,
            done: 1,
            cancelled: 1,
            premium_requests: Some(4.5),
            ..RunTotals::default()
        };
        assert_eq!(later.totals, totals);
        assert_eq!(later.resumes.as_deref(), Some(r1));
        // Each task once, on the day it was placed and for its member: r1's tasks that r2's
        // ledger has too count in r1 only, and the sign-off in neither.
        let days: Vec<(&str, &Counts)> = stats
            .days
            .iter()
            .map(|day| (day.day.as_str(), &day.counts))
            .collect();
        assert_eq!(
            days,
            [
                ("2026-12-03", &counts(2, 1, 1, 4.5, 18, 8)),
                ("2026-12-01", &counts(3, 2, 0, 45.0, 54, 35)),
            ]
        );
        let members: Vec<(&str, &Counts)> = stats
            .members
            .iter()
            .map(|member| (member.member.as_str(), &member.counts))
            .collect();
        assert_eq!(
            members,
            [
                ("w1", &counts(3, 3, 0, 46.5, 62, 43)),
                ("w2", &counts(2, 0, 1, 3.0, 10, 0)),
            ]
        );

        let text = render(&stats);
        let lines: Vec<String> = text
            .lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();
        let expected = [
            "Plan runs, from their ledgers: 2 runs",
            "",
            "Run 20261203-090000-000bb · plan 8 · resumes run 20261201-100000-000aa · acme/app#10 \
             · started 2026-12-01 10:00:00 UTC · finished 2026-12-03 11:00:00 UTC",
            "Time: 30 min in all, its steps' times added up",
            "model 18 min 60%",
            "check test 8 min 27%",
            "member waits 4 min 13%",
            "Premium requests: 4.5 in all",
            "ship 3",
            "check 1.5",
            "Tasks: 2 (1 done, 1 cancelled) · 0 attempts · 0 rounds · 0 moves · 0 refusals",
            "",
            "Run 20261201-100000-000aa · plan 7 · acme/app#10 · started 2026-12-01 10:00:00 UTC \
             · finished 2026-12-01 14:00:00 UTC",
            "Time: 2 h 55 min in all, its steps' times added up",
            "model 54 min 31%",
            "CI 48 min 27%",
            "check test 30 min 17%",
            "plan's waits 20 min 11%",
            "slot and hourly-limit waits 9 min 5%",
            "member waits 7 min 4%",
            "check fmt 5 min 3%",
            "other 2 min 1%",
            "Premium requests: 45 in all",
            "ship 30",
            "build 15",
            "Tasks: 3 (2 done, 0 cancelled) · 2 attempts · 2 rounds · 1 move · 0 refusals",
            "",
            "Per day (UTC, each task on the day it was placed):",
            "day tasks done cancelled premium model h check h",
            "2026-12-03 2 1 1 4.5 0.30 0.13",
            "2026-12-01 3 2 0 45 0.90 0.58",
            "",
            "Per member:",
            "member tasks done cancelled premium model h check h",
            "w1 3 3 0 46.5 1.03 0.72",
            "w2 2 0 1 3 0.17 0.00",
        ];
        assert_eq!(lines, expected, "{text}");
    }

    /// Issue #2267: `--since` (the API's `since`) keeps the runs that went on in that time,
    /// their ledgers written in it, each with all its totals, and counts per day and per member
    /// only their tasks placed in it; `--plan` keeps one plan's runs. The runs without a ledger
    /// saved in that time, or of that plan, are left out and counted. A duration is a number
    /// and a unit, and a plan's ID a number: anything else is refused, saying so.
    #[test]
    fn since_and_plan_keep_their_runs_and_count_those_without_a_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let (now, hour, day) = (now(), HOUR_MS, DAY_MS);
        let run = |id: &str, plan: u64, updated: u64, placed: &[(&str, u64)]| {
            let mut tasks = Vec::new();
            for (member, at) in placed {
                let placed = task(id, member, *at, TaskEnd::Finished);
                tasks.push(worked(placed, 30, 0, Some(1.0)));
            }
            let time = split(&[(Part::Model, 30)], &[]);
            let build = step(StepKind::Model, &[(id, time)], tasks);
            let kept = ledger(id, Some(plan), updated, vec![("build", build)]);
            keep(dir.path(), &kept);
        };
        // run-a of plan 7 went on 8 days ago; run-b of plan 7 started 9 days ago and went on
        // until an hour ago; run-c of plan 9 went on 2 hours ago.
        run("run-a", 7, now - 8 * day, &[("w1", now - 8 * day - hour)]);
        run(
            "run-b",
            7,
            now - hour,
            &[("w1", now - 8 * day), ("w2", now - 2 * hour)],
        );
        run("run-c", 9, now - 2 * hour, &[("w3", now - 3 * hour)]);
        // Runs without a ledger: one of plan 7 saved a month ago, one of plan 7 and one of no
        // plan saved now. A folder with neither isn't a run.
        let saved = |id: &str, plan: Option<u64>, ago: u64| {
            let path = dir.path().join(id).join("run.json");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let record = serde_json::json!({ "id": id, "plan": plan });
            std::fs::write(&path, record.to_string()).unwrap();
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_millis(ago))
                .unwrap();
        };
        saved("old-7", Some(7), 30 * day);
        saved("new-7", Some(7), 0);
        saved("new-none", None, 0);
        std::fs::create_dir_all(dir.path().join("empty")).unwrap();

        let of = |filter: &Filter| {
            let stats = gather_at(dir.path(), filter, now);
            let runs: Vec<&str> = stats.runs.iter().map(|r| r.run.as_str()).collect();
            let members: Vec<&str> = stats.members.iter().map(|m| m.member.as_str()).collect();
            let tasks: u64 = stats.days.iter().map(|d| d.counts.tasks).sum();
            let without = stats.without_ledger;
            format!("runs {runs:?}, {tasks} tasks of {members:?}, {without} without a ledger")
        };
        let week = Since {
            text: "7d".into(),
            ms: 7 * day,
        };
        let lately = Filter {
            since: Some(week.clone()),
            plan: None,
        };
        let planned = Filter {
            since: None,
            plan: Some(7),
        };
        let both = Filter {
            since: Some(week.clone()),
            plan: Some(7),
        };
        let none = Filter {
            since: None,
            plan: Some(8),
        };
        assert_eq!(
            of(&Filter::default()),
            r#"runs ["run-c", "run-b", "run-a"], 4 tasks of ["w1", "w2", "w3"], 3 without a ledger"#
        );
        assert_eq!(
            of(&lately),
            r#"runs ["run-c", "run-b"], 2 tasks of ["w2", "w3"], 2 without a ledger"#
        );
        assert_eq!(
            of(&planned),
            r#"runs ["run-b", "run-a"], 3 tasks of ["w1", "w2"], 2 without a ledger"#
        );
        assert_eq!(
            of(&both),
            r#"runs ["run-b"], 1 tasks of ["w2"], 1 without a ledger"#
        );
        assert_eq!(of(&none), "runs [], 0 tasks of [], 0 without a ledger");
        // A run kept for the time keeps all its totals.
        let stats = gather_at(dir.path(), &both, now);
        assert_eq!(stats.runs[0].totals.tasks, 2);
        let head = format!(
            "Plan 7's runs in the last 7d (since {}), from their ledgers: 1 run\n\
             Left out: 1 run without a ledger",
            when(now - 7 * day)
        );
        let text = render(&stats);
        assert!(text.starts_with(&head), "{text}");

        assert_eq!(parse_since(" 7d "), Ok(week.clone()));
        assert_eq!(parse_since("24h").map(|since| since.ms), Ok(day));
        assert_eq!(parse_since("30m").map(|since| since.ms), Ok(30 * MIN));
        let wrong = "|7|d|0d|7w|-7d|7 d|1.5d|7D|99999999999999999999d|18446744073709551615d";
        for wrong in wrong.split('|') {
            let refused = parse_since(wrong).unwrap_err();
            let says = format!("like 7d, not {wrong:?}");
            assert!(
                refused.starts_with("a duration is a number and a unit (m, h or d)"),
                "{refused}"
            );
            assert!(refused.ends_with(&says), "{refused}");
        }
        let asked = Filter::of_query(Some("7d"), Some(" 12 "));
        let twelve = Filter {
            since: Some(week),
            plan: Some(12),
        };
        assert_eq!(asked, Ok(twelve));
        let empty = Filter::of_query(Some(" "), Some(""));
        assert_eq!(empty, Ok(Filter::default()));
        assert!(Filter::of_query(Some("7"), None).is_err());
        for plan in ["x", "../7", "-1", "7d"] {
            let refused = Filter::of_query(None, Some(plan)).unwrap_err();
            let says = format!("plan is a plan's ID, a number like 12, not {plan:?}");
            assert_eq!(refused, says);
        }
    }

    /// Issue #2267: a ledger that is malformed, larger than the most read, names another run
    /// or isn't a file is skipped with a note that says where it went wrong, never what it
    /// says, and the stats go on with the others, failing nothing. Only the run folders of the
    /// runs folder are read: not a folder by another name, nor (on Unix) a link out of it.
    /// With a time to look back to, a ledger last written before it isn't read at all.
    #[test]
    fn a_malformed_or_very_large_ledger_is_skipped_with_a_note() {
        let dir = tempfile::tempdir().unwrap();
        let runs = dir.path().join("runs");
        let time = split(&[(Part::Model, 5)], &[]);
        let built = step(StepKind::Model, &[("run-good", time)], Vec::new());
        let good = ledger("run-good", None, now(), vec![("build", built)]);
        keep(&runs, &good);
        let write = |id: &str, text: &str| {
            let path = RunLedger::path(&runs, id);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        };
        write("run-bad", "{ not a ledger");
        write("run-cut", r#"{ "run": "run-cut", "steps": {"#);
        write("run-type", r#"{ "run": "run-type", "plan": "MARKED" }"#);
        let other = ledger("run-x", None, now(), Vec::new());
        write("run-other", &serde_json::to_string(&other).unwrap());
        let old = write("run-old", "garbage");
        let file = std::fs::File::options().write(true).open(old).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(30 * 86_400))
            .unwrap();
        let big = std::fs::File::create(write("run-big", "")).unwrap();
        big.set_len(MAX_LEDGER_BYTES + 1).unwrap();
        std::fs::create_dir_all(RunLedger::path(&runs, "run-folder")).unwrap();
        // Not a run's name: never read.
        write(".hidden", "{ not a ledger");
        #[cfg(unix)]
        {
            let outside = dir.path().join("outside");
            let linked = ledger("run-linked", None, now(), Vec::new());
            keep(&outside, &linked);
            let folder = outside.join("run-linked");
            std::os::unix::fs::symlink(folder, runs.join("run-linked")).unwrap();
            let file = ledger("run-file-link", None, now(), Vec::new());
            keep(&outside, &file);
            std::fs::create_dir_all(runs.join("run-file-link")).unwrap();
            let target = RunLedger::path(&outside, "run-file-link");
            std::os::unix::fs::symlink(target, RunLedger::path(&runs, "run-file-link")).unwrap();
        }

        let stats = gather(&runs, &Filter::default());
        let read: Vec<&str> = stats.runs.iter().map(|run| run.run.as_str()).collect();
        assert_eq!(read, ["run-good"]);
        let notes: BTreeMap<&str, &str> = stats
            .skipped
            .iter()
            .map(|skipped| (skipped.run.as_str(), skipped.why.as_str()))
            .collect();
        assert_eq!(
            notes["run-bad"],
            "its ledger isn't valid JSON (line 1, column 3)"
        );
        assert_eq!(
            notes["run-old"],
            "its ledger isn't valid JSON (line 1, column 1)"
        );
        assert!(
            notes["run-cut"].starts_with("its ledger ends before it is complete (line 1, "),
            "{notes:?}"
        );
        assert!(
            notes["run-type"].starts_with("its ledger isn't a run ledger (line 1, "),
            "{notes:?}"
        );
        assert!(!notes["run-type"].contains("MARKED"), "{notes:?}");
        assert_eq!(notes["run-other"], "its ledger names another run");
        assert_eq!(
            notes["run-folder"],
            "its ledger isn't a file, so it isn't read"
        );
        let big = notes["run-big"];
        assert_eq!(big, "its ledger is larger than the 16 MB read");
        let mut skipped = vec![
            "run-type",
            "run-other",
            "run-old",
            "run-folder",
            "run-cut",
            "run-big",
            "run-bad",
        ];
        if cfg!(unix) {
            skipped.insert(4, "run-file-link");
        }
        let noted: Vec<&str> = stats.skipped.iter().map(|s| s.run.as_str()).collect();
        assert_eq!(noted, skipped);
        let text = render(&stats);
        let head = format!("Skipped {} ledgers:\n", skipped.len());
        let said = "\n  run run-bad: its ledger isn't valid JSON (line 1, column 3)\n";
        assert!(text.contains(&head) && text.contains(said), "{text}");

        // Looking back a week, the ledger last written a month ago isn't read.
        let week = Filter {
            since: Some(parse_since("7d").unwrap()),
            plan: None,
        };
        let lately = gather(&runs, &week);
        assert_eq!(lately.runs.len(), 1);
        let noted: Vec<&str> = lately.skipped.iter().map(|s| s.run.as_str()).collect();
        skipped.retain(|run| *run != "run-old");
        assert_eq!(noted, skipped);
    }

    /// Issue #2267: each run's bottleneck flags show in its stats, in words with their fixes
    /// and in the JSON, the same whatever time the stats look back to: a check's median comes
    /// from its member's earlier runs of it, read from their ledgers even when they were last
    /// written before that time, as far back as the medians look. A ledger read only for them
    /// that can't be read isn't noted.
    #[test]
    fn a_runs_bottlenecks_show_in_its_stats_whatever_time_they_look_back_to() {
        let dir = tempfile::tempdir().unwrap();
        let now = now();
        let passed = |minutes: u64| Attempt {
            n: 1,
            checks: vec![CheckRun {
                name: "test".into(),
                millis: minutes * MIN,
                passed: true,
            }],
            ..Attempt::default()
        };
        // Runs 10, 9 and 8 days ago, whose test check passed on w1 in 10 minutes, and whose
        // ledgers were last written then; and a malformed ledger last written 9 days ago.
        let written_ago = |path: &Path, ago_ms: u64| {
            let file = std::fs::File::options().write(true).open(path).unwrap();
            let ago = Duration::from_millis(ago_ms);
            file.set_modified(SystemTime::now() - ago).unwrap();
        };
        for days in [10, 9, 8] {
            let id = format!("run-{days}");
            let at = now - days * DAY_MS;
            let mut done = task(&id, "w1", at, TaskEnd::Finished);
            done.attempts = vec![passed(10)];
            let build = step(StepKind::Model, &[], vec![done]);
            keep(
                dir.path(),
                &ledger(&id, Some(7), at + 240 * MIN, vec![("build", build)]),
            );
            let path = RunLedger::path(dir.path(), &id);
            written_ago(&path, days * DAY_MS - 240 * MIN);
        }
        let bad = RunLedger::path(dir.path(), "run-bad");
        std::fs::create_dir_all(bad.parent().unwrap()).unwrap();
        std::fs::write(&bad, "{ not a ledger").unwrap();
        written_ago(&bad, 9 * DAY_MS);
        // A run an hour ago, whose test check took 25 minutes on w1.
        let at = now - HOUR_MS;
        let mut slow = task("run-now", "w1", at, TaskEnd::Finished);
        slow.attempts = vec![passed(25)];
        let build = step(StepKind::Model, &[], vec![slow]);
        let mut recent = ledger("run-now", Some(7), now, vec![("build", build)]);
        recent.started_unix_ms = at;
        keep(dir.path(), &recent);

        let week = Filter {
            since: Some(parse_since("7d").unwrap()),
            plan: None,
        };
        let lately = gather_at(dir.path(), &week, now);
        let all = gather_at(dir.path(), &Filter::default(), now);
        let ran: Vec<&str> = lately.runs.iter().map(|run| run.run.as_str()).collect();
        assert_eq!(ran, ["run-now"]);
        // The malformed ledger is noted only where the stats keep its time.
        let noted = |stats: &Stats| -> Vec<String> {
            stats.skipped.iter().map(|s| s.run.clone()).collect()
        };
        assert!(noted(&lately).is_empty());
        assert_eq!(noted(&all), ["run-bad"]);
        let flags = &lately.runs[0].bottlenecks;
        assert_eq!(flags, &all.runs[0].bottlenecks);
        assert!(all.runs[1..].iter().all(|run| run.bottlenecks.is_empty()));
        let [flag] = flags.as_slice() else {
            panic!("{flags:#?}")
        };
        assert!(
            matches!(&flag.found, Found::SlowCheck { ms, median_ms, earlier_runs: 3, .. }
                if *ms == 25 * MIN && *median_ms == 10 * MIN),
            "{flag:#?}"
        );
        let text = render(&lately);
        let said = format!(
            "\n  Bottlenecks: 1\n    - {}\n      Fix: {}\n",
            flag.says, flag.fix
        );
        assert!(text.contains(&said), "{text}");
        let json = serde_json::to_value(&lately).unwrap();
        let printed = &json["runs"][0]["bottlenecks"][0];
        assert_eq!(printed["flag"], "slow_check");
        assert_eq!(printed["check"], "test");
        assert_eq!(
            (&printed["ms"], &printed["median_ms"]),
            (&serde_json::json!(25 * MIN), &serde_json::json!(10 * MIN))
        );
        assert_eq!(printed["says"], flag.says.as_str());
        assert_eq!(printed["fix"], flag.fix.as_str());
    }
}
