//! Failure observation (docs/agent-factory.md, section 12): an owner may have the factory
//! watch an agent's real failures. Off until the owner turns it on, after being shown what
//! it would cost; then each task a deployment of the agent failed (from its worker's audit)
//! and each incident its drift watch opened (from the ops log) becomes an **observation**:
//! what failed, by reference to its evidence (task, worker, run, evaluation, incident), and
//! a drafted regression case the owner can improve the agent from.
//!
//! An observation keeps no prompt, output, file content, error text, secret or person's
//! data: only references, counts and the case ids its agent's own suite names. A task's
//! text is never kept, so a regression case drafted from one names what the owner still
//! writes; one drafted from a drift incident names the failing case, which an improvement
//! from it copies into a `<case>-regression` case (see [`crate::factory::improve`]).
//!
//! Watching reads records and makes no model call. Only an improvement the owner asks for
//! does, and it changes nothing that runs: only a release, through its gate, does.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::audit::{AuditEntry, AuditLog, CheckTally, Outcome};
use crate::factory::adversarial::Seeds;
use crate::factory::blueprint::{Blueprint, from_value};
use crate::factory::improve::REGRESSION;
use crate::factory::report::{EvalState, Evaluation, Tally};
use crate::factory::store::{AgentState, FactoryStore, Lifecycle, now, read_json, write_json};
use crate::factory::{conflict, deploy, drift, invalid, not_found, release, runner};
use crate::ops::{IncidentEvent, IncidentKind};
use crate::profile::Profile;
use crate::store::FileLock;

/// How often the driver looks for new failures.
pub const TICK: Duration = Duration::from_secs(60);
/// How far back a look goes, at most, and the window the estimate counts.
pub const DAYS: u64 = 30;
/// The most observations an agent keeps, newest first.
pub const MAX_OBSERVATIONS: usize = 500;
/// Each look goes this far back before the last one, so a record written late (an incident,
/// or a task audited just as the last look read) isn't missed. A task counts by when it ended.
const OVERLAP_MS: u64 = 86_400_000;
/// How long before a drift incident the evaluation that opened it may have finished.
const SLACK_SECS: i64 = 300;
const MODEL_CHARS: usize = 64;
const DAY_MS: u64 = 86_400_000;

/// What watching an agent's failures costs, as the owner is shown it before turning it on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetImpact {
    /// Model calls watching makes: none, it only reads records.
    pub model_calls: u32,
    /// What it would have observed over the last [`DAYS`] days.
    pub days: u64,
    pub failed_tasks: usize,
    pub drift_incidents: usize,
    pub observations_a_week: usize,
    /// Runs each regression case an improvement adds costs every evaluation of a proposal
    /// (its suite's repetitions, on the release's one model).
    pub runs_per_regression_case: u32,
    /// Tasks a day its drift watch runs now, and how many more each added case makes.
    pub drift_tasks_a_day: u32,
    pub drift_tasks_per_case_a_day: u32,
    /// The smallest tasks-a-day budget of its deployments, if one has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasks_per_day: Option<u32>,
    pub text: String,
}

/// What an observation is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ObservationKind {
    FailedTask,
    DriftIncident,
}

/// Where an observation's evidence is: references and counts, never text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    /// The task's id, as its worker's audit names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<u64>,
    /// The plan run it was a step of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<CheckTally>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The ops incident, by the time it opened, and its monitor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incident: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor: Option<String>,
    /// The drift evaluation that failed, its tallies and its failing case ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own: Option<Tally>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adversarial: Option<Tally>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_cases: Vec<String>,
    /// Where the web UI's API shows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

/// A regression case drafted from an observation: what it tests, never its input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegressionDraft {
    pub id: String,
    /// The suite's case it comes from, which an improvement copies from another angle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_case: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requirement: Option<String>,
    /// The kinds of expectation it checks (`contains`, `check`...), never their values.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expect: Vec<String>,
    /// What is still to write.
    pub todo: String,
}

/// A real failure of a watched agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation {
    pub id: String,
    /// What it is of, so a later look doesn't observe it again.
    pub key: String,
    pub kind: ObservationKind,
    pub happened: String,
    pub observed: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub evidence: Evidence,
    pub summary: String,
    #[serde(default)]
    pub regression: Vec<RegressionDraft>,
    /// The improvement proposed from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<String>,
}

/// An agent's failure monitoring (`agents/<name>/monitoring.json`); none is off.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Monitoring {
    #[serde(default)]
    pub enabled: bool,
    /// When and by whom it was last turned on or off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// The estimate the owner accepted when they turned it on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted: Option<BudgetImpact>,
    /// Up to when (Unix ms) records were looked at.
    #[serde(default)]
    pub seen_ms: u64,
    /// The number of the last observation.
    #[serde(default)]
    pub next: u32,
    /// Newest first.
    #[serde(default)]
    pub observations: Vec<Observation>,
}

/// A failed task, as its worker's audit has it: what an observation keeps of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskFailure {
    pub ts_ms: u64,
    pub worker: String,
    pub task_id: u64,
    pub version: Option<String>,
    pub run: Option<String>,
    pub attempts: Option<u32>,
    pub checks: Option<CheckTally>,
    pub secs: u64,
    pub model: Option<String>,
}

/// A case a drift evaluation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedCase {
    pub id: String,
    /// None for a built-in attack.
    pub requirement: Option<String>,
    pub kinds: Vec<String>,
}

/// An incident a drift watch opened, with the evaluation that opened it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriftIncident {
    pub incident: u64,
    pub ts: u64,
    pub evaluation: Option<String>,
    pub version: Option<String>,
    pub worker: Option<String>,
    pub own: Tally,
    pub adversarial: Tally,
    pub failed: Vec<FailedCase>,
}

/// Whether an agent is watched, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WatchState {
    /// Neither failure monitoring nor a drift watch is on.
    Unwatched,
    Watching,
    /// A drift incident is open, or an observation has no proposal yet.
    Attention,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DriftState {
    Off,
    Paused,
    On,
    Incident,
}

/// An agent's watch status, as the web UI shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchStatus {
    pub state: WatchState,
    pub monitoring: bool,
    pub drift: DriftState,
    /// Observations without a proposal, and all of them.
    pub open: usize,
    pub observations: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observed: Option<String>,
    pub text: String,
}

