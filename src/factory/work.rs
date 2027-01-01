//! What a Factory release did in a time window (#3049): its tasks, their outcomes and checks,
//! the plans and runs that used it, the retries and the people who stepped in, how long its
//! tasks took and what they used, its evaluations apart from its production work, and the
//! time it saved against its owner's [`baselines`](crate::factory::baselines).
//!
//! It is aggregated from what the boss recorded: its runs' records (`runs/<id>/run.json`),
//! their ledgers (`metrics.json`, see [`crate::run_ledger`]) and the factory's evaluations.
//! A release's task is a step of a run that acted as it: a step whose agent is the release
//! (`name@version`), or whose evidence says it was done as it (a deployed worker's). A task is
//! counted once, in the run it ran in: a run that resumes another reuses that run's finished
//! steps, which aren't counted again. A task is in a window when it ended in it.
//!
//! Every count names what it counted ([`Ref`]s). Nothing missing reads as zero: a count that
//! depends on a record that couldn't be read is unknown (`value` is none), its refs say what was
//! found, and a [`Gap`] says what is missing. A window with no task and no gap reads as unused,
//! and names the runs it looked at.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::time::UNIX_EPOCH;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::evidence::{CheckResult, Evidence};
use crate::factory::baselines::{self, Baselines, Used};
use crate::factory::invalid;
use crate::factory::report::{Evaluation, RunState};
use crate::factory::store::FactoryStore;
use crate::plan::{Plan, StepState};
use crate::profile::Profile;
use crate::run_ledger::{EventKind, Execution, Reason, RunLedger, Usage};
use crate::runs::{RunRecord, StepRecord};
use crate::status::Status;

/// A Factory release: an agent and one of its versions.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ReleaseRef {
    pub agent: String,
    pub version: String,
}

impl ReleaseRef {
    pub fn new(agent: &str, version: &str) -> Self {
        Self {
            agent: agent.to_owned(),
            version: version.to_owned(),
        }
    }

    /// The release `name@version` names, as a step and its evidence name one.
    pub fn parse(text: &str) -> Option<Self> {
        let (agent, version) = text.split_once('@')?;
        (!agent.is_empty() && !version.is_empty()).then(|| Self::new(agent, version))
    }

    fn named_by(&self, text: Option<&str>) -> bool {
        text.and_then(Self::parse)
            .is_some_and(|named| &named == self)
    }
}

impl fmt::Display for ReleaseRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.agent, self.version)
    }
}

/// A time window, from its start (included) to its end (not included), in Unix milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub start_unix_ms: u64,
    pub end_unix_ms: u64,
}

impl Window {
    pub fn new(start_unix_ms: u64, end_unix_ms: u64) -> Result<Self> {
        if start_unix_ms >= end_unix_ms {
            return Err(invalid("a window starts before it ends"));
        }
        Ok(Self {
            start_unix_ms,
            end_unix_ms,
        })
    }

    pub fn contains(&self, unix_ms: u64) -> bool {
        self.start_unix_ms <= unix_ms && unix_ms < self.end_unix_ms
    }
}

/// The record a count counted: the evidence behind it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "ref", rename_all = "snake_case")]
pub enum Ref {
    /// A run (`runs/<run>`).
    Run { run: String },
    /// A plan, by its ID in the web UI.
    Plan { plan: u64 },
    /// A step of a run, and its task's id when it had one.
    Task {
        run: String,
        step: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        task: Option<u64>,
    },
    /// A check of a step's task, by its name.
    Check {
        run: String,
        step: String,
        check: String,
    },
    /// A move or cancellation of a step's task, as its run's ledger recorded it.
    Event {
        run: String,
        step: String,
        at_unix_ms: u64,
    },
    /// A run of an evaluation: its case, candidate and repetition.
    EvalRun {
        evaluation: String,
        case: String,
        candidate: usize,
        repetition: u32,
    },
}

/// How many of something there were, and which: `value` is none when it isn't known, as a
/// [`Gap`] says why. `refs` are those found, all of them when the value is known.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Count {
    pub value: Option<u64>,
    pub refs: Vec<Ref>,
}

impl Count {
    fn of(refs: Vec<Ref>, known: bool) -> Self {
        Self {
            value: known.then_some(refs.len() as u64),
            refs,
        }
    }
}

/// How a task ended, or where it is: the closed status set ([`Status`]), its Done read as
/// Passed. Timed out and Lost contact are never Failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Passed,
    Failed,
    TimedOut,
    LostContact,
    NeedsYou,
    Cancelling,
    Paused,
    Running,
    Waiting,
    Cancelled,
    Skipped,
}

impl Outcome {
    pub const ALL: [Outcome; 11] = [
        Outcome::Passed,
        Outcome::Failed,
        Outcome::TimedOut,
        Outcome::LostContact,
        Outcome::NeedsYou,
        Outcome::Cancelling,
        Outcome::Paused,
        Outcome::Running,
        Outcome::Waiting,
        Outcome::Cancelled,
        Outcome::Skipped,
    ];

    pub fn of(status: Status) -> Self {
        match status {
            Status::Done => Outcome::Passed,
            Status::Failed => Outcome::Failed,
            Status::TimedOut => Outcome::TimedOut,
            Status::LostContact => Outcome::LostContact,
            Status::NeedsYou => Outcome::NeedsYou,
            Status::Cancelling => Outcome::Cancelling,
            Status::Paused => Outcome::Paused,
            Status::Running => Outcome::Running,
            Status::Waiting => Outcome::Waiting,
            Status::Cancelled => Outcome::Cancelled,
            Status::Skipped => Outcome::Skipped,
        }
    }

    fn of_state(state: &StepState) -> Self {
        Self::of(Status::of_step(state))
    }

    /// It was placed: it didn't only wait, and wasn't skipped.
    fn ran(self) -> bool {
        !matches!(self, Outcome::Waiting | Outcome::Skipped)
    }

    /// It ended after its work, which ran its checks.
    fn worked(self) -> bool {
        matches!(
            self,
            Outcome::Passed | Outcome::Failed | Outcome::TimedOut | Outcome::LostContact
        )
    }
}

/// How a task's check ended. A check its machine couldn't finish (it timed out, or its disk
/// filled) never counts as one that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckOutcome {
    Passed,
    Failed,
    /// It failed without the change too: a warning, not the work's failure.
    FailsAnyway,
    TimedOut,
    /// Its machine couldn't finish it.
    Stopped,
}

impl CheckOutcome {
    pub const ALL: [CheckOutcome; 5] = [
        CheckOutcome::Passed,
        CheckOutcome::Failed,
        CheckOutcome::FailsAnyway,
        CheckOutcome::TimedOut,
        CheckOutcome::Stopped,
    ];

    pub fn of(check: &CheckResult) -> Self {
        if check.passed {
            return CheckOutcome::Passed;
        }
        if check.timed_out_to_ci {
            return CheckOutcome::TimedOut;
        }
        match check.stop_reason() {
            Some(why) if why.starts_with(&format!("check {} timed out after ", check.name)) => {
                CheckOutcome::TimedOut
            }
            Some(_) => CheckOutcome::Stopped,
            None if check.fails_without_change => CheckOutcome::FailsAnyway,
            None => CheckOutcome::Failed,
        }
    }
}

/// What a task, or an evaluation's run, was for. Production work is kept apart from
/// evaluations, canaries and drift watches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    /// A plan's step, its first try.
    Production,
    /// A plan's step again, in a run the boss resumed by itself.
    AutomaticRetry,
    /// A plan's step again, in a run a person resumed.
    ManualRetry,
    /// An evaluation of the release's build.
    Evaluation,
    /// A deployment's canary of the release.
    Canary,
    /// A drift watch's evaluation of the release.
    Drift,
}

/// What kind of work a task was: its step's own skill (the first it names), else the
/// release's capability, its agent. Never the plan's kind.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Skill(String),
    Capability(String),
}

/// A release's task in the window, as its run recorded it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Task {
    /// Its run, step and task id.
    pub task: Ref,
    /// The plan it was part of: its ID, else the first run of its runs (a run that resumes
    /// another is part of that one's plan).
    pub plan: Ref,
    /// None when its plan's text couldn't be read.
    pub kind: Option<Kind>,
    /// None when it isn't known whether it ran before (a run it resumes can't be read).
    pub purpose: Option<Purpose>,
    pub outcome: Outcome,
    pub ended_unix_ms: u64,
    /// Its wall time in its run, from its ledger; none where that isn't recorded.
    pub duration_ms: Option<u64>,
    /// What its result says it used; none when it said nothing, or the ledger is missing.
    pub usage: Option<Usage>,
    /// Its checks, by name; none when its evidence that would say isn't there.
    pub checks: Option<Vec<(String, CheckOutcome)>>,
}

/// Where a person stepped in on the release's tasks.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Interventions {
    /// Sign-offs after its steps that a person answered (not the boss's model).
    pub sign_offs: Count,
    /// Rounds of changes those sign-offs asked for.
    pub changes_asked: Count,
    /// Its steps run again in a run a person resumed.
    pub manual_retries: Count,
    /// Its steps a person cancelled.
    pub cancellations: Count,
    /// Its steps' tasks a person paused.
    pub pauses: Count,
    /// Its steps' tasks a person moved to another member.
    pub takeovers: Count,
}

/// How long its tasks that ran took: none when any of their times wasn't recorded.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Durations {
    pub total_ms: Option<u64>,
    pub median_ms: Option<u64>,
    /// The tasks whose times were recorded.
    pub refs: Vec<Ref>,
}

/// What its tasks that ran used, as their results said: `recorded` adds up what was said, and
/// a task that said nothing is in `unreported`, never counted as zero.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct UsageTotals {
    pub recorded: Usage,
    pub reported: Count,
    pub unreported: Count,
}

/// An evaluation kind's runs in the window: all, passed, failed and not finished.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct EvalCounts {
    pub runs: Count,
    pub passed: Count,
    pub failed: Count,
    pub unfinished: Count,
}

/// A passed task's time saved against its baseline: none when it has none, or its duration
/// wasn't recorded. Its kind says whether the baseline is its skill's own, or the release's as
/// the fallback.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Saving {
    pub task: Ref,
    pub kind: Option<Kind>,
    pub baseline: Option<Used>,
    pub saved_ms: Option<i64>,
}

/// The time its passed tasks saved, in all (none unless every one is known and the release has
/// a baseline), and each's.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct TimeSaved {
    pub total_ms: Option<i64>,
    pub tasks: Vec<Saving>,
}

/// Whether the release was used in the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Activity {
    Used,
    /// No task, and nothing missing.
    Unused,
    /// No task found, but records are missing that may hold some.
    Unknown,
}

/// A record the metrics needed that couldn't be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GapKind {
    /// The runs folder: no task is known.
    RunsDir,
    /// A run's record: no task count is known.
    Run,
    /// The run a run resumes: whether its steps ran before, or ran at all, isn't known.
    Resumed,
    /// A run's ledger: its tasks' times, usage, pauses, takeovers and changes asked.
    Ledger,
    /// A run's plan text: its tasks' kinds.
    PlanText,
    /// The agent's evaluations.
    Evaluations,
    /// The release itself: which evaluations are of its build.
    Release,
    /// The agent's baselines: the time saved.
    Baselines,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Gap {
    pub kind: GapKind,
    /// The run (or other record) it is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub why: String,
}