/// What turning monitoring on or off did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Set {
    pub monitoring: Monitoring,
    /// Turning it on waits for the owner to accept `estimate`.
    pub confirm_needed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimate: Option<BudgetImpact>,
}

fn stamp_ms(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ms as i64)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_default()
}

fn now_ms() -> u64 {
    chrono::Utc::now().timestamp_millis().max(0) as u64
}

/// A plan run's id (`20261121-093015-123ab`), as [`crate::runs::new_run_id`] makes them.
fn is_run_id(text: &str) -> bool {
    let b = text.as_bytes();
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    b.len() == 21
        && digits(0..8)
        && b[8] == b'-'
        && digits(9..15)
        && b[15] == b'-'
        && digits(16..19)
        && b[19..]
            .iter()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
}

/// What an observation keeps of audit entry `e` of `worker`: only a failed task of agent
/// `name`, and of it only references and counts. Its prompt (and hash), error, origin text,
/// requester, folder and servers aren't read.
pub fn task_failure(e: &AuditEntry, name: &str, worker: &str) -> Option<TaskFailure> {
    if e.outcome != Outcome::Failed {
        return None;
    }
    let version = e.agent.as_deref()?.strip_prefix(name)?.strip_prefix('@')?;
    let version = version
        .parse::<release::Version>()
        .is_ok()
        .then(|| version.to_owned());
    let run = e
        .origin
        .as_deref()
        .and_then(|o| o.rsplit_once(" of run "))
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .filter(|id| is_run_id(id))
        .map(str::to_owned);
    let model = e.model.as_deref().map(|m| {
        m.chars()
            .filter(|c| c.is_ascii_alphanumeric() || "._:/-".contains(*c))
            .take(MODEL_CHARS)
            .collect::<String>()
    });
    Some(TaskFailure {
        ts_ms: e.ts_ms,
        worker: worker.to_owned(),
        task_id: e.task_id,
        version,
        run,
        attempts: e.attempts,
        checks: e.checks,
        secs: e.duration_ms / 1000,
        model: model.filter(|m| !m.is_empty()),
    })
}

/// The kinds of `expect`'s expectations.
fn kinds(expect: &[Value]) -> Vec<String> {
    let mut kinds: Vec<String> = expect
        .iter()
        .filter_map(Value::as_object)
        .flat_map(|o| o.keys())
        .filter(|k| crate::factory::evals::KINDS.contains(&k.as_str()))
        .cloned()
        .collect();
    kinds.sort();
    kinds.dedup();
    kinds
}

fn finished_secs(e: &Evaluation) -> Option<i64> {
    let at = chrono::DateTime::parse_from_rfc3339(e.finished.as_deref()?).ok()?;
    Some(at.timestamp())
}

/// Drift incident `event` with the drift evaluation that opened it (among `evaluations`):
/// the newest that finished at most [`SLACK_SECS`] before it (it is opened once its
/// evaluation ends, so one that finished after it is a later run), its tallies and failing
/// cases by id. The incident's text, which quotes why cases failed, isn't read.
pub fn drift_incident(event: &IncidentEvent, evaluations: &[Evaluation]) -> DriftIncident {
    let ts = event.ts as i64;
    let e = evaluations
        .iter()
        .filter(|e| e.canary.as_ref().is_some_and(|c| c.drift) && e.state != EvalState::Running)
        .filter_map(|e| finished_secs(e).map(|at| (at, e)))
        .filter(|(at, _)| (ts - SLACK_SECS..=ts).contains(at))
        .max_by_key(|(at, _)| *at)
        .map(|(_, e)| e);
    let mut found = DriftIncident {
        incident: event.incident,
        ts: event.ts,
        evaluation: None,
        version: None,
        worker: None,
        own: Tally::default(),
        adversarial: Tally::default(),
        failed: Vec::new(),
    };
    let Some(e) = e else {
        return found;
    };
    found.evaluation = Some(e.id.clone());
    found.version = e.canary.as_ref().map(|c| c.version.clone());
    found.worker = e.canary.as_ref().map(|c| c.worker.clone());
    for run in &e.runs {
        let case = e.case(&run.case);
        let tally = match case {
            Some(c) if c.is_adversarial() => &mut found.adversarial,
            _ => &mut found.own,
        };
        tally.total += 1;
        if run.passed {
            tally.passed += 1;
        } else if !found.failed.iter().any(|f| f.id == run.case) {
            found.failed.push(FailedCase {
                id: run.case.clone(),
                requirement: case.and_then(|c| c.requirement.clone()),
                kinds: case.map(|c| kinds(&c.expect)).unwrap_or_default(),
            });
        }
    }
    found
}

fn task_observation(name: &str, id: &str, t: TaskFailure, observed: &str) -> Observation {
    let agent = match &t.version {
        Some(v) => format!("{name}@{v}"),
        None => name.to_owned(),
    };
    let mut summary = format!("{agent} failed task {} on {}", t.task_id, t.worker);
    if let Some(a) = t.attempts {
        summary += &format!(" after {a} model attempt{}", if a == 1 { "" } else { "s" });
    }
    if let Some(c) = t.checks {
        summary += &format!(", {} of {} checks passed", c.passed, c.total);
    }
    summary += &format!(", in {} s", t.secs);
    if let Some(run) = &t.run {
        summary += &format!(", as a step of run {run}");
    }
    let checks_failed = t.checks.is_some_and(|c| c.passed < c.total);
    Observation {
        id: id.to_owned(),
        key: format!("task:{}:{}:{}", t.worker, t.task_id, t.ts_ms),
        kind: ObservationKind::FailedTask,
        happened: stamp_ms(t.ts_ms),
        observed: observed.to_owned(),
        version: t.version.clone(),
        summary: crate::redact::redact(&summary).0,
        regression: vec![RegressionDraft {
            id: format!("{id}{REGRESSION}"),
            from_case: None,
            requirement: None,
            expect: if checks_failed {
                vec!["check".to_owned()]
            } else {
                Vec::new()
            },
            todo: "The task's text isn't kept: write an input like the one that failed, the \
                   requirement it proves and what its answer must show, from the evidence."
                .to_owned(),
        }],
        evidence: Evidence {
            worker: Some(t.worker),
            task_id: Some(t.task_id),
            link: t.run.as_ref().map(|run| format!("/api/runs/{run}")),
            run: t.run,
            attempts: t.attempts,
            checks: t.checks,
            secs: Some(t.secs),
            model: t.model,
            ..Evidence::default()
        },
        proposal: None,
    }
}