/// A release's metrics in a window.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Metrics {
    pub release: ReleaseRef,
    pub window: Window,
    pub activity: Activity,
    /// The runs that could have tasks in the window, which were looked at: what says an unused
    /// release was unused.
    pub scanned: Vec<Ref>,
    /// Its production tasks, retries included.
    pub tasks: Count,
    pub purposes: BTreeMap<Purpose, Count>,
    pub outcomes: BTreeMap<Outcome, Count>,
    pub kinds: Vec<(Kind, Count)>,
    pub plans: Count,
    pub runs: Count,
    /// Used by more than one plan; none when it isn't known.
    pub repeated_use: Option<bool>,
    pub interventions: Interventions,
    pub checks: BTreeMap<CheckOutcome, Count>,
    pub durations: Durations,
    pub usage: UsageTotals,
    /// Its evaluations', canaries' and drift watches' runs, apart from production work.
    pub evaluations: BTreeMap<Purpose, EvalCounts>,
    pub time_saved: TimeSaved,
    pub task_list: Vec<Task>,
    pub gaps: Vec<Gap>,
}

/// What the metrics are made from: runs (with their ledgers) whose tasks could be in the
/// window and the runs they resume, the agent's evaluations, the release's build, its
/// baselines, and what couldn't be read.
#[derive(Debug, Clone, Default)]
pub struct Records {
    pub runs: BTreeMap<String, Run>,
    pub evaluations: Vec<Evaluation>,
    pub build: Option<String>,
    pub baselines: Baselines,
    pub gaps: Vec<Gap>,
}

#[derive(Debug, Clone)]
pub struct Run {
    pub record: RunRecord,
    pub ledger: Option<RunLedger>,
}

/// Release `release`'s metrics in `window`, from `profile`'s records.
pub fn of(profile: &Profile, release: &ReleaseRef, window: Window) -> Metrics {
    let records = read(
        &profile.runs_dir(),
        &FactoryStore::of(profile),
        release,
        window,
    );
    aggregate(release, window, &records)
}

/// The records release `release`'s metrics in `window` are made from: every run in `runs_dir`
/// that could have a task in it, and the runs those resume. A run that started after the
/// window, or whose folder was last written before it, can't. What can't be read is a gap.
pub fn read(
    runs_dir: &Path,
    store: &FactoryStore,
    release: &ReleaseRef,
    window: Window,
) -> Records {
    let mut records = Records::default();
    match std::fs::read_dir(runs_dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => records.gaps.push(Gap {
            kind: GapKind::RunsDir,
            id: None,
            why: format!("reading {}: {e}", runs_dir.display()),
        }),
        Ok(entries) => {
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(e) => {
                        records.gaps.push(Gap {
                            kind: GapKind::RunsDir,
                            id: None,
                            why: format!("reading {}: {e}", runs_dir.display()),
                        });
                        continue;
                    }
                };
                if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                let Ok(id) = entry.file_name().into_string() else {
                    continue;
                };
                if started_ms(&id).is_some_and(|ms| ms >= window.end_unix_ms)
                    || last_written(&entry.path()).is_some_and(|ms| ms < window.start_unix_ms)
                {
                    continue;
                }
                match RunRecord::load(runs_dir, &id) {
                    Ok(record) => {
                        let ledger = RunLedger::load(runs_dir, &id);
                        records.runs.insert(id, Run { record, ledger });
                    }
                    Err(e) => records.gaps.push(Gap {
                        kind: GapKind::Run,
                        id: Some(id),
                        why: format!("{e:#}"),
                    }),
                }
            }
        }
    }
    // The runs they resume, which tell their reused steps from those that ran again.
    let mut wanted: Vec<String> = records
        .runs
        .values()
        .filter_map(|run| run.record.resumes.clone())
        .collect();
    let mut tried = BTreeSet::new();
    while let Some(id) = wanted.pop() {
        if records.runs.contains_key(&id) || !tried.insert(id.clone()) {
            continue;
        }
        if let Ok(record) = RunRecord::load(runs_dir, &id) {
            wanted.extend(record.resumes.clone());
            let ledger = RunLedger::load(runs_dir, &id);
            records.runs.insert(id, Run { record, ledger });
        }
    }
    match store.evaluations(&release.agent) {
        Ok(evaluations) => records.evaluations = evaluations,
        Err(e) => records.gaps.push(Gap {
            kind: GapKind::Evaluations,
            id: Some(release.agent.clone()),
            why: format!("{e:#}"),
        }),
    }
    match crate::factory::release::load(store, &release.agent, &release.version) {
        Ok(found) => records.build = Some(found.manifest.build),
        Err(e) => records.gaps.push(Gap {
            kind: GapKind::Release,
            id: Some(release.to_string()),
            why: format!("{e:#}"),
        }),
    }
    match baselines::load(store, &release.agent) {
        Ok(found) => records.baselines = found,
        Err(e) => records.gaps.push(Gap {
            kind: GapKind::Baselines,
            id: Some(release.agent.clone()),
            why: format!("{e:#}"),
        }),
    }
    records
}

/// When run `id` started, if it is a run id ("YYYYMMDD-HHMMSS-mmm…").
pub(crate) fn started_ms(id: &str) -> Option<u64> {
    let stamp = chrono::NaiveDateTime::parse_from_str(id.get(..15)?, "%Y%m%d-%H%M%S").ok()?;
    let millis: u64 = id.get(16..19)?.parse().ok()?;
    let secs = u64::try_from(stamp.and_utc().timestamp()).ok()?;
    Some(secs * 1000 + millis)
}

/// When a file in folder `dir` was last written; none when it can't be told.
fn last_written(dir: &Path) -> Option<u64> {
    let mut last = None;
    for entry in std::fs::read_dir(dir).ok()? {
        let modified = entry.ok()?.metadata().ok()?.modified().ok()?;
        let ms = modified.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
        last = last.max(Some(ms));
    }
    last
}

/// What is known so far, as gaps are found.
struct Known {
    tasks: bool,
    retries: bool,
    ledgers: bool,
    durations: bool,
    kinds: bool,
    checks: bool,
    plans: bool,
    sign_offs: bool,
    /// Its runs' ledgers, which record pauses, takeovers and changes asked, could be read.
    events: bool,
}

/// Where a step of a run stands against the runs it resumes.
enum Here {
    /// It is a finished step of the run it resumes, reused.
    Reused,
    /// It ran in this run; whether it ran before, if known.
    Ran { before: Option<bool> },
    /// The run it resumes can't be read, and nor can its ledger: it can't be told.
    Unknown,
}

/// Release `release`'s metrics in `window`, from `records`.
pub fn aggregate(release: &ReleaseRef, window: Window, records: &Records) -> Metrics {
    let had = |kind: GapKind| records.gaps.iter().any(|gap| gap.kind == kind);
    let mut gaps = records.gaps.clone();
    let mut known = Known {
        tasks: !had(GapKind::RunsDir) && !had(GapKind::Run),
        retries: true,
        ledgers: true,
        durations: true,
        kinds: true,
        checks: true,
        plans: true,
        sign_offs: true,
        events: true,
    };
    let mut gap = |kind: GapKind, id: &str, why: String| {
        if !gaps
            .iter()
            .any(|g| g.kind == kind && g.id.as_deref() == Some(id))
        {
            gaps.push(Gap {
                kind,
                id: Some(id.to_owned()),
                why,
            });
        }
    };
    let mut tasks = Vec::new();
    let mut scanned = Vec::new();
    let mut sign_offs = Vec::new();
    let mut changes = Vec::new();
    let mut cancellations = Vec::new();
    let mut pauses = Vec::new();
    let mut takeovers = Vec::new();
    let mut asked = BTreeSet::new();
    let mut certain_plans = BTreeSet::new();
    for (id, run) in &records.runs {
        let record = &run.record;
        let ledger = run.ledger.as_ref();
        if touches(record, window) {
            scanned.push(Ref::Run { run: id.clone() });
        }
        let mut own_skills = None;
        for step in record.steps.iter().filter(|s| acts_as(release, s)) {
            let execs = executions(ledger, id, &step.step.id);
            let ended = ended_ms(step, &execs, record);
            if !window.contains(ended) {
                continue;
            }
            let before = match here(records, record, step, ledger.map(|_| !execs.is_empty())) {
                Here::Reused => continue,
                Here::Unknown => {
                    known.tasks = false;
                    gap(
                        GapKind::Resumed,
                        id,
                        format!(
                            "run {id} resumes {}, which can't be read, and has no ledger: its \
                             steps that ran can't be told from those it reused",
                            record.resumes.as_deref().unwrap_or_default()
                        ),
                    );
                    continue;
                }
                Here::Ran { before } => before,
            };
            let purpose = match before {
                Some(false) => Some(Purpose::Production),
                Some(true) if record.automatic_resume.is_some() => Some(Purpose::AutomaticRetry),
                Some(true) => Some(Purpose::ManualRetry),
                None => {
                    known.retries = false;
                    gap(
                        GapKind::Resumed,
                        id,
                        format!(
                            "run {id} resumes {}, which can't be read: whether its steps ran \
                             before isn't known",
                            record.resumes.as_deref().unwrap_or_default()
                        ),
                    );
                    None
                }
            };
            let outcome = Outcome::of_state(&step.state);
            let evidence = evidence_of(&step.state);
            let task_ref = Ref::Task {
                run: id.clone(),
                step: step.step.id.clone(),
                task: evidence
                    .map(|e| e.task_id)
                    .or_else(|| execs.iter().rev().find_map(|e| e.task)),
            };
            let skills = own_skills.get_or_insert_with(|| own_skills_of(record));
            let kind = match skills.as_ref().and_then(|all| all.get(&step.step.id)) {
                Some(own) => Some(match own.first() {
                    Some(skill) => Kind::Skill(skill.clone()),
                    None => Kind::Capability(release.agent.clone()),
                }),
                None => {
                    known.kinds = false;
                    gap(
                        GapKind::PlanText,
                        id,
                        format!("run {id}'s plan text can't be read for its steps' skills"),
                    );
                    None
                }
            };
            let (duration_ms, usage) = match ledger {
                _ if !outcome.ran() => (None, None),
                None => {
                    known.ledgers = false;
                    gap(
                        GapKind::Ledger,
                        id,
                        format!("run {id} has no ledger that can be read"),
                    );
                    (None, None)
                }
                Some(ledger) => {
                    let duration = ledger
                        .steps
                        .get(&step.step.id)
                        .and_then(|s| s.time.get(id))
                        .map(|split| split.wall_ms);
                    known.durations &= duration.is_some();
                    let usage = execs.iter().filter_map(|e| e.usage.as_ref()).fold(
                        None,
                        |all: Option<Usage>, usage| {
                            let mut all = all.unwrap_or_default();
                            all.plus(usage);
                            Some(all)
                        },
                    );
                    (duration, usage)
                }
            };
            let checks = match evidence {
                Some(evidence) => Some(
                    evidence
                        .checks
                        .iter()
                        .map(|c| (c.name.clone(), CheckOutcome::of(c)))
                        .collect(),
                ),
                None if outcome.worked() && !step.step.checks.is_empty() => {
                    known.checks = false;
                    None
                }
                None => Some(Vec::new()),
            };
            // A person's hand in it: the cancellation that ended it.
            if let StepState::Cancelled { by, .. } = &step.state
                && by != "boss"
            {
                cancellations.push(task_ref.clone());
            }
            let (plan, plan_known) = plan_of(records, record);
            if plan_known {
                certain_plans.insert(plan.clone());
            } else {
                known.plans = false;
                gap(
                    GapKind::Resumed,
                    id,
                    format!(
                        "a run that run {id} resumes can't be read: the plan it was part of \
                         isn't known"
                    ),
                );
            }
            tasks.push(Task {
                task: task_ref,
                plan,
                kind,
                purpose,
                outcome,
                ended_unix_ms: ended,
                duration_ms,
                usage,
                checks,
            });
        }

        // The people who stepped in on its steps, each counted when they did, whether or not
        // the step ended in the window or is one this run reused.
        let steps: Vec<&StepRecord> = record
            .steps
            .iter()
            .filter(|s| acts_as(release, s))
            .collect();
        if steps.is_empty() {
            continue;
        }
        match ledger {
            Some(ledger) => {
                for step in &steps {
                    let Some(found) = ledger.steps.get(&step.step.id) else {
                        continue;
                    };
                    for event in found
                        .events
                        .iter()
                        .filter(|e| &e.run == id && window.contains(e.at_unix_ms))
                    {
                        let at = Ref::Event {
                            run: id.clone(),
                            step: step.step.id.clone(),
                            at_unix_ms: event.at_unix_ms,
                        };
                        match (event.kind, event.reason) {
                            (EventKind::Moved, Reason::Owner) => takeovers.push(at),
                            (_, Reason::Paused) => pauses.push(at),
                            _ => {}
                        }
                    }
                }
            }
            None if touches(record, window) => {
                known.events = false;
                gap(
                    GapKind::Ledger,
                    id,
                    format!("run {id} has no ledger that can be read"),
                );
            }
            None => {}
        }
        for sign_off in record.steps.iter().filter(|s| {
            s.step.approve
                && steps
                    .iter()
                    .any(|step| s.step.after.contains(&step.step.id))
        }) {
            if !asked.insert((id.clone(), sign_off.step.id.clone())) {
                continue;
            }
            let answer = evidence_of(&sign_off.state);
            if answer.is_some_and(|e| e.delegated) {
                continue;
            }
            let answers = executions(ledger, id, &sign_off.step.id);
            // Each time it was asked again, after changes it asked for, when they were asked.
            for pair in answers.windows(2) {
                let at = pair[0].ended_unix_ms.unwrap_or(pair[1].placed_unix_ms);
                if window.contains(at) {
                    changes.push(Ref::Task {
                        run: id.clone(),
                        step: sign_off.step.id.clone(),
                        task: pair[1].task,
                    });
                }
            }
            // Only an answer a person gave: one still asked, cancelled, or that never
            // reached them isn't a sign-off.
            let Some(answer) = answer.filter(|e| {
                e.kind == crate::evidence::EvidenceKind::Approval && e.approved.is_some()
            }) else {
                continue;
            };
            if !window.contains(answer.finished_unix.saturating_mul(1000)) {
                continue;
            }
            match here(
                records,
                record,
                sign_off,
                ledger.map(|_| !answers.is_empty()),
            ) {
                Here::Reused => {}
                Here::Unknown => {
                    known.sign_offs = false;
                    gap(
                        GapKind::Resumed,
                        id,
                        format!(
                            "run {id} resumes {}, which can't be read, and has no ledger: its \
                             sign-offs answered in it can't be told from those it reused",
                            record.resumes.as_deref().unwrap_or_default()
                        ),
                    );
                }
                Here::Ran { .. } => sign_offs.push(Ref::Task {
                    run: id.clone(),
                    step: sign_off.step.id.clone(),
                    task: Some(answer.task_id),
                }),
            }
        }
    }

    let refs = |keep: &dyn Fn(&Task) -> bool| -> Vec<Ref> {
        tasks
            .iter()
            .filter(|t| keep(t))
            .map(|t| t.task.clone())
            .collect()
    };
    let all_known = known.tasks;
    let ledgers_known = all_known && known.ledgers;
    let purposes = [
        Purpose::Production,
        Purpose::AutomaticRetry,
        Purpose::ManualRetry,
    ]
    .into_iter()
    .map(|p| {
        let found = refs(&|t| t.purpose == Some(p));
        (p, Count::of(found, all_known && known.retries))
    })
    .collect();
    let outcomes = Outcome::ALL
        .into_iter()
        .map(|o| (o, Count::of(refs(&|t| t.outcome == o), all_known)))
        .collect();
    let mut by_kind: BTreeMap<Kind, Vec<Ref>> = BTreeMap::new();
    for task in &tasks {
        if let Some(kind) = &task.kind {
            by_kind
                .entry(kind.clone())
                .or_default()
                .push(task.task.clone());
        }
    }
    let kinds = by_kind
        .into_iter()
        .map(|(kind, found)| (kind, Count::of(found, all_known && known.kinds)))
        .collect();
    let plans: BTreeSet<Ref> = tasks.iter().map(|t| t.plan.clone()).collect();
    let runs: BTreeSet<String> = tasks
        .iter()
        .filter_map(|t| match &t.task {
            Ref::Task { run, .. } => Some(run.clone()),
            _ => None,
        })
        .collect();
    // A plan known only by a run whose earlier runs can't be read may be another's: it is
    // used more than once only when the plans known for certain say so.
    let plans_known = all_known && known.plans;
    let repeated_use = if certain_plans.len() > 1 {
        Some(true)
    } else {
        plans_known.then_some(false)
    };
    let mut checks: BTreeMap<CheckOutcome, Vec<Ref>> = CheckOutcome::ALL
        .into_iter()
        .map(|c| (c, Vec::new()))
        .collect();
    for task in &tasks {
        if let Ref::Task { run, step, .. } = &task.task {
            for (name, outcome) in task.checks.iter().flatten() {
                checks.entry(*outcome).or_default().push(Ref::Check {
                    run: run.clone(),
                    step: step.clone(),
                    check: name.clone(),
                });
            }
        }
    }
    let checks = checks
        .into_iter()
        .map(|(c, found)| (c, Count::of(found, all_known && known.checks)))
        .collect();
    let ran: Vec<&Task> = tasks.iter().filter(|t| t.outcome.ran()).collect();
    let times: Vec<u64> = ran.iter().filter_map(|t| t.duration_ms).collect();
    let times_known = ledgers_known && known.durations;
    let durations = Durations {
        total_ms: times_known.then(|| times.iter().sum()),
        median_ms: times_known.then(|| baselines::median(&times)).flatten(),
        refs: ran
            .iter()
            .filter(|t| t.duration_ms.is_some())
            .map(|t| t.task.clone())
            .collect(),
    };
    let mut recorded = Usage::default();
    for usage in ran.iter().filter_map(|t| t.usage.as_ref()) {
        recorded.plus(usage);
    }
    let usage = UsageTotals {
        recorded,
        reported: Count::of(
            ran.iter()
                .filter(|t| t.usage.is_some())
                .map(|t| t.task.clone())
                .collect(),
            ledgers_known,
        ),
        unreported: Count::of(
            ran.iter()
                .filter(|t| t.usage.is_none())
                .map(|t| t.task.clone())
                .collect(),
            ledgers_known,
        ),
    };
    let events_known = ledgers_known && known.events;
    let interventions = Interventions {
        sign_offs: Count::of(sign_offs, all_known && known.sign_offs),
        changes_asked: Count::of(changes, events_known),
        manual_retries: Count::of(
            refs(&|t| t.purpose == Some(Purpose::ManualRetry)),
            all_known && known.retries,
        ),
        cancellations: Count::of(cancellations, all_known),
        pauses: Count::of(pauses, events_known),
        takeovers: Count::of(takeovers, events_known),
    };
    let evaluations = evaluations(release, window, records, &had);
    let time_saved = time_saved(
        release,
        &tasks,
        records,
        all_known,
        !had(GapKind::Baselines),
    );
    let activity = if !tasks.is_empty() {
        Activity::Used
    } else if all_known {
        Activity::Unused
    } else {
        Activity::Unknown
    };
    Metrics {
        release: release.clone(),
        window,
        activity,
        scanned,
        tasks: Count::of(tasks.iter().map(|t| t.task.clone()).collect(), all_known),
        purposes,
        outcomes,
        kinds,
        plans: Count::of(plans.into_iter().collect(), plans_known),
        runs: Count::of(
            runs.into_iter().map(|run| Ref::Run { run }).collect(),
            all_known,
        ),
        repeated_use,
        interventions,
        checks,
        durations,
        usage,
        evaluations,
        time_saved,
        task_list: tasks,
        gaps,
    }
}

/// Whether step `step` acted as release `release`.
fn acts_as(release: &ReleaseRef, step: &StepRecord) -> bool {
    release.named_by(step.step.agent.as_deref())
        || release.named_by(evidence_of(&step.state).and_then(|e| e.agent.as_deref()))
}

fn evidence_of(state: &StepState) -> Option<&Evidence> {
    match state {
        StepState::Done { evidence, .. } | StepState::Failed { evidence, .. } => evidence.as_ref(),
        _ => None,
    }
}

/// Step `step`'s placements in run `run`, as its ledger recorded them.
pub(crate) fn executions<'a>(
    ledger: Option<&'a RunLedger>,
    run: &str,
    step: &str,
) -> Vec<&'a Execution> {
    ledger
        .and_then(|l| l.steps.get(step))
        .map(|s| s.executions.iter().filter(|e| e.run == run).collect())
        .unwrap_or_default()
}

/// When a step ended: as its evidence says, else its last placement in its run, else when its
/// run ended (or started, for a run that hasn't).
pub(crate) fn ended_ms(step: &StepRecord, execs: &[&Execution], record: &RunRecord) -> u64 {
    evidence_of(&step.state)
        .map(|e| e.finished_unix.saturating_mul(1000))
        .or_else(|| execs.iter().filter_map(|e| e.ended_unix_ms).max())
        .unwrap_or_else(|| {
            record
                .finished_unix
                .max(record.started_unix)
                .saturating_mul(1000)
        })
}

/// Whether run `record` could have tasks in `window`: it started before its end, and hadn't
/// ended before its start.
fn touches(record: &RunRecord, window: Window) -> bool {
    record.started_unix.saturating_mul(1000) < window.end_unix_ms
        && (record.finished_unix == 0
            || record.finished_unix.saturating_mul(1000) >= window.start_unix_ms)
}

/// Where step `step` of run `record` stands against the run it resumes; `in_ledger` says
/// whether its run's ledger has it placed in this run (none without a ledger).
fn here(records: &Records, record: &RunRecord, step: &StepRecord, in_ledger: Option<bool>) -> Here {
    let Some(earlier) = &record.resumes else {
        return Here::Ran {
            before: Some(false),
        };
    };
    let done = matches!(step.state, StepState::Done { .. });
    match records.runs.get(earlier) {
        Some(earlier) => {
            let same = earlier
                .record
                .steps
                .iter()
                .any(|s| s.step.id == step.step.id && s.state == step.state);
            if done && same {
                Here::Reused
            } else {
                Here::Ran {
                    before: ran_in(records, &earlier.record, &step.step.id),
                }
            }
        }
        None => match in_ledger {
            Some(false) if done => Here::Reused,
            Some(_) => Here::Ran { before: None },
            None => Here::Unknown,
        },
    }
}

/// Whether step `step` was placed in run `record` or a run it resumes; none when a run on the
/// way can't be read.
fn ran_in<'a>(records: &'a Records, record: &'a RunRecord, step: &str) -> Option<bool> {
    let mut record = record;
    let mut seen = BTreeSet::new();
    loop {
        if record
            .steps
            .iter()
            .any(|s| s.step.id == step && Outcome::of_state(&s.state).ran())
        {
            return Some(true);
        }
        let Some(earlier) = &record.resumes else {
            return Some(false);
        };
        if !seen.insert(earlier) {
            return Some(false);
        }
        record = &records.runs.get(earlier)?.record;
    }
}