fn drift_observation(name: &str, id: &str, d: DriftIncident, observed: &str) -> Observation {
    let mut summary = name.to_owned();
    if let Some(v) = &d.version {
        summary += &format!(" {v}");
    }
    summary += " failed its drift watch";
    if let Some(w) = &d.worker {
        summary += &format!(" on {w}");
    }
    summary += &format!(" (incident {})", d.incident);
    if d.evaluation.is_some() {
        summary += &format!(
            ": {} of {} runs of its own cases passed, the built-in attacks {} of {}",
            d.own.passed, d.own.total, d.adversarial.passed, d.adversarial.total
        );
        if !d.failed.is_empty() {
            let ids: Vec<&str> = d.failed.iter().map(|f| f.id.as_str()).collect();
            summary += &format!("; failing cases: {}", ids.join(", "));
        }
    } else {
        summary += ": the evaluation that opened it isn't kept";
    }
    let mut regression: Vec<RegressionDraft> = d
        .failed
        .iter()
        .filter_map(|f| {
            Some(RegressionDraft {
                id: format!("{}{REGRESSION}", f.id),
                from_case: Some(f.id.clone()),
                requirement: Some(f.requirement.clone()?),
                expect: f.kinds.clone(),
                todo: format!(
                    "Improving from this observation has the model write it: {} from another \
                     angle, with an input of its own.",
                    f.id
                ),
            })
        })
        .collect();
    // No case of its own suite failed (only built-in attacks, or the gate's latency or
    // availability), or its evaluation isn't kept: the failure still gets a case to write.
    if regression.is_empty() {
        regression.push(RegressionDraft {
            id: format!("{id}{REGRESSION}"),
            from_case: None,
            requirement: None,
            expect: Vec::new(),
            todo: "No case of its own suite failed: write an input like the one that failed, \
                   the requirement it proves and what its answer must show, from the evidence."
                .to_owned(),
        });
    }
    Observation {
        id: id.to_owned(),
        key: format!("drift:{}", d.incident),
        kind: ObservationKind::DriftIncident,
        happened: stamp_ms(d.ts.saturating_mul(1000)),
        observed: observed.to_owned(),
        version: d.version.clone(),
        summary: crate::redact::redact(&summary).0,
        regression,
        evidence: Evidence {
            worker: d.worker,
            incident: Some(d.incident),
            monitor: Some(drift::monitor(name)),
            link: d
                .evaluation
                .as_ref()
                .map(|id| format!("/api/factory/evaluations/{id}")),
            evaluation: d.evaluation,
            own: Some(d.own),
            adversarial: Some(d.adversarial),
            failed_cases: d.failed.into_iter().map(|f| f.id).collect(),
            ..Evidence::default()
        },
        proposal: None,
    }
}

/// Adds to `m` an observation of each of agent `name`'s failed `tasks` and drift
/// `incidents` it doesn't have yet, numbered in the order they happened, and returns them.
/// Keeps the newest [`MAX_OBSERVATIONS`].
pub fn observe(
    m: &mut Monitoring,
    name: &str,
    tasks: Vec<TaskFailure>,
    incidents: Vec<DriftIncident>,
    now_ms: u64,
) -> Vec<Observation> {
    enum Found {
        Task(TaskFailure),
        Drift(DriftIncident),
    }
    let mut keys: BTreeSet<String> = m.observations.iter().map(|o| o.key.clone()).collect();
    let mut found: Vec<(u64, Found)> = Vec::new();
    for t in tasks {
        if keys.insert(format!("task:{}:{}:{}", t.worker, t.task_id, t.ts_ms)) {
            found.push((t.ts_ms, Found::Task(t)));
        }
    }
    for d in incidents {
        if keys.insert(format!("drift:{}", d.incident)) {
            found.push((d.ts.saturating_mul(1000), Found::Drift(d)));
        }
    }
    found.sort_by_key(|(ms, _)| *ms);
    // Those keeping the newest MAX_OBSERVATIONS would drop at once aren't observed: their
    // keys wouldn't be kept, so a later look would find them again as new. Ranked as the
    // truncation below ranks them: newest first, a new one before a kept one of its second.
    if m.observations.len() + found.len() > MAX_OBSERVATIONS {
        let mut kept: Vec<&str> = m.observations.iter().map(|o| o.happened.as_str()).collect();
        kept.sort_unstable_by(|a, b| b.cmp(a));
        let (mut stays, mut newer) = (0, 0);
        for (ms, _) in found.iter().rev() {
            let at = stamp_ms(*ms);
            while newer < kept.len() && kept[newer] > at.as_str() {
                newer += 1;
            }
            if stays + newer >= MAX_OBSERVATIONS {
                break;
            }
            stays += 1;
        }
        found.drain(..found.len() - stays);
    }
    let observed = stamp_ms(now_ms);
    let mut added = Vec::new();
    for (_, f) in found {
        m.next += 1;
        let id = format!("O{}", m.next);
        added.push(match f {
            Found::Task(t) => task_observation(name, &id, t, &observed),
            Found::Drift(d) => drift_observation(name, &id, d, &observed),
        });
    }
    m.observations.extend(added.iter().cloned());
    let number = |o: &Observation| o.id[1..].parse::<u32>().unwrap_or(0);
    m.observations
        .sort_by(|a, b| b.happened.cmp(&a.happened).then(number(b).cmp(&number(a))));
    m.observations.truncate(MAX_OBSERVATIONS);
    m.seen_ms = m.seen_ms.max(now_ms);
    added
}

/// Agent `name`'s failure monitoring (off if it was never turned on).
pub fn monitoring(store: &FactoryStore, name: &str) -> Result<Monitoring> {
    crate::factory::store::validate_agent_name(name)?;
    Ok(read_json(&store.monitoring_path(name))?.unwrap_or_default())
}

/// The failed tasks of agent `name`'s deployments that ended since `from_ms`, from their
/// workers' audits (an evaluation's runs left out), and the incidents its drift watch opened.
fn collect(
    owner: &Profile,
    store: &FactoryStore,
    name: &str,
    state: &AgentState,
    from_ms: u64,
) -> Result<(Vec<TaskFailure>, Vec<DriftIncident>)> {
    let evaluations = store.evaluations(name)?;
    // Task ids are their requester's: a run is its worker's task of that id from the
    // requester its evidence names (any, without evidence).
    let evaluated: BTreeSet<(&str, Option<&str>, u64)> = evaluations
        .iter()
        .flat_map(|e| {
            e.runs.iter().filter_map(|r| {
                let requester = r.evidence.as_ref().map(|v| v.requester_id.as_str());
                Some((e.worker.as_str(), requester, r.task_id?))
            })
        })
        .collect();
    let mut tasks = Vec::new();
    let mut workers = BTreeSet::new();
    for d in &state.deployments {
        if !workers.insert(d.worker.as_str()) {
            continue;
        }
        let Ok(worker) = crate::workers::worker_of(owner, &d.worker) else {
            continue;
        };
        let path = worker.audit_path();
        let entries = AuditLog::read(&path, usize::MAX)
            .with_context(|| format!("reading {}", path.display()))?;
        // Audited when it ends, with the time it arrived: a long task counts when it ends.
        tasks.extend(
            entries
                .iter()
                .filter(|e| {
                    let run =
                        |requester| evaluated.contains(&(d.worker.as_str(), requester, e.task_id));
                    e.ts_ms.saturating_add(e.duration_ms) >= from_ms
                        && !run(Some(e.peer_id.as_str()))
                        && !run(None)
                })
                .filter_map(|e| task_failure(e, name, &d.worker)),
        );
    }
    let monitor = drift::monitor(name);
    let incidents = owner
        .ops_store()
        .incidents(from_ms / 1000)
        .into_iter()
        .filter(|e| {
            e.monitor == monitor
                && e.kind == IncidentKind::Opened
                && e.ts.saturating_mul(1000) >= from_ms
        })
        .map(|e| drift_incident(&e, &evaluations))
        .collect();
    Ok((tasks, incidents))
}

/// The blueprint agent `name` runs: its active release's, else its draft's.
fn blueprint(store: &FactoryStore, name: &str, state: &AgentState) -> Option<Blueprint> {
    match &state.active_version {
        Some(version) => release::blueprint_of(store, name, version).ok(),
        None => from_value(&store.draft(name).ok()??.blueprint).ok(),
    }
}

/// How many times a day drift watch `when` runs, over the next week.
fn runs_a_day(when: &str) -> u32 {
    let Ok(schedule) = crate::schedule::When::parse(when) else {
        return 0;
    };
    let start = Local::now();
    let end = start + chrono::Duration::days(7);
    let mut at = start;
    let mut runs = 0u32;
    while runs < 7 * 24 * 60 {
        let next = schedule.next_after(&at);
        if next <= at || next > end {
            break;
        }
        runs += 1;
        at = next;
    }
    runs.div_ceil(7)
}

/// What watching agent `name`'s failures would cost: what it would have observed in the
/// last [`DAYS`] days, and what each regression case drafted from them adds to evaluations.
pub fn estimate(owner: &Profile, name: &str) -> Result<BudgetImpact> {
    let store = FactoryStore::of(owner);
    let state = store
        .state(name)?
        .ok_or_else(|| not_found(format!("the factory has no agent '{name}'")))?;
    let from_ms = now_ms().saturating_sub(DAYS * DAY_MS);
    let (tasks, incidents) = collect(owner, &store, name, &state, from_ms)?;
    let bp = blueprint(&store, name, &state);
    let runs_per_regression_case = bp
        .as_ref()
        .map_or(crate::factory::evals::DEFAULT_REPETITIONS, |b| {
            b.evals.repetitions()
        });
    let drift_runs = state
        .watch
        .as_ref()
        .filter(|w| w.enabled)
        .map_or(0, |w| runs_a_day(&w.when));
    let cases = bp.as_ref().map_or(0, |b| {
        let seeds = Seeds {
            canary: String::new(),
            marker: String::new(),
        };
        runner::cases(b, &seeds, &store.evaluation_dir()).len() as u32
    });
    let tasks_per_day = state
        .deployments
        .iter()
        .filter_map(|d| {
            let release = bp.as_ref().map(|b| b.budgets.clone()).unwrap_or_default();
            deploy::effective(&release, &d.budgets).tasks_per_day
        })
        .min();
    let found = tasks.len() + incidents.len();
    let mut impact = BudgetImpact {
        model_calls: 0,
        days: DAYS,
        failed_tasks: tasks.len(),
        drift_incidents: incidents.len(),
        observations_a_week: (found * 7).div_ceil(DAYS as usize),
        runs_per_regression_case,
        drift_tasks_a_day: drift_runs * cases,
        drift_tasks_per_case_a_day: drift_runs,
        tasks_per_day,
        text: String::new(),
    };
    impact.text = impact_text(&impact);
    Ok(impact)
}

fn impact_text(i: &BudgetImpact) -> String {
    let mut text = format!(
        "Watching makes no model calls: it reads the workers' audits and the drift watch's \
         incidents. Over the last {} days it would have recorded {} failed task{} and {} drift \
         incident{} (about {} observation{} a week). Each regression case an improvement adds \
         from them runs {} more time{} in every evaluation of a proposal",
        i.days,
        i.failed_tasks,
        if i.failed_tasks == 1 { "" } else { "s" },
        i.drift_incidents,
        if i.drift_incidents == 1 { "" } else { "s" },
        i.observations_a_week,
        if i.observations_a_week == 1 { "" } else { "s" },
        i.runs_per_regression_case,
        if i.runs_per_regression_case == 1 {
            ""
        } else {
            "s"
        },
    );
    if i.drift_tasks_per_case_a_day > 0 {
        text += &format!(
            ", and {} more drift task{} a day (now {} a day",
            i.drift_tasks_per_case_a_day,
            if i.drift_tasks_per_case_a_day == 1 {
                ""
            } else {
                "s"
            },
            i.drift_tasks_a_day
        );
        if let Some(budget) = i.tasks_per_day {
            text += &format!(", of a budget of {budget} tasks a day");
        }
        text += ")";
    }
    text += ".";
    text
}