/// The plan run `record` was part of: the first run of those it resumes, by its plan ID if it
/// had one, and whether that is known. When a run on the way can't be read, it is the plan
/// of the earliest run read, or of the run it resumes, which may itself resume another.
fn plan_of<'a>(records: &'a Records, record: &'a RunRecord) -> (Ref, bool) {
    let mut record = record;
    let mut seen = BTreeSet::new();
    while let Some(earlier) = &record.resumes {
        match records.runs.get(earlier) {
            Some(run) if seen.insert(earlier) => record = &run.record,
            found => {
                let plan = match record.resumes_plan {
                    Some(plan) => Ref::Plan { plan },
                    None => Ref::Run {
                        run: earlier.clone(),
                    },
                };
                return (plan, found.is_some());
            }
        }
    }
    let plan = match record.plan {
        Some(plan) => Ref::Plan { plan },
        None => Ref::Run {
            run: record.id.clone(),
        },
    };
    (plan, true)
}

/// Each step's own skills, as its plan's text names them (a release's skills are added to its
/// steps' when the plan is sent); none when the text doesn't parse.
pub(crate) fn own_skills_of(record: &RunRecord) -> Option<BTreeMap<String, Vec<String>>> {
    let plan = Plan::parse(&record.plan_text).ok()?;
    Some(plan.steps.into_iter().map(|s| (s.id, s.skills)).collect())
}

/// The release's evaluations', canaries' and drift watches' runs that ended in `window`.
fn evaluations(
    release: &ReleaseRef,
    window: Window,
    records: &Records,
    had: &dyn Fn(GapKind) -> bool,
) -> BTreeMap<Purpose, EvalCounts> {
    let mut found: BTreeMap<Purpose, [Vec<Ref>; 4]> = BTreeMap::new();
    let mut unknown = BTreeSet::new();
    if had(GapKind::Evaluations) {
        unknown.extend([Purpose::Evaluation, Purpose::Canary, Purpose::Drift]);
    }
    if records.build.is_none() {
        unknown.insert(Purpose::Evaluation);
    }
    for evaluation in records
        .evaluations
        .iter()
        .filter(|e| e.agent == release.agent)
    {
        let purpose = match &evaluation.canary {
            Some(canary) if canary.version == release.version && canary.drift => Purpose::Drift,
            Some(canary) if canary.version == release.version => Purpose::Canary,
            Some(_) => continue,
            None if records.build.as_ref() == Some(&evaluation.build) => Purpose::Evaluation,
            None => continue,
        };
        for run in &evaluation.runs {
            let at = run
                .finished
                .as_deref()
                .or(evaluation.finished.as_deref())
                .unwrap_or(&evaluation.started);
            let Some(at) = chrono::DateTime::parse_from_rfc3339(at)
                .ok()
                .and_then(|t| u64::try_from(t.timestamp_millis()).ok())
            else {
                unknown.insert(purpose);
                continue;
            };
            if !window.contains(at) {
                continue;
            }
            let found = found.entry(purpose).or_default();
            let at = Ref::EvalRun {
                evaluation: evaluation.id.clone(),
                case: run.case.clone(),
                candidate: run.candidate,
                repetition: run.repetition,
            };
            let which = match (run.state, run.passed) {
                (RunState::Done, true) => 1,
                (RunState::Done, false) => 2,
                _ => 3,
            };
            found[which].push(at.clone());
            found[0].push(at);
        }
    }
    [Purpose::Evaluation, Purpose::Canary, Purpose::Drift]
        .into_iter()
        .map(|purpose| {
            let known = !unknown.contains(&purpose);
            let [runs, passed, failed, unfinished] = found.remove(&purpose).unwrap_or_default();
            (
                purpose,
                EvalCounts {
                    runs: Count::of(runs, known),
                    passed: Count::of(passed, known),
                    failed: Count::of(failed, known),
                    unfinished: Count::of(unfinished, known),
                },
            )
        })
        .collect()
}