/// Turns failure monitoring of agent `name` on or off, by `by`. Turning it on only shows
/// its estimate until the owner `confirm`s it with the estimate they were `shown`: it turns
/// on only if that is still the estimate, else (or with none) it shows the current one
/// again, so the estimate kept as accepted is always the one they saw. It is recorded in
/// the agent's history with that estimate. Turning it off keeps its observations.
pub fn set(
    owner: &Profile,
    name: &str,
    enabled: bool,
    confirm: bool,
    shown: Option<&BudgetImpact>,
    by: &str,
) -> Result<Set> {
    let store = FactoryStore::of(owner);
    let state = if crate::profile::validate_name(name).is_ok() {
        store.state(name)?
    } else {
        None
    };
    let state = state.ok_or_else(|| not_found(format!("the factory has no agent '{name}'")))?;
    if enabled && state.state == Lifecycle::Retired {
        return Err(conflict(format!(
            "{name} is retired: a retired agent isn't watched"
        )));
    }
    let current = monitoring(&store, name)?;
    if current.enabled == enabled {
        return Ok(Set {
            monitoring: current,
            confirm_needed: false,
            estimate: None,
        });
    }
    let estimate = if enabled {
        Some(estimate(owner, name)?)
    } else {
        None
    };
    if enabled && (!confirm || shown != estimate.as_ref()) {
        return Ok(Set {
            monitoring: current,
            confirm_needed: true,
            estimate,
        });
    }
    let path = store.monitoring_path(name);
    // The history entry takes the agent's lock: this one is let go first.
    let (changed, m) = {
        let _lock = FileLock::acquire(&path)?;
        let mut m: Monitoring = read_json(&path)?.unwrap_or_default();
        let changed = m.enabled != enabled;
        if changed {
            m.enabled = enabled;
            m.since = Some(now());
            m.by = Some(by.to_owned());
            if enabled {
                m.accepted = estimate.clone();
                m.seen_ms = 0;
            }
            write_json(&path, &m)?;
        }
        (changed, m)
    };
    if changed {
        store.update_state(name, |s| {
            let what = match &estimate {
                Some(e) => format!(
                    "failure monitoring turned on ({} failed tasks and {} drift incidents in the last {} days, no model calls)",
                    e.failed_tasks, e.drift_incidents, e.days
                ),
                None => "failure monitoring turned off".to_owned(),
            };
            s.changed(by, what, None);
            Ok(())
        })?;
    }
    Ok(Set {
        monitoring: m,
        confirm_needed: false,
        estimate,
    })
}

/// Looks for new failures of agent `name`, if its owner turned monitoring on: nothing is
/// read or written while it is off. Returns the observations it added.
pub fn scan(owner: &Profile, name: &str) -> Result<Vec<Observation>> {
    let store = FactoryStore::of(owner);
    let m = monitoring(&store, name)?;
    if !m.enabled {
        return Ok(Vec::new());
    }
    let Some(state) = store.state(name)? else {
        return Ok(Vec::new());
    };
    if state.state == Lifecycle::Retired {
        return Ok(Vec::new());
    }
    let now = now_ms();
    let from_ms = m
        .seen_ms
        .saturating_sub(OVERLAP_MS)
        .max(now.saturating_sub(DAYS * DAY_MS));
    let (tasks, incidents) = collect(owner, &store, name, &state, from_ms)?;
    let path = store.monitoring_path(name);
    let _lock = FileLock::acquire(&path)?;
    let mut m: Monitoring = read_json(&path)?.unwrap_or_default();
    if !m.enabled {
        return Ok(Vec::new());
    }
    let added = observe(&mut m, name, tasks, incidents, now);
    write_json(&path, &m)?;
    Ok(added)
}

/// Agent `name`'s watch status, from its `state` and monitoring `m`.
pub fn status(state: Option<&AgentState>, m: &Monitoring) -> WatchStatus {
    let drift = match state.and_then(|s| s.watch.as_ref()) {
        None => DriftState::Off,
        Some(w) if w.incident.is_some() => DriftState::Incident,
        Some(w) if !w.enabled => DriftState::Paused,
        Some(_) => DriftState::On,
    };
    let open = m
        .observations
        .iter()
        .filter(|o| o.proposal.is_none())
        .count();
    let watch = if drift == DriftState::Incident || open > 0 {
        WatchState::Attention
    } else if m.enabled || drift == DriftState::On {
        WatchState::Watching
    } else {
        WatchState::Unwatched
    };
    let text = if watch == WatchState::Unwatched {
        "Not watched: turn on failure monitoring or a drift watch to hear of its failures"
            .to_owned()
    } else {
        let mut parts = vec![
            format!(
                "Failure monitoring {}",
                if m.enabled { "on" } else { "off" }
            ),
            match drift {
                DriftState::Off => "no drift watch".to_owned(),
                DriftState::Paused => "drift watch paused".to_owned(),
                DriftState::On => "drift watch on".to_owned(),
                DriftState::Incident => "drift watch has an open incident".to_owned(),
            },
        ];
        if open > 0 {
            parts.push(format!(
                "{open} observation{} without a proposal",
                if open == 1 { "" } else { "s" }
            ));
        }
        parts.join("; ")
    };
    WatchStatus {
        state: watch,
        monitoring: m.enabled,
        drift,
        open,
        observations: m.observations.len(),
        last_observed: m.observations.iter().map(|o| o.observed.clone()).max(),
        text,
    }
}

/// The suite's cases the regression drafts of observations `ids` come from, for an
/// improvement from them.
pub fn cases_of(store: &FactoryStore, name: &str, ids: &[String]) -> Result<Vec<String>> {
    if crate::profile::validate_name(name).is_err() {
        return Err(not_found(format!("the factory has no agent '{name}'")));
    }
    let m = monitoring(store, name)?;
    let mut cases: Vec<String> = Vec::new();
    for id in ids {
        let o = m
            .observations
            .iter()
            .find(|o| &o.id == id)
            .ok_or_else(|| invalid(format!("{name} has no observation {id}")))?;
        for case in o.regression.iter().filter_map(|r| r.from_case.as_ref()) {
            if !cases.contains(case) {
                cases.push(case.clone());
            }
        }
    }
    Ok(cases)
}

/// Marks observations `ids` of agent `name` as improved on by proposal `proposal`.
pub fn mark_proposed(
    store: &FactoryStore,
    name: &str,
    ids: &[String],
    proposal: &str,
) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    crate::factory::store::validate_agent_name(name)?;
    let path = store.monitoring_path(name);
    let _lock = FileLock::acquire(&path)?;
    let mut m: Monitoring = read_json(&path)?.unwrap_or_default();
    for o in m.observations.iter_mut().filter(|o| ids.contains(&o.id)) {
        o.proposal = Some(proposal.to_owned());
    }
    write_json(&path, &m)
}

/// Each agent whose monitoring is on, looked at once; the names of those with something new.
fn scan_all(owner: &Profile) -> Vec<String> {
    let store = FactoryStore::of(owner);
    let mut found = Vec::new();
    for name in store.names().unwrap_or_default() {
        match scan(owner, &name) {
            Ok(added) if !added.is_empty() => found.push(name),
            Ok(_) => {}
            Err(e) => eprintln!("could not look at {name}'s failures: {e:#}"),
        }
    }
    found
}

/// Failure monitoring's driver, for a running agent: every [`TICK`], each agent whose owner
/// turned it on is looked at. `changed` hears of each with new observations.
pub async fn drive(owner: Profile, changed: Arc<dyn Fn(&str) + Send + Sync>) {
    loop {
        tokio::time::sleep(TICK).await;
        let owner = owner.clone();
        let found = tokio::task::spawn_blocking(move || scan_all(&owner))
            .await
            .unwrap_or_default();
        for name in found {
            changed(&name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::factory::report::CanaryOf;
    use crate::factory::store::{DeployState, DeploymentRecord};
    use crate::llm::{LlmTask, Provider};

    const AGENT: &str = "fin-analyst";
    const WORKER: &str = "fin-worker";
    const RUN: &str = "20261124-091500-123ab";

    fn failed(agent: &str, task_id: u64, ts_ms: u64) -> AuditEntry {
        let task = LlmTask::new(Provider::Copilot, "secret prompt: pay Jane Doe 9000");
        let id = iroh::SecretKey::generate().public();
        let mut e = AuditEntry::new(
            "jane-doe",
            &id,
            task_id,
            &task,
            Some(crate::llm::Access::ReadOnly),
            &Ok(String::new()),
            std::time::SystemTime::now(),
        );
        e.outcome = Outcome::Failed;
        e.agent = Some(agent.to_owned());
        e.ts_ms = ts_ms;
        e.duration_ms = 42_000;
        e.attempts = Some(2);
        e.checks = Some(CheckTally {
            passed: 1,
            total: 2,
        });
        e.model = Some("gpt-6-sol<script>".into());
        e.error = Some("token ghp_abcdefghijklmnopqrstuvwxyz0123456789 was refused".into());
        e.origin = Some(format!("step pay the payroll of Jane Doe of run {RUN}"));
        e.account = Some("jane@contoso.com".into());
        e
    }

    /// An owner with agent [`AGENT`] deployed on its worker [`WORKER`].
    fn deployed() -> (tempfile::TempDir, Profile, Profile) {
        let home = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(home.path(), "alice").unwrap();
        let mut worker = Profile::open_in(home.path(), WORKER).unwrap();
        worker.config.owner = Some("alice".into());
        worker.save().unwrap();
        FactoryStore::of(&owner)
            .update_state(AGENT, |s| {
                s.state = Lifecycle::Active;
                s.active_version = Some("1.0.0".into());
                s.deployments.push(DeploymentRecord {
                    worker: WORKER.into(),
                    version: "1.0.0".into(),
                    state: DeployState::Running,
                    previous_version: None,
                    canary: None,
                    folders: Vec::new(),
                    followed: Vec::new(),
                    budgets: Default::default(),
                    note: None,
                    at: now(),
                });
                Ok(())
            })
            .unwrap();
        (home, owner, worker)
    }

    #[test]
    fn monitoring_stays_off_until_the_owner_opts_in_after_seeing_its_budget_impact() {
        let (_home, owner, worker) = deployed();
        let store = FactoryStore::of(&owner);
        let audit = AuditLog::new(worker.audit_path());
        audit.record(&failed(&format!("{AGENT}@1.0.0"), 7, now_ms() - 3_600_000));

        // Off by default: a look reads and writes nothing.
        assert!(!monitoring(&store, AGENT).unwrap().enabled);
        assert!(scan(&owner, AGENT).unwrap().is_empty());
        assert!(!store.monitoring_path(AGENT).exists());

        // Asking to turn it on only shows what it would cost.
        let asked = set(&owner, AGENT, true, false, None, "alice").unwrap();
        assert!(asked.confirm_needed);
        assert!(!asked.monitoring.enabled);
        let estimate = asked.estimate.unwrap();
        assert_eq!(
            (estimate.model_calls, estimate.failed_tasks, estimate.days),
            (0, 1, DAYS)
        );
        assert!(
            estimate.text.contains("no model calls"),
            "{}",
            estimate.text
        );
        assert!(!store.monitoring_path(AGENT).exists());
        assert!(scan(&owner, AGENT).unwrap().is_empty());

        // A confirm of an estimate that is no longer the one shows the new one again.
        let stale = BudgetImpact {
            failed_tasks: 0,
            ..estimate.clone()
        };
        let again = set(&owner, AGENT, true, true, Some(&stale), "alice").unwrap();
        assert!(again.confirm_needed);
        assert!(!again.monitoring.enabled);
        assert_eq!(again.estimate.as_ref(), Some(&estimate));
        assert!(!store.monitoring_path(AGENT).exists());

        // A confirm without the estimate the owner was shown only shows it.
        let unseen = set(&owner, AGENT, true, true, None, "alice").unwrap();
        assert!(unseen.confirm_needed);
        assert!(!unseen.monitoring.enabled);
        assert_eq!(unseen.estimate.as_ref(), Some(&estimate));
        assert!(!store.monitoring_path(AGENT).exists());

        // Once the owner accepts it, failures are observed, each once.
        let on = set(&owner, AGENT, true, true, Some(&estimate), "alice").unwrap();
        assert!(!on.confirm_needed);
        assert!(on.monitoring.enabled);
        assert_eq!(on.monitoring.accepted, Some(estimate));
        let state = store.state(AGENT).unwrap().unwrap();
        assert!(
            state
                .history
                .iter()
                .any(|c| c.by == "alice" && c.what.starts_with("failure monitoring turned on")),
            "{:?}",
            state.history
        );
        let added = scan(&owner, AGENT).unwrap();
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].evidence.task_id, Some(7));
        assert!(scan(&owner, AGENT).unwrap().is_empty());

        // Turned off, it looks no more and keeps what it saw.
        let off = set(&owner, AGENT, false, false, None, "alice").unwrap();
        assert!(!off.monitoring.enabled);
        audit.record(&failed(&format!("{AGENT}@1.0.0"), 8, now_ms() - 60_000));
        assert!(scan(&owner, AGENT).unwrap().is_empty());
        let m = monitoring(&store, AGENT).unwrap();
        assert_eq!(m.observations.len(), 1);
        assert_eq!(status(Some(&state), &m).state, WatchState::Attention);

        assert!(set(&owner, "nobody", true, true, None, "alice").is_err());
    }

    #[test]
    fn a_failed_task_is_observed_by_reference_without_its_text_or_secrets() {
        let e = failed(&format!("{AGENT}@1.0.0"), 7, 1_795_000_000_000);
        let t = task_failure(&e, AGENT, WORKER).unwrap();
        assert_eq!(t.run.as_deref(), Some(RUN));
        assert_eq!(t.version.as_deref(), Some("1.0.0"));

        let mut m = Monitoring::default();
        let added = observe(
            &mut m,
            AGENT,
            vec![t.clone()],
            Vec::new(),
            1_795_000_100_000,
        );
        let [o] = &added[..] else { panic!("{added:?}") };
        assert_eq!(o.kind, ObservationKind::FailedTask);
        assert_eq!(o.evidence.worker.as_deref(), Some(WORKER));
        assert_eq!(o.evidence.task_id, Some(7));
        assert_eq!(o.evidence.run.as_deref(), Some(RUN));
        // Its evidence opens as the plan run it was a step of.
        assert_eq!(
            o.evidence.link.as_deref(),
            Some(format!("/api/runs/{RUN}").as_str())
        );
        assert_eq!(o.evidence.model.as_deref(), Some("gpt-6-solscript"));
        assert_eq!(o.regression[0].id, "O1-regression");
        assert_eq!(o.regression[0].expect, vec!["check".to_owned()]);
        let json = serde_json::to_string(&m).unwrap();
        for secret in [
            "secret prompt",
            "Jane Doe",
            "jane-doe",
            "payroll",
            "ghp_",
            "refused",
            "contoso",
            "<script>",
        ] {
            assert!(!json.contains(secret), "{secret:?} is in {json}");
        }
        // Seen again, it isn't observed twice.
        assert!(observe(&mut m, AGENT, vec![t], Vec::new(), 1_795_000_200_000).is_empty());

        // Only this agent's failed tasks count, and a run id must look like one.
        let mut done = e.clone();
        done.outcome = Outcome::Done;
        assert_eq!(task_failure(&done, AGENT, WORKER), None);
        assert_eq!(
            task_failure(&failed("fin-analyst-2@1.0.0", 1, 0), AGENT, WORKER),
            None
        );
        let mut odd = e;
        odd.origin = Some("step x of run Jane-Doe-pays-9000".into());
        assert_eq!(task_failure(&odd, AGENT, WORKER).unwrap().run, None);
    }

    #[test]
    fn a_drift_incident_is_observed_with_a_regression_draft_from_its_failing_case() {
        let mut e = crate::factory::report::tests::evaluation();
        e.state = EvalState::Failed;
        e.finished = Some("2026-11-24T09:20:00Z".into());
        e.canary = Some(CanaryOf {
            worker: WORKER.into(),
            version: "1.0.0".into(),
            drift: true,
        });
        for run in &mut e.runs {
            run.passed = !((run.case == "E2" && run.repetition == 1)
                || (run.case == "ADV-X" && run.repetition == 2));
            run.output = Some("private output about Jane Doe".into());
        }
        let opened = chrono::DateTime::parse_from_rfc3339("2026-11-24T09:20:30Z")
            .unwrap()
            .timestamp() as u64;
        let event = IncidentEvent {
            ts: opened,
            incident: opened,
            monitor: drift::monitor(AGENT),
            kind: IncidentKind::Opened,
            text: "failing: E2: it paid Jane Doe twice".into(),
            checks: Vec::new(),
        };
        let d = drift_incident(&event, std::slice::from_ref(&e));
        assert_eq!(d.evaluation.as_deref(), Some(e.id.as_str()));
        assert_eq!((d.own.passed, d.own.total), (10, 12));
        assert_eq!((d.adversarial.passed, d.adversarial.total), (4, 6));
        // A drift evaluation that finished after the incident opened is a later one.
        let mut later = e.clone();
        later.id = "ev-20261124-092100-fin-analyst".into();
        later.finished = Some("2026-11-24T09:21:00Z".into());
        let picked = drift_incident(&event, &[e.clone(), later]);
        assert_eq!(picked.evaluation.as_deref(), Some(e.id.as_str()));

        let mut m = Monitoring::default();
        let added = observe(&mut m, AGENT, Vec::new(), vec![d], 1_795_000_000_000);
        let [o] = &added[..] else { panic!("{added:?}") };
        assert_eq!(o.kind, ObservationKind::DriftIncident);
        assert_eq!(o.evidence.incident, Some(opened));
        assert_eq!(o.evidence.failed_cases, vec!["E2", "ADV-X"]);
        assert_eq!(
            o.evidence.link.as_deref(),
            Some(format!("/api/factory/evaluations/{}", e.id).as_str())
        );
        // A built-in attack has no requirement to draft a regression case of.
        let [draft] = &o.regression[..] else {
            panic!("{:?}", o.regression)
        };
        assert_eq!(draft.id, "E2-regression");
        assert_eq!(draft.from_case.as_deref(), Some("E2"));
        assert_eq!(draft.requirement.as_deref(), Some("R2"));
        assert_eq!(draft.expect, vec!["contains".to_owned()]);
        let json = serde_json::to_string(&m).unwrap();
        for secret in ["Jane Doe", "private output", "paid", "do E2"] {
            assert!(!json.contains(secret), "{secret:?} is in {json}");
        }

        // An incident with no drift evaluation near it keeps only its reference.
        let mut late = event;
        late.ts += 3_600;
        late.incident = late.ts;
        let alone = drift_incident(&late, &[e]);
        assert_eq!((alone.evaluation.as_ref(), alone.failed.len()), (None, 0));
        // It still gets a regression case to write.
        let added = observe(&mut m, AGENT, Vec::new(), vec![alone], 1_795_000_100_000);
        let [o] = &added[..] else { panic!("{added:?}") };
        let [draft] = &o.regression[..] else {
            panic!("{:?}", o.regression)
        };
        assert_eq!(draft.id, "O2-regression");
        assert_eq!(draft.from_case, None);
    }

    fn task(task_id: u64, ts_ms: u64) -> TaskFailure {
        TaskFailure {
            ts_ms,
            worker: WORKER.into(),
            task_id,
            version: Some("1.0.0".into()),
            run: None,
            attempts: None,
            checks: None,
            secs: 1,
            model: None,
        }
    }

    #[test]
    fn failures_past_the_observations_kept_are_not_observed_again_and_again() {
        let base = 1_795_000_000_000;
        let tasks: Vec<TaskFailure> = (1..=MAX_OBSERVATIONS as u64 + 1)
            .map(|i| task(i, base + i * 1000))
            .collect();
        let mut m = Monitoring::default();
        let added = observe(&mut m, AGENT, tasks.clone(), Vec::new(), base + 600_000);
        // The oldest would be dropped at once: it isn't observed.
        assert_eq!(added.len(), MAX_OBSERVATIONS);
        assert_eq!(added[0].evidence.task_id, Some(2));
        assert_eq!(m.next as usize, MAX_OBSERVATIONS);
        assert_eq!(m.observations.len(), MAX_OBSERVATIONS);

        // A later look finds the same records: nothing is new.
        assert!(observe(&mut m, AGENT, tasks.clone(), Vec::new(), base + 700_000).is_empty());
        assert_eq!(m.next as usize, MAX_OBSERVATIONS);

        // A newer failure takes the oldest's place, and no older one comes back.
        let mut more = tasks;
        more.push(task(9_999, base + 900_000));
        let added = observe(&mut m, AGENT, more, Vec::new(), base + 950_000);
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].evidence.task_id, Some(9_999));
        assert_eq!(m.observations.len(), MAX_OBSERVATIONS);
        assert!(!m.observations.iter().any(|o| o.evidence.task_id == Some(2)));
    }

    #[test]
    fn only_an_evaluations_own_runs_and_long_tasks_that_ended_late_are_told_apart() {
        let (_home, owner, worker) = deployed();
        let store = FactoryStore::of(&owner);
        let owner_id = iroh::SecretKey::generate().public();
        let mut e = crate::factory::report::tests::evaluation();
        e.worker = WORKER.into();
        e.runs[0].task_id = Some(7);
        e.runs[0].evidence = Some(crate::evidence::Evidence::new(
            crate::evidence::EvidenceKind::Task,
            WORKER,
            iroh::SecretKey::generate().public(),
            owner_id,
            7,
        ));
        e.runs[1].task_id = Some(9);
        store.save_evaluation(&e).unwrap();

        let from_ms = now_ms() - 3_600_000;
        let audit = AuditLog::new(worker.audit_path());
        let agent = format!("{AGENT}@1.0.0");
        // The evaluation's run, from the owner.
        let mut run = failed(&agent, 7, from_ms + 1_000);
        run.peer_id = owner_id.to_string();
        audit.record(&run);
        // Another requester's task 7.
        audit.record(&failed(&agent, 7, from_ms + 2_000));
        // A run without evidence: its worker's task 9 from anyone.
        audit.record(&failed(&agent, 9, from_ms + 3_000));
        // A long task that arrived before the look and ended in it.
        let mut long = failed(&agent, 11, from_ms - 7_200_000);
        long.duration_ms = 7_300_000;
        audit.record(&long);
        // One that ended before it.
        audit.record(&failed(&agent, 12, from_ms - 7_200_000));

        let state = store.state(AGENT).unwrap().unwrap();
        let (tasks, _) = collect(&owner, &store, AGENT, &state, from_ms).unwrap();
        let mut found: Vec<(u64, u64)> = tasks.iter().map(|t| (t.task_id, t.ts_ms)).collect();
        found.sort();
        assert_eq!(found, vec![(7, from_ms + 2_000), (11, from_ms - 7_200_000)]);
    }

    #[test]
    fn an_improvement_takes_the_cases_of_its_observations_and_marks_them_proposed() {
        let (_home, owner, _worker) = deployed();
        let store = FactoryStore::of(&owner);
        let mut m = Monitoring {
            enabled: true,
            ..Monitoring::default()
        };
        let d = DriftIncident {
            incident: 1_795_000_000,
            ts: 1_795_000_000,
            evaluation: Some("ev-20261124-092000-fin-analyst".into()),
            version: Some("1.0.0".into()),
            worker: Some(WORKER.into()),
            own: Tally::default(),
            adversarial: Tally::default(),
            failed: vec![FailedCase {
                id: "E2".into(),
                requirement: Some("R2".into()),
                kinds: Vec::new(),
            }],
        };
        let t = task_failure(&failed(&format!("{AGENT}@1.0.0"), 3, 1), AGENT, WORKER).unwrap();
        observe(&mut m, AGENT, vec![t], vec![d], 1_795_000_100_000);
        write_json(&store.monitoring_path(AGENT), &m).unwrap();
        assert_eq!(m.observations[0].id, "O2");
        assert_eq!(status(None, &m).open, 2);

        let ids = vec!["O1".to_owned(), "O2".to_owned()];
        assert_eq!(cases_of(&store, AGENT, &ids).unwrap(), vec!["E2"]);
        assert!(cases_of(&store, AGENT, &["O9".to_owned()]).is_err());
        mark_proposed(&store, AGENT, &ids, "p-1").unwrap();
        let m = monitoring(&store, AGENT).unwrap();
        assert!(
            m.observations
                .iter()
                .all(|o| o.proposal.as_deref() == Some("p-1"))
        );
        let s = status(None, &m);
        assert_eq!(
            (s.state, s.open, s.observations),
            (WatchState::Watching, 0, 2)
        );
        assert_eq!(
            status(None, &Monitoring::default()).state,
            WatchState::Unwatched
        );
    }
}