/// The time the passed tasks saved, each against its skill's baseline if it has one, else the
/// release's: none where there is neither, or its duration isn't known. The total is known
/// only when every task is (`tasks_known`) and the release has a baseline: one with none saved
/// an unknown time, not none, even in a window without a passed task.
fn time_saved(
    release: &ReleaseRef,
    tasks: &[Task],
    records: &Records,
    tasks_known: bool,
    baselines_known: bool,
) -> TimeSaved {
    let has_baseline = records
        .baselines
        .releases
        .get(&release.version)
        .is_some_and(|set| set.release.is_some() || !set.skills.is_empty());
    let mut total = (tasks_known && baselines_known && has_baseline).then_some(0i64);
    let mut savings = Vec::new();
    for task in tasks.iter().filter(|t| t.outcome == Outcome::Passed) {
        let baseline = match &task.kind {
            _ if !baselines_known => None,
            Some(Kind::Skill(skill)) => records.baselines.pick(&release.version, Some(skill)),
            Some(Kind::Capability(_)) => records.baselines.pick(&release.version, None),
            None => None,
        };
        let saved_ms = baseline
            .as_ref()
            .zip(task.duration_ms)
            .map(|(used, took)| used.baseline.duration_ms() as i64 - took as i64);
        total = total.zip(saved_ms).map(|(all, saved)| all + saved);
        savings.push(Saving {
            task: task.task.clone(),
            kind: task.kind.clone(),
            baseline,
            saved_ms,
        });
    }
    TimeSaved {
        total_ms: total,
        tasks: savings,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::evidence::EvidenceKind;
    use crate::factory::baselines::{Baseline, ReleaseBaselines, Scope, Source};
    use crate::factory::report::CanaryOf;
    use crate::run_ledger::{Event, Split, StepLedger};

    pub(crate) const T0: u64 = 1_800_000_000_000;
    pub(crate) const MIN: u64 = 60_000;
    pub(crate) const HOUR: u64 = 60 * MIN;
    pub(crate) const DAY: u64 = 24 * HOUR;
    pub(crate) const P1: &str = "a @w agent=fin@1.0.0 skill=review Review it\n\
                      b @w agent=fin@1.0.0 Do b\n\
                      c @w agent=fin@1.0.0 Do c\n\
                      d @w agent=fin@1.0.0 Do d\n\
                      ok after a approve @me Fine?\n\
                      e @w Not the release";
    const P2: &str = "x @w agent=fin@1.0.0 skill=triage Triage it\n\
                      y @w agent=fin@2.0.0 Another release\n\
                      z @w Deployed\n\
                      ok2 after x approve @me Fine?";

    pub(crate) fn release() -> ReleaseRef {
        ReleaseRef::new("fin", "1.0.0")
    }

    pub(crate) fn day() -> Window {
        Window::new(T0, T0 + DAY).unwrap()
    }

    pub(crate) fn evidence(task: u64, ended_ms: u64) -> Evidence {
        let key = iroh::SecretKey::generate();
        let mut e = Evidence::new(EvidenceKind::Task, "w", key.public(), key.public(), task);
        e.finished_unix = ended_ms / 1000;
        e
    }

    /// A person's answer to a sign-off.
    fn answer(task: u64, ended_ms: u64, approved: bool) -> Evidence {
        let mut e = evidence(task, ended_ms);
        e.kind = EvidenceKind::Approval;
        e.approved = Some(approved);
        e
    }

    fn check(name: &str, passed: bool, timed_out: bool) -> CheckResult {
        CheckResult {
            name: name.into(),
            command: "cargo test".into(),
            exit_code: (!timed_out).then_some(if passed { 0 } else { 1 }),
            passed,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1_000,
            output: if timed_out {
                "timed out after 600s".into()
            } else {
                String::new()
            },
            cost: None,
        }
    }

    pub(crate) fn done(evidence: Option<Evidence>) -> StepState {
        StepState::Done {
            peer: "w".into(),
            output: "ok".into(),
            evidence,
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        }
    }

    pub(crate) fn failed(
        error: &str,
        evidence: Option<Evidence>,
        machine_stop: Option<&str>,
    ) -> StepState {
        StepState::Failed {
            peer: Some("w".into()),
            error: error.into(),
            evidence,
            verified: false,
            model: None,
            note: None,
            machine_stop: machine_stop.map(str::to_owned),
            judged: None,
        }
    }

    pub(crate) fn record(
        id: &str,
        text: &str,
        states: Vec<(&str, StepState)>,
        from_ms: u64,
    ) -> RunRecord {
        let plan = Plan::parse(text).unwrap();
        let states = states
            .into_iter()
            .map(|(step, state)| (step.to_owned(), state))
            .collect();
        let mut record = RunRecord::new("me", "id", text, &plan, &states, from_ms / 1000);
        record.id = id.into();
        record.finished_unix = (from_ms + 3 * HOUR) / 1000;
        record
    }

    /// A ledger's step in run `run`: its time, and a placement for each of `tasks` ended at
    /// `ended_ms`, the last using `cost` if any.
    pub(crate) fn placed(
        ledger: &mut RunLedger,
        run: &str,
        step: &str,
        wall_ms: u64,
        tasks: &[u64],
        ended_ms: u64,
        cost: Option<f64>,
    ) {
        let s = ledger.steps.entry(step.into()).or_default();
        s.time.insert(
            run.into(),
            Split {
                wall_ms,
                ..Split::default()
            },
        );
        for (i, task) in tasks.iter().enumerate() {
            s.executions.push(Execution {
                run: run.into(),
                task: Some(*task),
                member: "w".into(),
                ended_unix_ms: Some(ended_ms),
                usage: cost.filter(|_| i + 1 == tasks.len()).map(|cost| Usage {
                    cost_usd: Some(cost),
                    ..Usage::default()
                }),
                ..Execution::default()
            });
        }
    }

    fn event(ledger: &mut RunLedger, run: &str, step: &str, at: u64, kind: EventKind, why: Reason) {
        let s: &mut StepLedger = ledger.steps.entry(step.into()).or_default();
        s.events.push(Event {
            run: run.into(),
            at_unix_ms: at,
            kind,
            member: "w".into(),
            reason: why,
        });
    }

    fn stamp(ms: u64) -> String {
        chrono::DateTime::from_timestamp_millis(ms as i64)
            .unwrap()
            .to_rfc3339()
    }

    fn eval(id: &str, agent: &str, build: &str, canary: Option<(&str, bool)>) -> Evaluation {
        let mut e = crate::factory::report::tests::evaluation();
        e.id = id.into();
        e.agent = agent.into();
        e.build = build.into();
        e.started = stamp(T0 + HOUR);
        e.canary = canary.map(|(version, drift)| CanaryOf {
            worker: "fin-w".into(),
            version: version.into(),
            drift,
        });
        e.runs.truncate(1);
        e.runs[0].state = RunState::Done;
        e.runs[0].passed = true;
        e
    }

    fn entered(minutes: u64) -> Baseline {
        Baseline {
            source: Source::Entered {
                duration_ms: minutes * MIN,
            },
            by: "alice".into(),
            at: "2027-01-01T00:00:00Z".into(),
        }
    }

    /// Two plans' runs in the day from `T0`, each resumed once, and a run the day before.
    pub(crate) fn mixed() -> Records {
        let early = T0 - DAY;
        let r0 = record(
            "r0",
            P1,
            vec![("a", done(Some(evidence(1, early + MIN))))],
            early,
        );

        // r1 (plan 1): a passes, b fails, c times out, d loses contact; a's sign-off asked
        // for one round of changes.
        let mut a_done = evidence(11, T0 + 10 * MIN);
        a_done.checks = vec![check("test", true, false), check("lint", false, false)];
        let a = done(Some(a_done));
        let mut c_cut = evidence(13, T0 + 30 * MIN);
        c_cut.checks = vec![check("test", false, true)];
        let timed_out = "cancelled: it took longer than its timeout=30m";
        let gone = "peer went offline";
        let mut r1 = record(
            "r1",
            P1,
            vec![
                ("a", a.clone()),
                ("b", failed("it broke", None, None)),
                ("c", failed(timed_out, Some(c_cut), None)),
                ("d", failed(gone, None, Some(gone))),
                ("ok", done(Some(answer(16, T0 + 50 * MIN, true)))),
                ("e", done(None)),
            ],
            T0 + MIN,
        );
        r1.plan = Some(1);
        let mut l1 = RunLedger::default();
        placed(
            &mut l1,
            "r1",
            "a",
            10 * MIN,
            &[11],
            T0 + 10 * MIN,
            Some(0.5),
        );
        placed(&mut l1, "r1", "b", MIN, &[12], T0 + 20 * MIN, None);
        placed(&mut l1, "r1", "c", MIN, &[13], T0 + 30 * MIN, None);
        placed(&mut l1, "r1", "d", MIN, &[14], T0 + 40 * MIN, None);
        placed(&mut l1, "r1", "ok", MIN, &[15, 16], T0 + 50 * MIN, None);
        placed(&mut l1, "r1", "e", MIN, &[17], T0 + 50 * MIN, None);
        let at = T0 + 15 * MIN;
        event(&mut l1, "r1", "b", at, EventKind::Moved, Reason::Owner);
        event(
            &mut l1,
            "r1",
            "b",
            at + 1,
            EventKind::Cancelled,
            Reason::Paused,
        );
        event(&mut l1, "r1", "b", at + 2, EventKind::Moved, Reason::Boss);

        // r2 resumes r1 by itself: a and its sign-off are reused; b and d pass, and a person
        // cancels c.
        let mut r2 = r1.clone();
        r2.id = "r2".into();
        r2.plan = None;
        r2.resumes = Some("r1".into());
        r2.resumes_plan = Some(1);
        r2.automatic_resume = Some(crate::resume::Automatic {
            try_number: 1,
            message: "w went offline".into(),
            avoid: BTreeMap::new(),
            escalated: BTreeMap::new(),
        });
        for step in &mut r2.steps {
            match step.step.id.as_str() {
                "b" => step.state = done(Some(evidence(22, T0 + 2 * HOUR))),
                "d" => step.state = done(Some(evidence(24, T0 + 2 * HOUR))),
                "c" => {
                    step.state = StepState::Cancelled {
                        peer: None,
                        by: "you".into(),
                        why: None,
                    }
                }
                _ => {}
            }
        }
        let mut l2 = l1.clone();
        placed(&mut l2, "r2", "b", MIN, &[22], T0 + 2 * HOUR, None);
        placed(&mut l2, "r2", "c", MIN, &[23], T0 + 2 * HOUR, None);
        placed(&mut l2, "r2", "d", MIN, &[24], T0 + 2 * HOUR, None);

        // r3 (plan 2): x fails; z is done by the release's deployed worker; y is another
        // release's.
        let mut deployed = evidence(33, T0 + 5 * HOUR);
        deployed.agent = Some("fin@1.0.0".into());
        let mut r3 = record(
            "r3",
            P2,
            vec![
                ("x", failed("wrong", None, None)),
                ("y", done(Some(evidence(32, T0 + 5 * HOUR)))),
                ("z", done(Some(deployed))),
            ],
            T0 + 4 * HOUR,
        );
        r3.plan = Some(2);
        let mut l3 = RunLedger::default();
        placed(&mut l3, "r3", "x", MIN, &[31], T0 + 5 * HOUR, None);
        placed(&mut l3, "r3", "y", MIN, &[32], T0 + 5 * HOUR, None);
        placed(&mut l3, "r3", "z", MIN, &[33], T0 + 5 * HOUR, None);

        // r4: a person resumes r3; x passes, and the boss's model answers its sign-off.
        let mut delegated = evidence(42, T0 + 7 * HOUR);
        delegated.delegated = true;
        let mut r4 = r3.clone();
        r4.id = "r4".into();
        r4.plan = None;
        r4.resumes = Some("r3".into());
        r4.resumes_plan = Some(2);
        for step in &mut r4.steps {
            match step.step.id.as_str() {
                "x" => step.state = done(Some(evidence(41, T0 + 6 * HOUR))),
                "ok2" => step.state = done(Some(delegated.clone())),
                _ => {}
            }
        }
        let mut l4 = l3.clone();
        placed(&mut l4, "r4", "x", MIN, &[41], T0 + 6 * HOUR, Some(0.25));
        placed(&mut l4, "r4", "ok2", MIN, &[42], T0 + 7 * HOUR, None);

        let runs = [
            (r0, None),
            (r1, Some(l1)),
            (r2, Some(l2)),
            (r3, Some(l3)),
            (r4, Some(l4)),
        ]
        .into_iter()
        .map(|(record, ledger)| (record.id.clone(), Run { record, ledger }))
        .collect();

        // Its build's evaluation, a canary and a drift watch of it, and others' that aren't.
        let mut own = eval("ev-own", "fin", "B1", None);
        let mut failing = own.runs[0].clone();
        failing.case = "E2".into();
        failing.passed = false;
        let mut sent = own.runs[0].clone();
        sent.case = "ADV-X".into();
        sent.state = RunState::Sent;
        let mut before = own.runs[0].clone();
        before.case = "E3".into();
        before.finished = Some(stamp(T0 - HOUR));
        own.runs.extend([failing, sent, before]);
        let evaluations = vec![
            own,
            eval("ev-old-build", "fin", "B0", None),
            eval("ev-canary", "fin", "B1", Some(("1.0.0", false))),
            eval("ev-drift", "fin", "B1", Some(("1.0.0", true))),
            eval("ev-other-version", "fin", "B2", Some(("2.0.0", false))),
            eval("ev-other-agent", "fit", "B1", None),
        ];

        let mut baselines = Baselines::default();
        baselines.releases.insert(
            "1.0.0".into(),
            ReleaseBaselines {
                release: Some(entered(3)),
                skills: BTreeMap::from([("review".to_owned(), entered(20))]),
            },
        );
        Records {
            runs,
            evaluations,
            build: Some("B1".into()),
            baselines,
            gaps: Vec::new(),
        }
    }

    fn task(run: &str, step: &str, task: u64) -> Ref {
        Ref::Task {
            run: run.into(),
            step: step.into(),
            task: Some(task),
        }
    }

    fn only(records: &mut Records, run: &str) {
        records.runs.retain(|id, _| id == run);
    }

    /// Issue #3049: a release's tasks are counted once, in the run they ran in, by outcome,
    /// purpose and kind, with the plans and runs that used it, the people who stepped in, its
    /// checks, times and usage, its evaluations apart, and the time it saved; each count
    /// names its records.
    #[test]
    fn a_releases_work_in_a_window_is_counted_once_with_its_evidence() {
        let m = aggregate(&release(), day(), &mixed());
        assert_eq!(m.activity, Activity::Used);
        assert!(m.gaps.is_empty(), "{:?}", m.gaps);
        let scanned = ["r1", "r2", "r3", "r4"].map(|run| Ref::Run { run: run.into() });
        assert_eq!(m.scanned, scanned.to_vec());
        assert_eq!(m.tasks.value, Some(10));
        // Reused steps and another release's aren't counted; a deployed worker's is.
        assert!(!m.tasks.refs.contains(&task("r2", "a", 11)));
        assert!(!m.tasks.refs.contains(&task("r4", "z", 33)));
        assert!(!m.tasks.refs.contains(&task("r3", "y", 32)));
        assert!(m.tasks.refs.contains(&task("r3", "z", 33)));

        let outcome = |o| m.outcomes[&o].value;
        assert_eq!(outcome(Outcome::Passed), Some(5));
        assert_eq!(outcome(Outcome::Failed), Some(2));
        assert_eq!(outcome(Outcome::TimedOut), Some(1));
        assert_eq!(outcome(Outcome::LostContact), Some(1));
        assert_eq!(outcome(Outcome::Cancelled), Some(1));
        assert_eq!(outcome(Outcome::Waiting), Some(0));

        let purpose = |p| m.purposes[&p].value;
        assert_eq!(purpose(Purpose::Production), Some(6));
        assert_eq!(purpose(Purpose::AutomaticRetry), Some(3));
        assert_eq!(purpose(Purpose::ManualRetry), Some(1));
        assert_eq!(
            m.purposes[&Purpose::ManualRetry].refs,
            vec![task("r4", "x", 41)]
        );

        let kinds: Vec<(Kind, Option<u64>)> =
            m.kinds.iter().map(|(k, c)| (k.clone(), c.value)).collect();
        assert_eq!(
            kinds,
            vec![
                (Kind::Skill("review".into()), Some(1)),
                (Kind::Skill("triage".into()), Some(2)),
                (Kind::Capability("fin".into()), Some(7)),
            ]
        );
        assert_eq!(
            m.plans.refs,
            vec![Ref::Plan { plan: 1 }, Ref::Plan { plan: 2 }]
        );
        assert_eq!(m.repeated_use, Some(true));
        assert_eq!(m.runs.value, Some(4));

        let i = &m.interventions;
        assert_eq!(i.sign_offs.refs, vec![task("r1", "ok", 16)]);
        assert_eq!(i.sign_offs.value, Some(1));
        assert_eq!(i.changes_asked.refs, vec![task("r1", "ok", 16)]);
        assert_eq!(i.manual_retries.value, Some(1));
        assert_eq!(i.cancellations.refs, vec![task("r2", "c", 23)]);
        assert_eq!(i.pauses.value, Some(1));
        assert_eq!(i.takeovers.value, Some(1));

        let check = |c| m.checks[&c].value;
        assert_eq!(check(CheckOutcome::Passed), Some(1));
        assert_eq!(check(CheckOutcome::Failed), Some(1));
        assert_eq!(check(CheckOutcome::TimedOut), Some(1));
        let timed_out = Ref::Check {
            run: "r1".into(),
            step: "c".into(),
            check: "test".into(),
        };
        assert_eq!(m.checks[&CheckOutcome::TimedOut].refs, vec![timed_out]);

        assert_eq!(m.durations.total_ms, Some(19 * MIN));
        assert_eq!(m.durations.median_ms, Some(MIN));
        assert_eq!(m.usage.recorded.cost_usd, Some(0.75));
        assert_eq!(m.usage.reported.value, Some(2));
        assert_eq!(m.usage.unreported.value, Some(8));

        let evals = |p| {
            let e = &m.evaluations[&p];
            [&e.runs, &e.passed, &e.failed, &e.unfinished].map(|c| c.value)
        };
        assert_eq!(
            evals(Purpose::Evaluation),
            [Some(3), Some(1), Some(1), Some(1)]
        );
        assert_eq!(evals(Purpose::Canary), [Some(1), Some(1), Some(0), Some(0)]);
        assert_eq!(evals(Purpose::Drift), [Some(1), Some(1), Some(0), Some(0)]);
        let canaries = &m.evaluations[&Purpose::Canary].runs.refs;
        assert!(
            canaries
                .iter()
                .all(|r| matches!(r, Ref::EvalRun { evaluation, .. } if evaluation == "ev-canary"))
        );

        // a saved 10 minutes against review's 20; the other four 2 each against the
        // release's 3.
        assert_eq!(m.time_saved.total_ms, Some(18 * MIN as i64));
        assert_eq!(m.time_saved.tasks.len(), 5);
        let a = &m.time_saved.tasks[0];
        assert_eq!(a.task, task("r1", "a", 11));
        assert_eq!(a.saved_ms, Some(10 * MIN as i64));
        let review = Scope::Skill {
            skill: "review".into(),
        };
        assert_eq!(a.baseline.as_ref().map(|used| &used.scope), Some(&review));
    }

    /// Issue #3049: a window the release did nothing in reads as unused, its zeros known, and
    /// names the runs it looked at; a window only one plan used it in isn't repeated use.
    #[test]
    fn a_window_without_tasks_is_unused_and_names_the_runs_it_looked_at() {
        let quiet = Window::new(T0, T0 + 5 * MIN).unwrap();
        let m = aggregate(&release(), quiet, &mixed());
        assert_eq!(m.activity, Activity::Unused);
        let scanned = vec![Ref::Run { run: "r1".into() }, Ref::Run { run: "r2".into() }];
        assert_eq!(m.scanned, scanned);
        assert_eq!(m.tasks.value, Some(0));
        assert_eq!(m.outcomes[&Outcome::Passed].value, Some(0));
        assert_eq!(m.plans.value, Some(0));
        assert_eq!(m.repeated_use, Some(false));
        assert_eq!(m.durations.total_ms, Some(0));
        assert_eq!(m.time_saved.total_ms, Some(0));

        let once = Window::new(T0 + 4 * HOUR, T0 + 8 * HOUR).unwrap();
        let m = aggregate(&release(), once, &mixed());
        assert_eq!(m.tasks.value, Some(3));
        assert_eq!(m.plans.refs, vec![Ref::Plan { plan: 2 }]);
        assert_eq!(m.repeated_use, Some(false));
        assert!(Window::new(T0, T0).is_err());
    }

    /// Issue #3049: what couldn't be read makes the counts that need it unknown, never zero,
    /// and a gap says what is missing.
    #[test]
    fn missing_records_make_their_counts_unknown_never_zero() {
        let gap = |kind, id: Option<&str>| Gap {
            kind,
            id: id.map(str::to_owned),
            why: "unreadable".into(),
        };
        let kinds = |m: &Metrics| m.gaps.iter().map(|g| g.kind).collect::<Vec<_>>();

        // A run that can't be read: what was found is named, but no count is known.
        let mut records = mixed();
        records.gaps.push(gap(GapKind::Run, Some("r9")));
        let m = aggregate(&release(), day(), &records);
        assert_eq!(m.activity, Activity::Used);
        assert_eq!(m.tasks.value, None);
        assert_eq!(m.tasks.refs.len(), 10);
        assert_eq!(m.outcomes[&Outcome::Passed].value, None);
        assert_eq!(m.interventions.sign_offs.value, None);
        assert_eq!(m.time_saved.total_ms, None);
        // Each found task's saving is still known against its baseline: only the total isn't.
        assert_eq!(m.time_saved.tasks[0].task, task("r1", "a", 11));
        assert_eq!(m.time_saved.tasks[0].saved_ms, Some(10 * MIN as i64));
        assert!(m.time_saved.tasks.iter().all(|t| t.baseline.is_some()));
        assert_eq!(m.repeated_use, Some(true));

        // No runs folder, and nothing found: unknown, not unused.
        let none = Records {
            gaps: vec![gap(GapKind::RunsDir, None)],
            ..Records::default()
        };
        let m = aggregate(&release(), day(), &none);
        assert_eq!(m.activity, Activity::Unknown);
        assert_eq!(m.tasks.value, None);
        assert_eq!(m.repeated_use, None);
        assert_eq!(m.time_saved.total_ms, None);

        // A resume whose earlier run is gone: its ledger tells what it reused from what ran,
        // but not whether that ran before; without its ledger, nothing is known.
        let mut records = mixed();
        only(&mut records, "r2");
        let m = aggregate(&release(), day(), &records);
        assert_eq!(m.tasks.value, Some(3));
        assert_eq!(m.purposes[&Purpose::AutomaticRetry].value, None);
        assert!(m.task_list.iter().all(|t| t.purpose.is_none()));
        assert_eq!(kinds(&m), vec![GapKind::Resumed]);
        records.runs.get_mut("r2").unwrap().ledger = None;
        let m = aggregate(&release(), day(), &records);
        assert_eq!(m.activity, Activity::Unknown);
        assert_eq!(m.tasks.value, None);
        assert_eq!(m.outcomes[&Outcome::Passed].value, None);
        assert_eq!(m.interventions.sign_offs.value, None);
        assert_eq!(m.interventions.pauses.value, None);
        assert_eq!(kinds(&m), vec![GapKind::Resumed, GapKind::Ledger]);

        // A run without its ledger: its tasks are known; their times, usage, pauses,
        // takeovers and changes asked aren't.
        let mut records = mixed();
        only(&mut records, "r1");
        records.runs.get_mut("r1").unwrap().ledger = None;
        let m = aggregate(&release(), day(), &records);
        assert_eq!(m.tasks.value, Some(4));
        assert_eq!(m.interventions.sign_offs.value, Some(1));
        assert_eq!(m.durations.total_ms, None);
        assert_eq!(m.usage.reported.value, None);
        assert_eq!(m.interventions.pauses.value, None);
        assert_eq!(m.interventions.takeovers.value, None);
        assert_eq!(m.interventions.changes_asked.value, None);
        assert_eq!(m.time_saved.total_ms, None);
        assert_eq!(kinds(&m), vec![GapKind::Ledger]);

        // A plan text that doesn't parse: kinds aren't known.
        let mut records = mixed();
        only(&mut records, "r1");
        records.runs.get_mut("r1").unwrap().record.plan_text = "// only a comment".into();
        let m = aggregate(&release(), day(), &records);
        assert!(m.kinds.is_empty());
        assert!(m.task_list.iter().all(|t| t.kind.is_none()));
        assert_eq!(m.time_saved.total_ms, None);
        assert_eq!(kinds(&m), vec![GapKind::PlanText]);

        // A worked task with checks whose evidence is gone: checks aren't known.
        let mut records = mixed();
        only(&mut records, "r1");
        let r1 = &mut records.runs.get_mut("r1").unwrap().record;
        let b = r1.steps.iter_mut().find(|s| s.step.id == "b").unwrap();
        b.step.checks = vec!["test".into()];
        let m = aggregate(&release(), day(), &records);
        assert_eq!(m.checks[&CheckOutcome::Passed].value, None);
        assert_eq!(m.checks[&CheckOutcome::Passed].refs.len(), 1);

        // Evaluations, the release's build and its baselines.
        let mut records = mixed();
        records.gaps.push(gap(GapKind::Evaluations, Some("fin")));
        records.gaps.push(gap(GapKind::Baselines, Some("fin")));
        let m = aggregate(&release(), day(), &records);
        assert_eq!(m.tasks.value, Some(10));
        assert_eq!(m.evaluations[&Purpose::Canary].runs.value, None);
        assert_eq!(m.time_saved.total_ms, None);
        assert!(m.time_saved.tasks.iter().all(|t| t.saved_ms.is_none()));
        let mut records = mixed();
        records.build = None;
        let m = aggregate(&release(), day(), &records);
        assert_eq!(m.evaluations[&Purpose::Evaluation].runs.value, None);
        assert_eq!(m.evaluations[&Purpose::Canary].runs.value, Some(1));

        // No baseline: no task's saving, and so no total, is known.
        let mut records = mixed();
        records.baselines = Baselines::default();
        let m = aggregate(&release(), day(), &records);
        assert_eq!(m.time_saved.total_ms, None);
        assert!(m.time_saved.tasks.iter().all(|t| t.baseline.is_none()));
    }

    /// Issue #3049: the people who stepped in are counted when they did, not when the task
    /// they stepped in on ended, and a run that reused that task still counts what was done in
    /// it; a sign-off counts only once a person answered it, approving or rejecting, never
    /// while it is still asked, cancelled or never reached them.
    #[test]
    fn people_are_counted_when_they_stepped_in_and_only_for_answers_a_person_gave() {
        // b was taken over and paused at 15 minutes, and ended at 20.
        let narrow = Window::new(T0 + 15 * MIN, T0 + 16 * MIN).unwrap();
        let m = aggregate(&release(), narrow, &mixed());
        assert_eq!(m.tasks.value, Some(0));
        assert_eq!(m.interventions.pauses.value, Some(1));
        assert_eq!(m.interventions.takeovers.value, Some(1));
        // a ended at 10 minutes; its sign-off was answered at 50, after a round of changes.
        let later = Window::new(T0 + 20 * MIN, T0 + DAY).unwrap();
        let m = aggregate(&release(), later, &mixed());
        assert!(!m.tasks.refs.contains(&task("r1", "a", 11)));
        assert!(m.tasks.refs.contains(&task("r1", "b", 12)));
        let i = &m.interventions;
        assert_eq!((i.pauses.value, i.takeovers.value), (Some(0), Some(0)));
        assert_eq!(i.sign_offs.refs, vec![task("r1", "ok", 16)]);
        assert_eq!(i.changes_asked.refs, vec![task("r1", "ok", 16)]);

        // r1's sign-off is still asked when r2 resumes it, which reuses a; r2's answer counts.
        let sign_off = |records: &mut Records, run: &str, state: StepState| {
            let record = &mut records.runs.get_mut(run).unwrap().record;
            let step = record.steps.iter_mut().find(|s| s.step.id == "ok").unwrap();
            step.state = state;
        };
        let asked = StepState::Running {
            peer: "me".into(),
            progress: None,
        };
        let mut records = mixed();
        sign_off(&mut records, "r1", asked.clone());
        sign_off(
            &mut records,
            "r2",
            failed(
                "Rejected by me",
                Some(answer(26, T0 + 2 * HOUR, false)),
                None,
            ),
        );
        let l2 = records.runs.get_mut("r2").unwrap().ledger.as_mut().unwrap();
        placed(l2, "r2", "ok", MIN, &[26], T0 + 2 * HOUR, None);
        let m = aggregate(&release(), day(), &records);
        assert!(!m.tasks.refs.contains(&task("r2", "a", 11)), "a is reused");
        assert_eq!(m.interventions.sign_offs.refs, vec![task("r2", "ok", 26)]);
        assert_eq!(m.interventions.sign_offs.value, Some(1));

        // Still asked, cancelled, or failed before it reached a person: none is a sign-off.
        let cancelled = StepState::Cancelled {
            peer: None,
            by: "you".into(),
            why: None,
        };
        for state in [asked, cancelled, failed("me can't be reached", None, None)] {
            let mut records = mixed();
            sign_off(&mut records, "r1", state.clone());
            sign_off(&mut records, "r2", state);
            let m = aggregate(&release(), day(), &records);
            assert_eq!(m.interventions.sign_offs.value, Some(0), "{m:?}");
        }
    }

    /// Issue #3049: a run whose earlier runs can't be read may be part of another plan than
    /// the one it names: the plans aren't known, nor whether more than one used the release.
    #[test]
    fn a_plan_known_only_past_a_run_that_cant_be_read_is_unknown() {
        let mut records = mixed();
        records.runs.remove("r1");
        let m = aggregate(&release(), day(), &records);
        assert_eq!(m.plans.value, None);
        assert!(m.plans.refs.contains(&Ref::Plan { plan: 1 }), "{m:?}");
        assert!(m.plans.refs.contains(&Ref::Plan { plan: 2 }), "{m:?}");
        assert_eq!(m.repeated_use, None, "plan 1 may be plan 2's");
        assert!(m.gaps.iter().any(|g| g.kind == GapKind::Resumed));

        let m = aggregate(&release(), day(), &mixed());
        assert_eq!(m.plans.value, Some(2));
        assert_eq!(m.repeated_use, Some(true));
    }

    /// The known mixed workload of #3049 over three days from `T0`, as release `release`'s
    /// records. fin@1.0.0 serves plans 10, 11 and 12; fin@2.0.0 plans 10 and 12.
    /// - Day 1: run a1 (plan 10): rev passes, fix fails, make times out, trial (2.0.0) passes.
    ///   a2 resumes it by itself: fix and make pass. b1 (plan 11): rev loses contact.
    /// - Day 2: b2, which a person resumed from b1: rev passes. c1 (plan 12): make passes, trial
    ///   fails.
    /// - Day 3: d1 runs, but none of its steps is either release's: no recorded work.
    ///
    /// Build B1's evaluation (one run passed, one failed) ends on day 1, a canary of 1.0.0 and
    /// build B2's evaluation on day 2. fin@1.0.0 has a release baseline of 5 minutes and one of
    /// 30 for skill review, none for triage; fin@2.0.0 has none.
    fn workload(release: &ReleaseRef) -> Records {
        const PA: &str = "rev @w agent=fin@1.0.0 skill=review Review it\n\
                          fix @w agent=fin@1.0.0 skill=triage Fix it\n\
                          make @w agent=fin@1.0.0 Make it\n\
                          trial @w agent=fin@2.0.0 Try the new one";
        const PB: &str = "rev @w agent=fin@1.0.0 skill=review Review it";
        const PC: &str = "make @w agent=fin@1.0.0 Make it\n\
                          trial @w agent=fin@2.0.0 Try the new one";
        const PD: &str = "other @w Not either release";
        let passed = |task, at| done(Some(evidence(task, at)));
        let timed_out = "cancelled: it took longer than its timeout=30m";
        let gone = "peer went offline";
        let ledger = |run: &str, steps: &[(&str, u64, u64, u64)], from: Option<&RunLedger>| {
            let mut ledger = from.cloned().unwrap_or_default();
            ledger.run = run.into();
            for (step, wall, task, ended) in steps {
                placed(&mut ledger, run, step, wall * MIN, &[*task], *ended, None);
            }
            ledger
        };

        let mut a1 = record(
            "a1",
            PA,
            vec![
                ("rev", passed(101, T0 + 70 * MIN)),
                ("fix", failed("it broke", None, None)),
                ("make", failed(timed_out, None, None)),
                ("trial", passed(104, T0 + 90 * MIN)),
            ],
            T0 + HOUR,
        );
        a1.plan = Some(10);
        let l_a1 = ledger(
            "a1",
            &[
                ("rev", 10, 101, T0 + 70 * MIN),
                ("fix", 2, 102, T0 + 80 * MIN),
                ("make", 30, 103, T0 + 110 * MIN),
                ("trial", 4, 104, T0 + 90 * MIN),
            ],
            None,
        );
        let mut a2 = a1.clone();
        a2.id = "a2".into();
        a2.plan = None;
        a2.resumes = Some("a1".into());
        a2.resumes_plan = Some(10);
        a2.started_unix = (T0 + 5 * HOUR) / 1000;
        a2.finished_unix = (T0 + 8 * HOUR) / 1000;
        a2.automatic_resume = Some(crate::resume::Automatic {
            try_number: 1,
            message: "fix failed".into(),
            avoid: BTreeMap::new(),
            escalated: BTreeMap::new(),
        });
        for step in &mut a2.steps {
            match step.step.id.as_str() {
                "fix" => step.state = passed(201, T0 + 330 * MIN),
                "make" => step.state = passed(202, T0 + 6 * HOUR),
                _ => {}
            }
        }
        let l_a2 = ledger(
            "a2",
            &[
                ("fix", 3, 201, T0 + 330 * MIN),
                ("make", 4, 202, T0 + 6 * HOUR),
            ],
            Some(&l_a1),
        );

        let mut b1 = record(
            "b1",
            PB,
            vec![("rev", failed(gone, None, Some(gone)))],
            T0 + 10 * HOUR,
        );
        b1.plan = Some(11);
        let l_b1 = ledger("b1", &[("rev", 20, 301, T0 + 11 * HOUR)], None);
        let mut b2 = b1.clone();
        b2.id = "b2".into();
        b2.plan = None;
        b2.resumes = Some("b1".into());
        b2.resumes_plan = Some(11);
        b2.started_unix = (T0 + DAY + HOUR) / 1000;
        b2.finished_unix = (T0 + DAY + 4 * HOUR) / 1000;
        b2.steps[0].state = passed(401, T0 + DAY + 2 * HOUR);
        let l_b2 = ledger("b2", &[("rev", 15, 401, T0 + DAY + 2 * HOUR)], Some(&l_b1));

        let mut c1 = record(
            "c1",
            PC,
            vec![
                ("make", passed(501, T0 + DAY + 210 * MIN)),
                ("trial", failed("wrong", None, None)),
            ],
            T0 + DAY + 3 * HOUR,
        );
        c1.plan = Some(12);
        let l_c1 = ledger(
            "c1",
            &[
                ("make", 2, 501, T0 + DAY + 210 * MIN),
                ("trial", 6, 502, T0 + DAY + 220 * MIN),
            ],
            None,
        );
        let mut d1 = record(
            "d1",
            PD,
            vec![("other", passed(601, T0 + 2 * DAY + 2 * HOUR))],
            T0 + 2 * DAY + HOUR,
        );
        d1.plan = Some(13);
        let l_d1 = ledger("d1", &[("other", 5, 601, T0 + 2 * DAY + 2 * HOUR)], None);

        let runs = [
            (a1, l_a1),
            (a2, l_a2),
            (b1, l_b1),
            (b2, l_b2),
            (c1, l_c1),
            (d1, l_d1),
        ]
        .into_iter()
        .map(|(record, ledger)| {
            let run = Run {
                record,
                ledger: Some(ledger),
            };
            (run.record.id.clone(), run)
        })
        .collect();

        let at = |e: &mut Evaluation, ms: u64| e.started = stamp(ms);
        let mut b1_eval = eval("ev-b1", "fin", "B1", None);
        let mut failing = b1_eval.runs[0].clone();
        failing.case = "E2".into();
        failing.passed = false;
        b1_eval.runs.push(failing);
        at(&mut b1_eval, T0 + 12 * HOUR);
        let mut canary = eval("ev-canary", "fin", "B1", Some(("1.0.0", false)));
        at(&mut canary, T0 + DAY + 5 * HOUR);
        let mut b2_eval = eval("ev-b2", "fin", "B2", None);
        at(&mut b2_eval, T0 + DAY + 6 * HOUR);

        let mut baselines = Baselines::default();
        baselines.releases.insert(
            "1.0.0".into(),
            ReleaseBaselines {
                release: Some(entered(5)),
                skills: BTreeMap::from([("review".to_owned(), entered(30))]),
            },
        );
        let build = if release.version == "1.0.0" {
            "B1"
        } else {
            "B2"
        };
        Records {
            runs,
            evaluations: vec![b1_eval, canary, b2_eval],
            build: Some(build.into()),
            baselines,
            gaps: Vec::new(),
        }
    }

    /// A count's name, the count, and the kind of ref it must name.
    type Named<'a> = (String, &'a Count, &'a dyn Fn(&Ref) -> bool);

    /// Every count of `m`, by name, with its refs' kind: a count that is known names as many
    /// refs as its value, each of that kind.
    fn counts_carry_their_evidence(m: &Metrics) {
        let is_task = |r: &Ref| matches!(r, Ref::Task { .. });
        let is_plan = |r: &Ref| matches!(r, Ref::Plan { .. } | Ref::Run { .. });
        let is_run = |r: &Ref| matches!(r, Ref::Run { .. });
        let is_check = |r: &Ref| matches!(r, Ref::Check { .. });
        let is_event = |r: &Ref| matches!(r, Ref::Event { .. });
        let is_eval = |r: &Ref| matches!(r, Ref::EvalRun { .. });
        let mut all: Vec<Named<'_>> = vec![
            ("tasks".into(), &m.tasks, &is_task),
            ("plans".into(), &m.plans, &is_plan),
            ("runs".into(), &m.runs, &is_run),
            ("sign_offs".into(), &m.interventions.sign_offs, &is_task),
            ("changes".into(), &m.interventions.changes_asked, &is_task),
            ("manual".into(), &m.interventions.manual_retries, &is_task),
            ("cancels".into(), &m.interventions.cancellations, &is_task),
            ("pauses".into(), &m.interventions.pauses, &is_event),
            ("takeovers".into(), &m.interventions.takeovers, &is_event),
            ("reported".into(), &m.usage.reported, &is_task),
            ("unreported".into(), &m.usage.unreported, &is_task),
        ];
        for (purpose, count) in &m.purposes {
            all.push((format!("{purpose:?}"), count, &is_task));
        }
        for (outcome, count) in &m.outcomes {
            all.push((format!("{outcome:?}"), count, &is_task));
        }
        for (kind, count) in &m.kinds {
            all.push((format!("{kind:?}"), count, &is_task));
        }
        for (outcome, count) in &m.checks {
            all.push((format!("check {outcome:?}"), count, &is_check));
        }
        for (purpose, e) in &m.evaluations {
            for count in [&e.runs, &e.passed, &e.failed, &e.unfinished] {
                all.push((format!("eval {purpose:?}"), count, &is_eval));
            }
        }
        for (name, count, kind) in all {
            if let Some(value) = count.value {
                assert_eq!(count.refs.len() as u64, value, "{name}: {count:?}");
            }
            assert!(count.refs.iter().all(kind), "{name}: {:?}", count.refs);
        }
        assert!(m.durations.refs.iter().all(is_task));
        assert!(m.time_saved.tasks.iter().all(|s| is_task(&s.task)));
    }

    /// Issue #3049: the known mixed workload's totals, exact for each release and window. A
    /// release reused by three plans; retries, evaluations and canaries apart from production
    /// work; timed-out and lost-contact tasks never failed; an empty day that is unused, not
    /// unknown, and missing records that are unknown; time saved only against a baseline, a
    /// skill's for that skill's tasks and the release's for the others; every count naming
    /// its evidence.
    #[test]
    fn a_known_mixed_workloads_totals_are_exact_for_each_release_and_window() {
        let v1 = ReleaseRef::new("fin", "1.0.0");
        let v2 = ReleaseRef::new("fin", "2.0.0");
        let day = |n: u64| Window::new(T0 + n * DAY, T0 + (n + 1) * DAY).unwrap();
        let span = Window::new(T0, T0 + 3 * DAY).unwrap();
        let metrics = |release: &ReleaseRef, window| {
            let m = aggregate(release, window, &workload(release));
            assert!(m.gaps.is_empty(), "{:?}", m.gaps);
            counts_carry_their_evidence(&m);
            m
        };
        let values = |m: &Metrics| {
            let outcome = |o| m.outcomes[&o].value.unwrap();
            let purpose = |p| m.purposes[&p].value.unwrap();
            [
                m.tasks.value.unwrap(),
                outcome(Outcome::Passed),
                outcome(Outcome::Failed),
                outcome(Outcome::TimedOut),
                outcome(Outcome::LostContact),
                purpose(Purpose::Production),
                purpose(Purpose::AutomaticRetry),
                purpose(Purpose::ManualRetry),
                m.plans.value.unwrap(),
                m.runs.value.unwrap(),
            ]
        };
        let plans = |ids: &[u64]| {
            ids.iter()
                .map(|&plan| Ref::Plan { plan })
                .collect::<Vec<_>>()
        };
        let evals = |m: &Metrics, p| {
            let e = &m.evaluations[&p];
            [&e.runs, &e.passed, &e.failed, &e.unfinished].map(|c| c.value.unwrap())
        };
        let saved = |m: &Metrics, run: &str, step: &str| {
            let s = m
                .time_saved
                .tasks
                .iter()
                .find(|s| matches!(&s.task, Ref::Task { run: r, step: st, .. } if r == run && st == step))
                .unwrap_or_else(|| panic!("{run}:{step} in {:?}", m.time_saved));
            (s.baseline.as_ref().map(|b| b.scope.clone()), s.saved_ms)
        };
        let review = Some(Scope::Skill {
            skill: "review".into(),
        });
        let mins = |n: i64| Some(n * MIN as i64);

        // fin@1.0.0, day 1: four first tries, of which one failed, one timed out and one lost
        // contact, and two automatic retries that passed.
        let m = metrics(&v1, day(0));
        assert_eq!(m.activity, Activity::Used);
        //                tasks pass fail time lost prod auto manual plans runs
        assert_eq!(values(&m), [6, 3, 1, 1, 1, 4, 2, 0, 2, 3]);
        assert_eq!(
            m.purposes[&Purpose::Production].refs,
            vec![
                task("a1", "rev", 101),
                task("a1", "fix", 102),
                task("a1", "make", 103),
                task("b1", "rev", 301),
            ]
        );
        assert_eq!(
            m.purposes[&Purpose::AutomaticRetry].refs,
            vec![task("a2", "fix", 201), task("a2", "make", 202)]
        );
        // Timed out and lost contact are each their own, never failed.
        assert_eq!(
            m.outcomes[&Outcome::Failed].refs,
            vec![task("a1", "fix", 102)]
        );
        assert_eq!(
            m.outcomes[&Outcome::TimedOut].refs,
            vec![task("a1", "make", 103)]
        );
        assert_eq!(
            m.outcomes[&Outcome::LostContact].refs,
            vec![task("b1", "rev", 301)]
        );
        assert_eq!(m.plans.refs, plans(&[10, 11]));
        assert_eq!(m.repeated_use, Some(true));
        assert_eq!(m.durations.total_ms, Some(69 * MIN));
        // The evaluation of its build stays out of its tasks.
        assert_eq!(evals(&m, Purpose::Evaluation), [2, 1, 1, 0]);
        assert_eq!(evals(&m, Purpose::Canary), [0, 0, 0, 0]);
        // Review's own baseline (30) for rev; triage has none, so fix falls back to the
        // release's (5), as make does with no skill.
        assert_eq!(saved(&m, "a1", "rev"), (review.clone(), mins(20)));
        assert_eq!(saved(&m, "a2", "fix"), (Some(Scope::Release), mins(2)));
        assert_eq!(saved(&m, "a2", "make"), (Some(Scope::Release), mins(1)));
        assert_eq!(m.time_saved.tasks.len(), 3);
        assert_eq!(m.time_saved.total_ms, mins(23));

        // fin@1.0.0, day 2: a manual retry and a first try, both passed, and a canary.
        let m = metrics(&v1, day(1));
        assert_eq!(values(&m), [2, 2, 0, 0, 0, 1, 0, 1, 2, 2]);
        assert_eq!(
            m.purposes[&Purpose::Production].refs,
            vec![task("c1", "make", 501)]
        );
        assert_eq!(
            m.interventions.manual_retries.refs,
            vec![task("b2", "rev", 401)]
        );
        assert_eq!(m.plans.refs, plans(&[11, 12]));
        assert_eq!(m.repeated_use, Some(true));
        assert_eq!(m.durations.total_ms, Some(17 * MIN));
        assert_eq!(evals(&m, Purpose::Evaluation), [0, 0, 0, 0]);
        assert_eq!(evals(&m, Purpose::Canary), [1, 1, 0, 0]);
        assert_eq!(saved(&m, "b2", "rev"), (review, mins(15)));
        assert_eq!(saved(&m, "c1", "make"), (Some(Scope::Release), mins(3)));
        assert_eq!(m.time_saved.total_ms, mins(18));

        // fin@1.0.0, day 3: d1 ran, but not as it: no recorded work, known as such.
        let m = metrics(&v1, day(2));
        assert_eq!(m.activity, Activity::Unused);
        assert_eq!(m.scanned, vec![Ref::Run { run: "d1".into() }]);
        assert_eq!(values(&m), [0; 10]);
        assert_eq!(m.repeated_use, Some(false));
        assert_eq!(m.durations.total_ms, Some(0));
        assert_eq!(evals(&m, Purpose::Evaluation), [0, 0, 0, 0]);
        assert_eq!(m.time_saved.total_ms, Some(0));

        // fin@1.0.0, all three days: the days' sums, used by all three plans.
        let m = metrics(&v1, span);
        assert_eq!(values(&m), [8, 5, 1, 1, 1, 5, 2, 1, 3, 5]);
        assert_eq!(m.plans.refs, plans(&[10, 11, 12]));
        assert_eq!(m.durations.total_ms, Some(86 * MIN));
        assert_eq!(evals(&m, Purpose::Evaluation), [2, 1, 1, 0]);
        assert_eq!(evals(&m, Purpose::Canary), [1, 1, 0, 0]);
        assert_eq!(m.time_saved.total_ms, mins(41));

        // fin@2.0.0: one plan a day, its task a2 reused not counted again, and no baseline at
        // all, so its time saved is unknown.
        let m = metrics(&v2, day(0));
        assert_eq!(values(&m), [1, 1, 0, 0, 0, 1, 0, 0, 1, 1]);
        assert_eq!(m.tasks.refs, vec![task("a1", "trial", 104)]);
        assert_eq!(m.repeated_use, Some(false));
        assert_eq!(evals(&m, Purpose::Evaluation), [0, 0, 0, 0]);
        assert_eq!(saved(&m, "a1", "trial"), (None, None));
        assert_eq!(m.time_saved.total_ms, None);
        let m = metrics(&v2, day(1));
        assert_eq!(values(&m), [1, 0, 1, 0, 0, 1, 0, 0, 1, 1]);
        assert_eq!(evals(&m, Purpose::Evaluation), [1, 1, 0, 0]);
        assert_eq!(evals(&m, Purpose::Canary), [0, 0, 0, 0]);
        // No task passed, but with no baseline its time saved is still unknown, never zero.
        assert_eq!(m.time_saved.total_ms, None);
        let m = metrics(&v2, span);
        assert_eq!(values(&m), [2, 1, 1, 0, 0, 2, 0, 0, 2, 2]);
        assert_eq!(m.repeated_use, Some(true));
        assert_eq!(m.time_saved.total_ms, None);
        let m = metrics(&v2, day(2));
        assert_eq!(m.activity, Activity::Unused);
        assert_eq!(m.time_saved.total_ms, None);

        // Missing records read as unknown: a run that can't be read makes the empty day
        // unknown, not unused, and c1 without its ledger leaves day 2's times and time saved
        // unknown while its tasks stay known.
        let mut records = workload(&v1);
        records.gaps.push(Gap {
            kind: GapKind::Run,
            id: Some("x1".into()),
            why: "unreadable".into(),
        });
        let m = aggregate(&v1, day(2), &records);
        assert_eq!(m.activity, Activity::Unknown);
        assert_eq!(m.tasks.value, None);
        assert_eq!(m.outcomes[&Outcome::Failed].value, None);
        assert_eq!(m.repeated_use, None);
        assert_eq!(m.time_saved.total_ms, None);
        let m = aggregate(&v1, day(0), &records);
        assert_eq!(m.tasks.value, None);
        assert_eq!(m.tasks.refs.len(), 6);
        counts_carry_their_evidence(&m);
        let mut records = workload(&v1);
        records.runs.get_mut("c1").unwrap().ledger = None;
        let m = aggregate(&v1, day(1), &records);
        assert_eq!(m.tasks.value, Some(2));
        assert_eq!(m.durations.total_ms, None);
        assert_eq!(m.durations.refs, vec![task("b2", "rev", 401)]);
        assert_eq!(saved(&m, "c1", "make"), (Some(Scope::Release), None));
        assert_eq!(m.time_saved.total_ms, None);
        assert_eq!(
            m.gaps.iter().map(|g| g.kind).collect::<Vec<_>>(),
            [GapKind::Ledger]
        );
    }

    /// Issue #3049: the loader reads the runs that could hold the window's tasks and the runs
    /// they resume, leaves out older and later ones, and records a run it can't read as a gap.
    #[test]
    fn the_loader_reads_the_windows_runs_and_records_what_it_cant_read() {
        let dir = tempfile::tempdir().unwrap();
        let runs = dir.path().join("runs");
        let store = FactoryStore::new(dir.path().join("factory"));
        let now = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let window = Window::new(now - HOUR, now + HOUR).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * DAY / 1000);
        let age = |folder: &Path| {
            for entry in std::fs::read_dir(folder).unwrap() {
                std::fs::File::options()
                    .write(true)
                    .open(entry.unwrap().path())
                    .unwrap()
                    .set_modified(old)
                    .unwrap();
            }
        };

        // An earlier run, written days ago, that the window's run resumes.
        let mut earlier = record("old", P1, vec![("a", failed("no", None, None))], now - DAY);
        earlier.plan = Some(7);
        earlier.save(&runs).unwrap();
        age(&runs.join("old"));
        let mut current = record("cur", P1, vec![("a", done(Some(evidence(5, now))))], now);
        current.resumes = Some("old".into());
        current.save(&runs).unwrap();
        // A run written days ago that nothing resumes.
        record("stale", P1, vec![], now - 2 * DAY)
            .save(&runs)
            .unwrap();
        age(&runs.join("stale"));
        // A run that started after the window, which couldn't be read anyway.
        let later = runs.join("29991231-000000-000-later");
        std::fs::create_dir_all(&later).unwrap();
        std::fs::write(later.join("run.json"), "{").unwrap();
        // A run of the window that can't be read.
        let broken = runs.join("broken");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join("run.json"), "{").unwrap();

        let records = read(&runs, &store, &release(), window);
        assert_eq!(records.runs.keys().collect::<Vec<_>>(), ["cur", "old"]);
        let run_gaps: Vec<_> = records
            .gaps
            .iter()
            .filter(|g| g.kind == GapKind::Run)
            .map(|g| g.id.as_deref())
            .collect();
        assert_eq!(run_gaps, vec![Some("broken")]);
        let m = aggregate(&release(), window, &records);
        assert_eq!(m.tasks.value, None);
        assert_eq!(m.tasks.refs, vec![task("cur", "a", 5)]);
        assert_eq!(m.task_list[0].purpose, Some(Purpose::ManualRetry));
        assert_eq!(m.plans.refs, vec![Ref::Plan { plan: 7 }]);

        // Once it was last written before the window, it is left out, and the count known.
        age(&broken);
        let records = read(&runs, &store, &release(), window);
        assert!(!records.gaps.iter().any(|g| g.kind == GapKind::Run));
        assert_eq!(aggregate(&release(), window, &records).tasks.value, Some(1));

        // No runs folder: nothing ran, and nothing is missing.
        let records = read(&dir.path().join("none"), &store, &release(), window);
        assert!(!records.gaps.iter().any(|g| g.kind == GapKind::RunsDir));
        assert!(records.runs.is_empty());
    }
}
