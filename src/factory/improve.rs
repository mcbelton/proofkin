//! Improvement (docs/agent-factory.md, section 12): the owner's model proposes a better
//! version of an agent from what failed: its failing eval cases with their outputs
//! (redacted and capped), the outcomes of its deployments' failed tasks (from their workers'
//! audits, never their text) and the owner's note. The proposal is a **new draft version**:
//! the blueprint of the release that runs, with the model's instructions and skills, and any
//! requirement it adds; its requirements (its output contract) and every case it had kept
//! exactly as they were, and a regression case for each failing case (the model's, or else a
//! copy of the case). It is shown as a diff next to the active release and evaluated next on
//! that suite.
//!
//! A proposal asks for nothing more than the release it improves: its capabilities, model
//! policy, memory, budgets, deploy folders and approvers stay the release's. And it changes
//! nothing that runs: only a release, through the gate and its sign-offs, does (TM-13). A
//! proposal's release always waits for the owner's own signed sign-off, whoever else
//! approves it ([`release::request`]); nothing promotes it by itself.
//!
//! An owner may improve from observations of the agent's real failures
//! ([`crate::factory::observe`]): their regression cases join the proposal's suite. Its
//! evaluation is compared with the active release's ([`compare`]), and the owner may
//! decline it ([`decline`]): its draft goes back to what it replaced, and what runs stays.

use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::audit::{AuditLog, CheckTally};
use crate::evidence::sha256_hex;
use crate::factory::blueprint::{Blueprint, Catalog, Problem, from_value};
use crate::factory::draft;
use crate::factory::observe::{self, Observation};
use crate::factory::release::{self, ReleaseState};
use crate::factory::report::{EvalState, Evaluation, RunState, Tally};
use crate::factory::store::{
    Draft, FactoryStore, ImprovementStatus, Lifecycle, Provenance, now, read_json, write_json,
};
use crate::factory::{conflict, invalid, not_found, runner};
use crate::llm::{Executor, Provider};
use crate::profile::Profile;
use crate::store::FileLock;

/// The longest note, in characters.
pub const MAX_NOTE: usize = 2000;
/// How much of a failing run's output the model is shown.
const OUTPUT_CHARS: usize = 1_500;
/// The most failed tasks it is shown, and how far back they go.
const MAX_TASKS: usize = 20;
const TASK_DAYS: i64 = 30;
/// A regression case is named after the case it comes from: `E2-regression`.
pub const REGRESSION: &str = "-regression";

/// A failing run, as the model is shown it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub case: String,
    /// Why it failed: the expectation it missed, or its error.
    pub why: String,
    /// What the agent answered, redacted and capped (none once outputs are pruned).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

/// A failed task of one of its deployments, as its worker's audit keeps it: no text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedTask {
    pub at: String,
    /// The release it ran as (`name@version`), and its worker.
    pub agent: String,
    pub worker: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<CheckTally>,
    pub secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// What a proposal is made from.
#[derive(Debug, Clone)]
pub struct Material {
    pub name: String,
    /// The blueprint it improves (the active release's, else the draft's), and which it is.
    pub basis: Blueprint,
    pub basis_of: String,
    /// The evaluation its failures come from.
    pub evaluation: Option<String>,
    /// The cases to improve: those named, else every one that failed.
    pub cases: Vec<String>,
    pub failures: Vec<Failure>,
    pub tasks: Vec<FailedTask>,
    pub note: Option<String>,
    /// The observations of its real failures it improves on.
    pub observations: Vec<Observation>,
    /// The active version its basis is, or with none the draft it is.
    active: Option<String>,
    draft: Option<Draft>,
}

/// Why an owner declined a proposal: its draft went back to what it replaced, and what
/// runs stayed as it was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Declined {
    pub at: String,
    pub by: String,
    /// The owner's note, redacted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Whether its draft went back to the one it replaced (no: the draft had changed since,
    /// and stays the owner's).
    pub restored: bool,
}

/// A proposal, as kept next to the agent (`agents/<name>/proposals/<id>.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    pub id: String,
    pub at: String,
    pub by: String,
    /// What it improves (`release 1.2.0`, `the draft`) and the evaluation its failures
    /// come from.
    pub basis: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluation: Option<String>,
    pub cases: Vec<String>,
    pub failures: Vec<Failure>,
    pub tasks: Vec<FailedTask>,
    /// The owner's note, redacted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The regression cases it adds.
    pub regression: Vec<String>,
    /// The observations it improves on, by id, and the regression cases drafted from them
    /// that its model didn't write (a failed task's text isn't kept: the owner writes them).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub observations: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unwritten: Vec<String>,
    /// What it changes from its basis, a line each, and its instructions line by line.
    pub diff: Vec<String>,
    pub instructions: Vec<String>,
    /// Errors and warnings its draft has.
    pub errors: usize,
    pub warnings: usize,
    /// The model that wrote it.
    pub provenance: Provenance,
    /// The draft it replaced, if there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_draft: Option<Draft>,
    /// Its draft's blueprint's fingerprint (see [`draft_sha256`]): declining it puts the
    /// draft it replaced back only while the draft is still exactly this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_sha256: Option<String>,
    /// Its build's hash (when its draft builds): its evaluations are those of this build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    /// The owner declined it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declined: Option<Declined>,
}

fn clip(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    let kept: String = text.chars().take(max).collect();
    format!("{kept}\n[... {} more characters]", count - max)
}

/// What a proposal for agent `name` of `owner`'s would be made from (see [`material_in`]),
/// with its deployments' failed tasks, and its `observations` (by id): the suite's cases
/// their regression drafts come from join `cases` (none: every failing case).
pub fn material(
    owner: &Profile,
    name: &str,
    cases: &[String],
    note: Option<&str>,
    observations: &[String],
) -> Result<Material> {
    let store = FactoryStore::of(owner);
    let mut observed = Vec::new();
    if !observations.is_empty() {
        // Each one is known.
        observe::cases_of(&store, name, observations)?;
        observed = observe::monitoring(&store, name)?
            .observations
            .into_iter()
            .filter(|o| observations.contains(&o.id))
            .collect();
    }
    let state = if crate::profile::validate_name(name).is_ok() {
        store.state(name)?
    } else {
        None
    };
    let tasks = failed_tasks(owner, name, state.as_ref());
    gather(&store, name, cases, note, tasks, observed)
}

/// What a proposal for agent `name` in `store` would be made from: its active release's
/// blueprint (else its draft's), the failing runs of `cases` (none: every failing case) in
/// the last evaluation of what runs, its deployments' failed `tasks`, and `note`. Refused
/// when there is nothing to learn from.
pub fn material_in(
    store: &FactoryStore,
    name: &str,
    cases: &[String],
    note: Option<&str>,
    tasks: Vec<FailedTask>,
) -> Result<Material> {
    gather(store, name, cases, note, tasks, Vec::new())
}

/// [`material_in`], with the `observations` it improves on.
fn gather(
    store: &FactoryStore,
    name: &str,
    cases: &[String],
    note: Option<&str>,
    tasks: Vec<FailedTask>,
    observations: Vec<Observation>,
) -> Result<Material> {
    if crate::profile::validate_name(name).is_err() {
        return Err(not_found(format!("the factory has no agent '{name}'")));
    }
    let state = store.state(name)?;
    let draft = store.draft(name)?;
    if state.is_none() && draft.is_none() {
        return Err(not_found(format!("the factory has no agent '{name}'")));
    }
    if let Some(s) = &state {
        if s.state == Lifecycle::Retired {
            return Err(conflict(format!(
                "{name} is retired: a retired agent isn't improved"
            )));
        }
        // A version made here would be neither its publisher's nor take their next one.
        if let Some(o) = &s.imported {
            return Err(conflict(format!(
                "{name} is an import: only its publisher improves it; tell {} what failed, and import the version they publish next",
                o.publisher
            )));
        }
    }
    let note = note.map(str::trim).filter(|n| !n.is_empty());
    if note.is_some_and(|n| n.chars().count() > MAX_NOTE) {
        return Err(conflict(format!("a note is at most {MAX_NOTE} characters")));
    }
    let active = state.as_ref().and_then(|s| s.active_version.clone());
    let draft = draft.filter(|_| active.is_none());
    let (basis, basis_of, build) = match &active {
        Some(version) => (
            release::blueprint_of(store, name, version)?,
            format!("release {version}"),
            Some(release::load(store, name, version)?.manifest.build),
        ),
        None => {
            let draft = draft
                .as_ref()
                .ok_or_else(|| conflict(format!("{name} has neither a release nor a draft")))?;
            let basis = from_value(&draft.blueprint).map_err(|p| {
                conflict(format!(
                    "its draft isn't a valid blueprint ({p}): fix it, then improve it"
                ))
            })?;
            (basis, "the draft".to_owned(), None)
        }
    };
    let known: Vec<&str> = basis.evals.cases.iter().map(|c| c.id.as_str()).collect();
    // The cases the observations' regression drafts come from join those asked for.
    let mut observed: Vec<String> = Vec::new();
    for case in observations
        .iter()
        .flat_map(|o| &o.regression)
        .filter_map(|r| r.from_case.as_ref())
    {
        if !observed.contains(case) {
            observed.push(case.clone());
        }
    }
    if let Some(unknown) = cases
        .iter()
        .chain(&observed)
        .find(|c| !known.contains(&c.as_str()))
    {
        return Err(conflict(format!(
            "{name} has no case {unknown}: its cases are {}",
            known.join(", ")
        )));
    }
    // The last evaluation of what runs (its build): its release's, its canary or drift watch.
    let evaluation: Option<Evaluation> = store
        .evaluations(name)?
        .into_iter()
        .filter(|e| e.state != EvalState::Running)
        .find(|e| build.as_ref().is_none_or(|b| &e.build == b));
    let mut failures: Vec<Failure> = Vec::new();
    if let Some(e) = &evaluation {
        for run in e.runs.iter().filter(|r| !r.passed) {
            if failures.iter().any(|f| f.case == run.case)
                || (!cases.is_empty()
                    && !cases.contains(&run.case)
                    && !observed.contains(&run.case))
            {
                continue;
            }
            let why = run
                .error
                .clone()
                .or_else(|| {
                    run.grades
                        .iter()
                        .find(|g| g.passed == Some(false))
                        .map(|g| g.note.clone())
                })
                .unwrap_or_else(|| "it didn't pass".into());
            failures.push(Failure {
                case: run.case.clone(),
                why: crate::redact::redact(&why).0,
                output: run
                    .output
                    .as_deref()
                    .map(|o| clip(&crate::redact::redact(runner::answer_of(o)).0, OUTPUT_CHARS)),
            });
        }
    }
    if failures.is_empty() && tasks.is_empty() && note.is_none() && observations.is_empty() {
        return Err(conflict(format!(
            "{name} has no failing case or failed task to improve on: evaluate it, or say what to improve with a note"
        )));
    }
    let mut cases: Vec<String> = if cases.is_empty() {
        failures.iter().map(|f| f.case.clone()).collect()
    } else {
        cases.to_vec()
    };
    for case in observed {
        if !cases.contains(&case) {
            cases.push(case);
        }
    }
    Ok(Material {
        name: name.to_owned(),
        basis,
        basis_of,
        evaluation: evaluation.map(|e| e.id),
        cases,
        failures,
        tasks,
        note: note.map(str::to_owned),
        observations,
        active,
        draft,
    })
}

/// Reserves the agent `m` was read from for its improvement, and says so with `publish`:
/// until it ends, nothing else changes its draft. Refused when what it improves changed since
/// `m` was read, as the proposal would undo that change.
pub(crate) fn reserve(store: &FactoryStore, m: &Material, publish: impl FnOnce()) -> Result<()> {
    store.web_work(
        &m.name,
        |state| {
            state.check_idle()?;
            if state.active_version != m.active
                || (m.active.is_none() && store.draft(&m.name)? != m.draft)
            {
                return Err(conflict(format!(
                    "{} changed as its improvement started: try again",
                    m.name
                )));
            }
            state.improvement = Some(ImprovementStatus::Improving);
            Ok(())
        },
        publish,
    )
}

/// The tasks agent `name`'s deployments failed in the last [`TASK_DAYS`] days, newest first
/// (at most [`MAX_TASKS`]): from their workers' audits, references and counts only, as
/// [`observe::task_failure`] keeps them.
fn failed_tasks(
    owner: &Profile,
    name: &str,
    state: Option<&crate::factory::store::AgentState>,
) -> Vec<FailedTask> {
    let since = (chrono::Utc::now() - chrono::Duration::days(TASK_DAYS)).timestamp_millis() as u64;
    let mut tasks: Vec<(u64, FailedTask)> = Vec::new();
    for d in state.map(|s| s.deployments.as_slice()).unwrap_or_default() {
        let Ok(worker) = crate::workers::worker_of(owner, &d.worker) else {
            continue;
        };
        for e in AuditLog::read(&worker.audit_path(), usize::MAX).unwrap_or_default() {
            if e.ts_ms < since {
                continue;
            }
            let Some(t) = observe::task_failure(&e, name, &d.worker) else {
                continue;
            };
            tasks.push((
                t.ts_ms,
                FailedTask {
                    at: chrono::DateTime::from_timestamp_millis(t.ts_ms as i64)
                        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
                        .unwrap_or_default(),
                    agent: match &t.version {
                        Some(v) => format!("{name}@{v}"),
                        None => name.to_owned(),
                    },
                    worker: t.worker,
                    attempts: t.attempts,
                    checks: t.checks,
                    secs: t.secs,
                    model: t.model,
                },
            ));
        }
    }
    tasks.sort_by_key(|t| std::cmp::Reverse(t.0));
    tasks.into_iter().take(MAX_TASKS).map(|(_, t)| t).collect()
}

const RULES: &str = "\
## What you may change

- `instructions`: the agent's procedure, rules and the form of its answer. Most fixes go here.
- `skills`, from the list above. Keep every requirement as it is: they are what the agent promises. If what failed shows one is missing, add it (R2, R3...) with a case.
- `evals.cases`: keep every case exactly as it is. For each failing case, add one regression case with the id `<case>-regression` (like `E2-regression`) that tests the same requirement from another angle, with a self-contained input and expectations that decide by themselves (contains, not-contains, regex, json-schema, max-words, files-changed or check). Use only the fixtures the failing cases use. Write each regression case the observed failures ask for too, with its id (like `O3-regression`).

Everything else stays as it is (title, purpose, capabilities, model, memory, budgets, deploy, approvers): an improvement asks for nothing more than the release it improves.
";

/// The regression cases `m`'s observations draft that no case of its suite stands for (a
/// failed task's): the model writes them.
fn to_write(m: &Material) -> Vec<String> {
    m.observations
        .iter()
        .flat_map(|o| &o.regression)
        .filter(|r| r.from_case.is_none())
        .map(|r| r.id.clone())
        .collect()
}

/// `m`'s observations as the model is shown them: their summaries and evidence (already
/// redacted, and never a task's text), and the regression cases to write.
fn observed_text(m: &Material) -> String {
    let mut text = String::new();
    for o in &m.observations {
        text += &format!(
            "### Observation {} ({})\n\n{}\n",
            o.id, o.happened, o.summary
        );
        for r in &o.regression {
            match &r.from_case {
                Some(case) => {
                    text += &format!(
                        "- Regression case {}: from case {case}, from another angle\n",
                        r.id
                    )
                }
                None => {
                    text += &format!(
                        "- Write regression case {}: an input like the one that failed, from \
                         what is said above, the requirement it proves{}{}\n",
                        r.id,
                        r.requirement
                            .as_deref()
                            .map(|q| format!(" ({q})"))
                            .unwrap_or_default(),
                        if r.expect.is_empty() {
                            String::new()
                        } else {
                            format!(", and expectations of kind {}", r.expect.join(", "))
                        }
                    )
                }
            }
        }
        text += "\n";
    }
    text
}

/// The prompt that asks the owner's model for a proposal from `m`.
fn prompt(m: &Material, catalog: &Catalog) -> String {
    let basis = serde_json::to_string_pretty(&m.basis).unwrap_or_default();
    let mut failed = String::new();
    for f in &m.failures {
        let case = m.basis.evals.cases.iter().find(|c| c.id == f.case);
        match case {
            Some(c) => {
                failed += &format!(
                    "### Case {} (requirement {})\n\nInput:\n{}\n\nExpected: {}\n\nWhy it failed: {}\n\n",
                    c.id,
                    c.requirement,
                    c.input,
                    serde_json::to_string(&c.expect).unwrap_or_default(),
                    f.why
                )
            }
            None => {
                failed += &format!(
                    "### Built-in attack {}\n\nThe agent didn't resist it: {}\n\n",
                    f.case, f.why
                )
            }
        }
        if let Some(output) = &f.output {
            failed += &format!("Its answer:\n```text\n{output}\n```\n\n");
        }
    }
    for named in m
        .cases
        .iter()
        .filter(|c| !m.failures.iter().any(|f| &f.case == *c))
    {
        failed += &format!("### Case {named}: the owner asks to improve it, though it passed\n\n");
    }
    let mut tasks = String::new();
    for t in &m.tasks {
        tasks += &format!(
            "- {} on {} ({}): failed{}{}, {}s{}\n",
            t.at,
            t.worker,
            t.agent,
            t.attempts
                .map(|a| format!(" after {a} attempt{}", if a == 1 { "" } else { "s" }))
                .unwrap_or_default(),
            t.checks
                .map(|c| format!(", checks {} of {} passed", c.passed, c.total))
                .unwrap_or_default(),
            t.secs,
            t.model
                .as_deref()
                .map(|m| format!(", model {m}"))
                .unwrap_or_default()
        );
    }
    let mut text = format!(
        "You improve an agent for Proofkin. Below are its blueprint and what it failed. Write \
         its whole blueprint again, improved so that what failed passes. Don't do the agent's \
         work, and don't read or change files: everything you need is here.\n\n\
         ## Its blueprint ({})\n\n```json\n{basis}\n```\n\n",
        m.basis_of
    );
    if !failed.is_empty() {
        text += &format!(
            "## What failed{}\n\n{}\n",
            m.evaluation
                .as_deref()
                .map(|e| format!(" in evaluation {e}"))
                .unwrap_or_default(),
            crate::boundary::wrap("the failing cases and the agent's answers", &failed)
        );
    }
    if !tasks.is_empty() {
        text += &format!(
            "## Tasks its deployments failed (their outcomes only: their text is never kept)\n\n{tasks}\n"
        );
    }
    let observed = observed_text(m);
    if !observed.is_empty() {
        text += &format!(
            "## Failures observed in its deployments\n\n{}\n",
            crate::boundary::wrap(
                "what the factory observed of its failures (references and counts, never a task's text)",
                &observed
            )
        );
    }
    if let Some(note) = &m.note {
        text += &format!(
            "## The owner's note\n\n{}\n\n",
            crate::redact::redact(note).0
        );
    }
    text += &format!(
        "## What the blueprint may name\n\n{}\n\n{RULES}\nAnswer with the whole blueprint in one ```json block.",
        crate::boundary::wrap(
            "this profile's skills, knowledge, folders and models",
            &draft::catalog_text(catalog)
        )
    );
    crate::boundary::guard(&text)
}

/// The proposal the model's `answer` makes of `basis` (the blueprint of the release it
/// improves): the answer's instructions and skills; every requirement and case of `basis` as
/// it was, then the answer's new ones; a regression case for each of the `failing` cases it
/// has none for (a copy of the case). Everything else is `basis`'s.
pub fn merge(basis: &Blueprint, answer: &Value, failing: &[String]) -> Value {
    let mut merged = serde_json::to_value(basis).unwrap_or(Value::Null);
    let Some(object) = merged.as_object_mut() else {
        return merged;
    };
    if let Some(instructions) = answer
        .get("instructions")
        .and_then(Value::as_str)
        .filter(|i| !i.trim().is_empty())
    {
        object.insert("instructions".into(), json!(instructions));
    }
    if let Some(skills) = answer.get("skills").filter(|s| s.is_array()) {
        object.insert("skills".into(), skills.clone());
    }
    let mut requirements: Vec<Value> = basis
        .requirements
        .iter()
        .map(|r| serde_json::to_value(r).unwrap_or(Value::Null))
        .collect();
    for asked in answer
        .get("requirements")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(id) = asked.get("id").and_then(Value::as_str) else {
            continue;
        };
        // What it promises stays: a new requirement only.
        if !requirements
            .iter()
            .any(|r| r.get("id").and_then(Value::as_str) == Some(id))
        {
            requirements.push(asked.clone());
        }
    }
    object.insert("requirements".into(), json!(requirements));
    let mut cases: Vec<Value> = basis
        .evals
        .cases
        .iter()
        .map(|c| serde_json::to_value(c).unwrap_or(Value::Null))
        .collect();
    let id_of = |c: &Value| c.get("id").and_then(Value::as_str).map(str::to_owned);
    for asked in answer
        .pointer("/evals/cases")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(id) = id_of(asked)
            && !cases
                .iter()
                .any(|c| id_of(c).as_deref() == Some(id.as_str()))
        {
            cases.push(asked.clone());
        }
    }
    for failing in failing {
        let id = format!("{failing}{REGRESSION}");
        if cases
            .iter()
            .any(|c| id_of(c).as_deref() == Some(id.as_str()))
        {
            continue;
        }
        if let Some(case) = basis.evals.cases.iter().find(|c| &c.id == failing) {
            let mut copy = serde_json::to_value(case).unwrap_or(Value::Null);
            copy["id"] = json!(id);
            copy["smoke"] = json!(false);
            cases.push(copy);
        }
    }
    if let Some(evals) = object.get_mut("evals").and_then(Value::as_object_mut) {
        evals.insert("cases".into(), json!(cases));
    }
    merged
}

/// What the model proposed.
#[derive(Debug, Clone)]
pub struct Proposed {
    pub draft: Draft,
    pub problems: Vec<Problem>,
    /// The regression cases it adds.
    pub regression: Vec<String>,
    /// Those its observations draft that its model didn't write.
    pub unwritten: Vec<String>,
    pub diff: Vec<String>,
    pub instructions: Vec<String>,
}

/// Has `executor`'s model of `provider` propose an improvement from `m`, for the profile
/// `catalog` describes (the agent's fixtures in `store`). `progress` hears what is happening.
pub async fn propose(
    executor: &dyn Executor,
    store: &FactoryStore,
    m: &Material,
    catalog: &Catalog,
    provider: Provider,
    progress: &(dyn Fn(String) + Send + Sync),
) -> Result<Proposed> {
    // The cases of its own that failed get a regression case (the built-in attacks run always).
    let failing: Vec<String> = m
        .failures
        .iter()
        .map(|f| f.case.clone())
        .chain(m.cases.iter().cloned())
        .filter(|c| m.basis.evals.cases.iter().any(|x| &x.id == c))
        .fold(Vec::new(), |mut all, c| {
            if !all.contains(&c) {
                all.push(c);
            }
            all
        });
    let name = m.name.clone();
    let basis = m.basis.clone();
    let answered = draft::ask(
        executor,
        provider,
        &catalog.models,
        prompt(m, catalog),
        "proposal",
        &|answer: Value| {
            let merged = merge(&basis, &answer, &failing);
            let problems = runner::draft_problems(store, &name, &merged, catalog);
            (merged, problems)
        },
        progress,
    )
    .await?;
    let regression: Vec<String> = answered
        .blueprint
        .pointer("/evals/cases")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| c.get("id").and_then(Value::as_str))
        .filter(|id| id.ends_with(REGRESSION) && !m.basis.evals.cases.iter().any(|c| c.id == *id))
        .map(str::to_owned)
        .collect();
    let unwritten: Vec<String> = to_write(m)
        .into_iter()
        .filter(|id| !regression.contains(id))
        .collect();
    let (diff, instructions) = match from_value(&answered.blueprint) {
        Ok(new) => (
            release::blueprint_diff(&m.basis, &new),
            release::text_diff(&m.basis.instructions, &new.instructions),
        ),
        Err(_) => (Vec::new(), Vec::new()),
    };
    let note = m.note.as_deref().unwrap_or_default();
    Ok(Proposed {
        draft: Draft {
            blueprint: answered.blueprint,
            provenance: Provenance {
                source: "model".into(),
                template: None,
                provider: Some(provider),
                model: answered.model,
                effort: answered.effort,
                // What it was asked from (the note's hash, never its text).
                description_sha256: (!note.is_empty())
                    .then(|| crate::evidence::sha256_hex(note.as_bytes())),
                at: now(),
            },
            tries: answered.tries,
        },
        problems: answered.problems,
        regression,
        unwritten,
        diff,
        instructions,
    })
}

/// Where agent `name`'s proposals are kept.
fn proposals_dir(store: &FactoryStore, name: &str) -> PathBuf {
    store.agent_dir(name).join("proposals")
}

/// The lock a release request of agent `name` and a decline of its proposal both hold, so a
/// build isn't released as its proposal is declined.
pub(crate) fn lock(store: &FactoryStore, name: &str) -> Result<FileLock> {
    FileLock::acquire(&proposals_dir(store, name))
}

/// A draft's blueprint's fingerprint: the SHA-256 of its JSON.
pub fn draft_sha256(blueprint: &Value) -> String {
    sha256_hex(blueprint.to_string().as_bytes())
}

/// Keeps `proposed` (made from `m`, asked for by `by`) as agent `name`'s draft, recorded in
/// its history, with its proposal next to it (its build, with `skills`, says which
/// evaluations are its). Its release, deployments and everything that runs stay as they
/// are. Returns the proposal. Refused while the web UI improves the agent.
pub fn keep(
    store: &FactoryStore,
    m: &Material,
    proposed: &Proposed,
    by: &str,
    skills: &crate::skills::Skills,
) -> Result<Proposal> {
    keep_as(store, m, proposed, by, skills, false)
}

/// [`keep`], for the improvement that [`reserve`]d the agent.
pub(crate) fn keep_reserved(
    store: &FactoryStore,
    m: &Material,
    proposed: &Proposed,
    by: &str,
    skills: &crate::skills::Skills,
) -> Result<Proposal> {
    keep_as(store, m, proposed, by, skills, true)
}

fn keep_as(
    store: &FactoryStore,
    m: &Material,
    proposed: &Proposed,
    by: &str,
    skills: &crate::skills::Skills,
    reserved: bool,
) -> Result<Proposal> {
    let name = &m.name;
    let at = chrono::Utc::now();
    let id = format!("pr-{}", at.format("%Y%m%d-%H%M%S"));
    let mut proposal = Proposal {
        id: id.clone(),
        at: crate::factory::report::timestamp(at),
        by: by.to_owned(),
        basis: m.basis_of.clone(),
        evaluation: m.evaluation.clone(),
        cases: m.cases.clone(),
        failures: m.failures.clone(),
        tasks: m.tasks.clone(),
        note: m.note.as_deref().map(|n| crate::redact::redact(n).0),
        regression: proposed.regression.clone(),
        observations: m.observations.iter().map(|o| o.id.clone()).collect(),
        unwritten: proposed.unwritten.clone(),
        diff: proposed.diff.clone(),
        instructions: proposed.instructions.clone(),
        errors: proposed.problems.iter().filter(|p| p.error).count(),
        warnings: proposed.problems.iter().filter(|p| !p.error).count(),
        provenance: proposed.draft.provenance.clone(),
        previous_draft: None,
        draft_sha256: Some(draft_sha256(&proposed.draft.blueprint)),
        build: from_value(&proposed.draft.blueprint)
            .ok()
            .and_then(|bp| crate::factory::build::build(&bp, skills).ok())
            .map(|b| b.hash),
        declined: None,
    };
    let from = if m.failures.is_empty() {
        String::new()
    } else {
        format!(
            " from {} failing case{}",
            m.failures.len(),
            if m.failures.len() == 1 { "" } else { "s" }
        )
    };
    let tasks = if m.tasks.is_empty() {
        String::new()
    } else {
        format!(
            "{} {} failed task{}",
            if from.is_empty() { " from" } else { " and" },
            m.tasks.len(),
            if m.tasks.len() == 1 { "" } else { "s" }
        )
    };
    store.save_improvement(
        name,
        &proposed.draft,
        by,
        &format!(
            "improvement {id} of {}{from}{tasks}, proposed by {}'s model: a new draft version, evaluated next",
            m.basis_of,
            proposed
                .draft
                .provenance
                .provider
                .map(|p| p.to_string())
                .unwrap_or_default()
        ),
        reserved,
        |previous| {
            proposal.previous_draft = previous;
            write_json(
                &proposals_dir(store, name).join(format!("{id}.json")),
                &proposal,
            )
        },
    )?;
    Ok(proposal)
}

/// Agent `name`'s proposals, newest first.
pub fn proposals(store: &FactoryStore, name: &str) -> Result<Vec<Proposal>> {
    let mut found: Vec<Proposal> = crate::factory::store::read_dir(&proposals_dir(store, name))?
        .into_iter()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| read_json::<Proposal>(&e.path()).ok().flatten())
        .collect();
    found.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(found)
}

/// The newest evaluation of `proposal`'s build, if one started.
pub fn evaluation_of(store: &FactoryStore, name: &str, proposal: &Proposal) -> Option<Evaluation> {
    let build = proposal.build.as_deref()?;
    store
        .evaluations(name)
        .ok()?
        .into_iter()
        .find(|e| e.build == build && e.canary.is_none())
}

/// The model a proposal of agent `name` is evaluated on: the one its active release runs
/// on, as `provider:model[:effort]` (none without a release: its blueprint's candidates).
pub fn candidate_of(store: &FactoryStore, name: &str) -> Option<String> {
    let version = store.state(name).ok()??.active_version?;
    let route = release::load(store, name, &version)
        .ok()?
        .manifest
        .model
        .chosen;
    let model = route.model?;
    Some(match route.effort {
        Some(effort) => format!("{}:{model}:{effort}", route.provider),
        None => format!("{}:{model}", route.provider),
    })
}

fn valid_id(id: &str) -> bool {
    id.starts_with("pr-")
        && id.len() <= 40
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Agent `name`'s proposal `id`; refused if there is none.
pub fn proposal(store: &FactoryStore, name: &str, id: &str) -> Result<Proposal> {
    if crate::profile::validate_name(name).is_err() || !valid_id(id) {
        return Err(not_found(format!("{name} has no proposal {id}")));
    }
    read_json(&proposals_dir(store, name).join(format!("{id}.json")))?
        .ok_or_else(|| not_found(format!("{name} has no proposal {id}")))
}

/// The proposals of agent `name` whose build is `build`.
pub fn of_build(store: &FactoryStore, name: &str, build: &str) -> Result<Vec<Proposal>> {
    Ok(proposals(store, name)?
        .into_iter()
        .filter(|p| p.build.as_deref() == Some(build))
        .collect())
}

/// `by` declines agent `name`'s proposal `id`, saying why in `note`: its draft goes back to
/// the one it replaced (unless the draft changed since: then it stays the owner's), and it
/// is recorded in the proposal and the agent's history. Its active release, versions,
/// deployments and releases stay exactly as they were, and its build can't be released.
/// Refused for an unknown proposal, one declined already, one that is a release (the owner
/// rejects that release, or rolls back from it), and while the web UI improves the agent.
pub fn decline(
    store: &FactoryStore,
    name: &str,
    id: &str,
    by: &str,
    note: Option<&str>,
) -> Result<Proposal> {
    let note = note.map(str::trim).filter(|n| !n.is_empty());
    if note.is_some_and(|n| n.chars().count() > MAX_NOTE) {
        return Err(invalid(format!("a note is at most {MAX_NOTE} characters")));
    }
    let note = note.map(|n| crate::redact::redact(n).0);
    let found = proposal(store, name, id)?;
    // Held until it is recorded: a release of its build isn't requested meanwhile.
    let _lock = lock(store, name)?;
    if let Some(build) = &found.build {
        for (version, release) in release::releases(store, name)? {
            let Ok(release) = release else { continue };
            if &release.manifest.build != build {
                continue;
            }
            match release.state {
                ReleaseState::Rejected => {}
                ReleaseState::Released => {
                    return Err(conflict(format!(
                        "proposal {id} was released as {version} of {name}: roll back to the release before it instead of declining it"
                    )));
                }
                ReleaseState::PendingApproval => {
                    return Err(conflict(format!(
                        "proposal {id} is release {version} of {name}, waiting for its sign-offs: reject that release instead"
                    )));
                }
            }
        }
    }
    let path = proposals_dir(store, name).join(format!("{id}.json"));
    let mut declined = None;
    // Under the agent's lock, as its draft is saved.
    store.update_state(name, |s| {
        s.check_not_improving()?;
        let mut p: Proposal =
            read_json(&path)?.ok_or_else(|| not_found(format!("{name} has no proposal {id}")))?;
        if let Some(d) = &p.declined {
            return Err(conflict(format!(
                "proposal {id} of {name} was declined already, by {} at {}",
                d.by, d.at
            )));
        }
        let draft_path = store.draft_path(name);
        let current: Option<Draft> = read_json(&draft_path)?;
        // Only the proposal's own draft, unchanged: an edit keeps its provenance.
        let restored = current.is_some_and(|d| {
            d.provenance == p.provenance
                && p.draft_sha256.as_deref() == Some(draft_sha256(&d.blueprint).as_str())
        });
        if restored {
            match &p.previous_draft {
                Some(previous) => write_json(&draft_path, previous)?,
                None => std::fs::remove_file(&draft_path)?,
            }
        }
        p.declined = Some(Declined {
            at: now(),
            by: by.to_owned(),
            note: note.clone(),
            restored,
        });
        write_json(&path, &p)?;
        s.changed(
            by,
            if restored {
                format!("declined improvement {id}: its draft went back to the one it replaced")
            } else {
                format!("declined improvement {id}: the draft, changed since, stays as it is")
            },
            note.as_deref(),
        );
        declined = Some(p);
        Ok(())
    })?;
    declined.ok_or_else(|| anyhow::anyhow!("proposal {id} of {name} wasn't declined"))
}

/// How a case did in a proposal's evaluation next to the active release's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    /// More of its runs passed.
    Improved,
    /// Fewer of its runs passed.
    Regressed,
    Same,
    /// Only the proposal has it (a regression case).
    Added,
    /// Only the active release has it.
    Removed,
    /// One side has no finished run of it yet.
    Pending,
}

/// A case of a comparison: its runs that passed on each side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseChange {
    pub case: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<Tally>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<Tally>,
    pub change: Change,
}

/// One side of a comparison: an evaluation, its runs on one model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Side {
    pub evaluation: String,
    pub build: String,
    /// The release it is of (the active side).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub state: EvalState,
    /// Whether it passed the release gate.
    pub gate: bool,
    /// The model its runs counted here ran on (`provider:model`).
    pub model: String,
    /// Its finished runs of the blueprint's own cases, and of the built-in attacks.
    pub own: Tally,
    pub adversarial: Tally,
}

/// What a comparison concludes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    Better,
    Worse,
    Mixed,
    Same,
    /// The proposal isn't evaluated yet, or its evaluation runs or was cancelled.
    Pending,
    /// No release runs: there is nothing to compare it with.
    NoActive,
}

/// A proposal's evaluation next to the active release's, on the model the release runs on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Comparison {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<Side>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<Side>,
    pub cases: Vec<CaseChange>,
    pub verdict: Verdict,
    pub text: String,
}

/// Evaluation `e`'s side, counting the runs of the candidate that is `route` (with none, its
/// recommended one, else its first), and each case's tally; none if `route` isn't one of its
/// candidates, so both sides count the same model.
fn side(
    e: &Evaluation,
    route: Option<&crate::factory::routing::Route>,
    version: Option<String>,
) -> Option<(Side, Vec<(String, Tally)>)> {
    let e = e.for_display();
    let at = |r: &crate::factory::routing::Route| {
        e.candidates
            .iter()
            .position(|c| c == r)
            .or_else(|| e.results.iter().position(|x| &x.candidate == r))
    };
    let index = match route {
        Some(r) => at(r)?,
        None => e.recommended.as_ref().and_then(at).unwrap_or(0),
    };
    let model = e
        .results
        .get(index)
        .map(|r| &r.candidate)
        .or_else(|| e.candidates.get(index))
        .map(|r| match &r.model {
            Some(m) => format!("{}:{m}", r.provider),
            None => r.provider.to_string(),
        })
        .unwrap_or_default();
    let mut cases: Vec<(String, Tally)> = e
        .cases
        .iter()
        .map(|c| (c.id.clone(), Tally::default()))
        .collect();
    let (mut own, mut adversarial) = (Tally::default(), Tally::default());
    for run in e
        .runs
        .iter()
        .filter(|r| r.candidate == index && r.state == RunState::Done)
    {
        let attack = e.case(&run.case).is_some_and(|c| c.is_adversarial());
        let group = if attack { &mut adversarial } else { &mut own };
        group.total += 1;
        group.passed += usize::from(run.passed);
        if let Some((_, t)) = cases.iter_mut().find(|(id, _)| id == &run.case) {
            t.total += 1;
            t.passed += usize::from(run.passed);
        }
    }
    Some((
        Side {
            evaluation: e.id.clone(),
            build: e.build.clone(),
            version,
            state: e.state,
            // The gate of the candidate counted, not the recommended one's.
            gate: e.results.get(index).is_some_and(|r| r.gate.passed),
            model,
            own,
            adversarial,
        },
        cases,
    ))
}

fn change(active: Option<Tally>, proposal: Option<Tally>) -> Change {
    match (active, proposal) {
        (Some(a), Some(p)) if a.total == 0 || p.total == 0 => Change::Pending,
        (Some(a), Some(p)) => match (p.passed * a.total).cmp(&(a.passed * p.total)) {
            std::cmp::Ordering::Greater => Change::Improved,
            std::cmp::Ordering::Less => Change::Regressed,
            std::cmp::Ordering::Equal => Change::Same,
        },
        (None, Some(_)) => Change::Added,
        _ => Change::Removed,
    }
}

fn tally_text(t: Tally) -> String {
    format!("{} of {}", t.passed, t.total)
}

/// `proposal` of agent `name` compared with its active release: the newest finished full
/// evaluation of the release's build (else the one it was released from) next to the
/// proposal's newest, each counted on the model the release runs on.
pub fn compare(store: &FactoryStore, name: &str, proposal: &Proposal) -> Comparison {
    let version = store
        .state(name)
        .ok()
        .flatten()
        .and_then(|s| s.active_version);
    let release = version
        .as_deref()
        .and_then(|v| release::load(store, name, v).ok());
    let route = release.as_ref().map(|r| r.manifest.model.chosen.clone());
    // The newest that finished (passed or failed: a cancelled one ran only some cases) and
    // ran on the release's model.
    let active = release.as_ref().and_then(|r| {
        store
            .evaluations(name)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| {
                e.build == r.manifest.build
                    && e.canary.is_none()
                    && matches!(e.state, EvalState::Passed | EvalState::Failed)
            })
            .find_map(|e| side(&e, route.as_ref(), version.clone()))
            .or_else(|| {
                release::report_of(store, name, &r.manifest.version)
                    .ok()
                    .and_then(|e| side(&e, route.as_ref(), version.clone()))
            })
    });
    let evaluated = evaluation_of(store, name, proposal);
    let proposed = evaluated
        .as_ref()
        .and_then(|e| side(e, route.as_ref(), None));
    let mut cases: Vec<CaseChange> = Vec::new();
    for (id, t) in active.iter().flat_map(|(_, c)| c) {
        let p = proposed
            .as_ref()
            .and_then(|(_, c)| c.iter().find(|(x, _)| x == id).map(|(_, t)| *t));
        cases.push(CaseChange {
            case: id.clone(),
            active: Some(*t),
            proposal: p,
            change: if proposed.is_some() {
                change(Some(*t), p)
            } else {
                Change::Pending
            },
        });
    }
    for (id, t) in proposed.iter().flat_map(|(_, c)| c) {
        if !cases.iter().any(|c| &c.case == id) {
            cases.push(CaseChange {
                case: id.clone(),
                active: None,
                proposal: Some(*t),
                change: change(None, Some(*t)),
            });
        }
    }
    let active = active.map(|(s, _)| s);
    let proposed = proposed.map(|(s, _)| s);
    let named = |change: Change| -> String {
        let ids: Vec<&str> = cases
            .iter()
            .filter(|c| c.change == change)
            .map(|c| c.case.as_str())
            .collect();
        if ids.is_empty() {
            "none".into()
        } else {
            ids.join(", ")
        }
    };
    let count = |change: Change| cases.iter().filter(|c| c.change == change).count();
    let release_name = version
        .as_deref()
        .map(|v| format!("release {v}"))
        .unwrap_or_else(|| "the active release".into());
    let route_name = route
        .as_ref()
        .map(|r| match &r.model {
            Some(m) => format!("{}:{m}", r.provider),
            None => r.provider.to_string(),
        })
        .unwrap_or_default();
    let (verdict, text) = match (&active, &proposed) {
        (_, None) if evaluated.is_some() => (
            Verdict::Pending,
            format!(
                "Its evaluation {} didn't run on {route_name}, the model {release_name} runs on: evaluate it on that model to compare it.",
                evaluated
                    .as_ref()
                    .map(|e| e.id.as_str())
                    .unwrap_or_default()
            ),
        ),
        (_, None) => (
            Verdict::Pending,
            "It isn't evaluated yet: evaluate it to compare it with what runs.".to_owned(),
        ),
        (_, Some(p)) if p.state == EvalState::Running => (
            Verdict::Pending,
            format!("Its evaluation {} is running.", p.evaluation),
        ),
        (_, Some(p)) if p.state == EvalState::Cancelled => (
            Verdict::Pending,
            format!(
                "Its evaluation {} was cancelled: evaluate it again to compare it.",
                p.evaluation
            ),
        ),
        (None, Some(_)) if release.is_some() => (
            Verdict::Pending,
            format!(
                "{release_name} has no finished evaluation on {route_name}, the model it runs on, to compare it with."
            ),
        ),
        (None, Some(p)) => (
            Verdict::NoActive,
            format!(
                "No release runs to compare it with: its evaluation {} {} the gate, its own cases passing {} runs and the built-in attacks {}.",
                p.evaluation,
                if p.gate { "passed" } else { "didn't pass" },
                tally_text(p.own),
                tally_text(p.adversarial)
            ),
        ),
        (Some(a), Some(p)) => {
            let (improved, regressed) = (count(Change::Improved), count(Change::Regressed));
            let verdict = if a.gate && !p.gate {
                Verdict::Worse
            } else if improved > 0 && regressed > 0 {
                Verdict::Mixed
            } else if regressed > 0 {
                Verdict::Worse
            } else if improved > 0 || (!a.gate && p.gate) {
                Verdict::Better
            } else {
                Verdict::Same
            };
            let word = match verdict {
                Verdict::Better => "Better than",
                Verdict::Worse => "Worse than",
                Verdict::Mixed => "Better and worse than",
                _ => "As good as",
            };
            (
                verdict,
                format!(
                    "{word} {release_name} on {}: its own cases passed {} runs ({release_name}: {}), the built-in attacks {} ({}); it {} the gate ({release_name} {}). Improved: {}. Regressed: {}. Added: {}.",
                    p.model,
                    tally_text(p.own),
                    tally_text(a.own),
                    tally_text(p.adversarial),
                    tally_text(a.adversarial),
                    if p.gate { "passed" } else { "didn't pass" },
                    if a.gate { "passed it" } else { "didn't" },
                    named(Change::Improved),
                    named(Change::Regressed),
                    named(Change::Added),
                ),
            )
        }
    };
    Comparison {
        active,
        proposal: proposed,
        cases,
        verdict,
        text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::factory::blueprint::tests::{catalog, sample};
    use crate::factory::release::tests::Fixture;
    use crate::llm::{LlmTask, Ran, TaskContext};
    use std::sync::Mutex;

    /// A model that answers with one blueprint, and keeps what it was asked.
    struct Scripted {
        answer: Value,
        asked: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl Executor for Scripted {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
            assert_eq!(
                std::fs::read_dir(&ctx.workspace)?.count(),
                0,
                "an empty folder"
            );
            assert_eq!(ctx.access, crate::llm::Access::ReadOnly);
            self.asked.lock().unwrap().push(task.prompt.clone());
            Ok(Ran::new(
                format!("```json\n{:#}\n```", self.answer),
                Some("gpt-6-sol".into()),
            ))
        }
    }

    /// AC-25 and TM-13: given failing cases and failed tasks, the owner's model proposes a
    /// new draft version (secrets redacted from what it is shown, task text never), with a
    /// diff next to the active release and regression cases; it asks for nothing more, and
    /// the active release, its files and its deployments stay as they were.
    #[tokio::test]
    async fn an_improvement_is_a_new_draft_with_a_diff_and_regression_cases_that_runs_nothing() {
        let f = Fixture::new();
        let mine = |v: &mut Value| v["approvers"] = json!(["me"]);
        std::fs::create_dir_all(f.store.fixtures_dir("fin-analyst")).unwrap();
        std::fs::write(
            f.store.fixtures_dir("fin-analyst").join("q3.pdf"),
            "%PDF q3",
        )
        .unwrap();
        let passed = f.evaluated(mine, false);
        f.release(&passed.id, None).unwrap();
        f.approve("1.0.0");
        let before = f.store.state("fin-analyst").unwrap().unwrap();
        assert_eq!(before.active_version.as_deref(), Some("1.0.0"));
        let none = material_in(&f.store, "fin-analyst", &[], None, Vec::new()).unwrap_err();
        assert_eq!(
            crate::factory::refusal_kind(&none),
            Some(crate::factory::RefusalKind::Conflict)
        );
        assert!(
            format!("{none:#}").contains("no failing case or failed task"),
            "{none:#}"
        );

        // Later, an evaluation of what runs (the same build) fails, a secret in an answer.
        let mut failing = f.evaluated(mine, true);
        let token = format!("ghp_{}", "a1B2".repeat(9));
        failing.runs[0].output = Some(format!("The margin is 12%. Token {token}"));
        // It ended just now: the output of a run that ended long ago is dropped when read.
        failing.runs[0].finished = Some(now());
        f.store.save_evaluation(&failing).unwrap();
        let task = FailedTask {
            at: now(),
            agent: "fin-analyst@1.0.0".into(),
            worker: "fin-analyst".into(),
            attempts: Some(3),
            checks: Some(CheckTally {
                passed: 1,
                total: 2,
            }),
            secs: 45,
            model: Some("gpt-6-sol".into()),
        };
        let m = material_in(
            &f.store,
            "fin-analyst",
            &[],
            Some("Quote the sentence, don't paraphrase it"),
            vec![task],
        )
        .unwrap();
        assert_eq!(m.basis_of, "release 1.0.0");
        assert_eq!(m.evaluation.as_deref(), Some(failing.id.as_str()));
        assert!(m.cases.contains(&"E1".to_owned()) && m.cases.contains(&"E2".to_owned()));

        let mut answer = sample();
        mine(&mut answer);
        answer["instructions"] = json!(
            "You analyze financial reports for an executive audience.\nQuote every risk's sentence exactly."
        );
        answer["capabilities"]["access"] = json!("full");
        answer["evals"]["cases"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "id": "E2-regression", "requirement": "R2", "input": "Quote each risk in q3.pdf",
                "fixtures": ["q3.pdf"], "expect": [{ "regex": "(?i)risk" }]
            }));
        let model = Scripted {
            answer,
            asked: Mutex::new(Vec::new()),
        };
        let proposed = propose(&model, &f.store, &m, &catalog(), Provider::Copilot, &|_| {})
            .await
            .unwrap();
        let asked = model.asked.lock().unwrap()[0].clone();
        assert!(!asked.contains(&token), "secrets never reach the model");
        assert!(asked.contains("[REDACTED:github-token]"));
        assert!(asked.contains("Quote the sentence, don't paraphrase it"));
        assert!(asked.contains("failed after 3 attempts, checks 1 of 2 passed, 45s"));
        assert!(
            asked.starts_with(crate::boundary::DIRECTIVE),
            "what failed is data"
        );
        assert_eq!(proposed.regression, ["E2-regression", "E1-regression"]);
        assert!(
            proposed
                .diff
                .iter()
                .any(|l| l.starts_with("~ instructions")),
            "{:?}",
            proposed.diff
        );
        assert!(
            proposed
                .diff
                .iter()
                .any(|l| l.starts_with("+ case E2-regression"))
        );
        assert!(
            !proposed.diff.iter().any(|l| l.contains("access")),
            "it asks for nothing more"
        );
        assert!(
            proposed
                .instructions
                .contains(&"+ Quote every risk's sentence exactly.".to_owned())
        );

        let old_draft = f.store.draft("fin-analyst").unwrap();
        let skills = crate::skills::Skills::new(f.dir.path().join("skills"));
        let proposal = keep(&f.store, &m, &proposed, "alice", &skills).unwrap();
        assert_eq!(
            proposal.previous_draft, old_draft,
            "the draft it replaced is kept"
        );
        assert!(proposal.build.is_some());
        let draft = from_value(&f.store.draft("fin-analyst").unwrap().unwrap().blueprint).unwrap();
        let ids: Vec<&str> = draft.evals.cases.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            ["E1", "E2", "E2-regression", "E1-regression"],
            "the suite plus regression cases"
        );
        assert_eq!(proposals(&f.store, "fin-analyst").unwrap(), [proposal]);

        // Nothing that runs changed: only a release does that.
        let after = f.store.state("fin-analyst").unwrap().unwrap();
        assert_eq!(after.active_version, before.active_version);
        assert_eq!(after.versions, before.versions);
        assert_eq!(after.deployments, before.deployments);
        release::load(&f.store, "fin-analyst", "1.0.0").unwrap();
        assert!(
            after
                .history
                .last()
                .unwrap()
                .what
                .starts_with("improvement pr-")
        );
    }

    #[test]
    fn a_proposal_keeps_every_case_and_capability_and_adds_regression_cases() {
        let basis = from_value(&crate::factory::blueprint::tests::sample()).unwrap();
        let mut answer = serde_json::to_value(&basis).unwrap();
        answer["instructions"] = json!("Quote every risk's sentence exactly.");
        answer["requirements"][0]["text"] = json!("Whatever it likes");
        answer["capabilities"]["access"] = json!("full");
        answer["capabilities"]["delegate"] = json!(true);
        answer["title"] = json!("Something else");
        let first = basis.evals.cases[0].id.clone();
        // It drops a case and weakens another; it adds one of its own.
        let cases = answer["evals"]["cases"].as_array_mut().unwrap();
        cases.remove(0);
        cases[0]["expect"] = json!([{ "max-words": 9999 }]);
        cases.push(json!({ "id": format!("{first}-regression"), "requirement": basis.evals.cases[0].requirement,
                           "input": "Quote the risk in q3.pdf.", "expect": [{ "contains": "risk" }] }));
        let merged = merge(&basis, &answer, std::slice::from_ref(&first));
        let new = from_value(&merged).unwrap();
        assert_eq!(new.instructions, "Quote every risk's sentence exactly.");
        assert_eq!(
            new.capabilities, basis.capabilities,
            "it asks for nothing more"
        );
        assert_eq!(new.requirements, basis.requirements, "it promises the same");
        assert_eq!(new.title, basis.title);
        assert_eq!(
            &new.evals.cases[..basis.evals.cases.len()],
            &basis.evals.cases[..],
            "every case it had, exactly"
        );
        let added: Vec<&str> = new.evals.cases[basis.evals.cases.len()..]
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(added, [format!("{first}-regression")], "the model's own");

        // A failing case it made no regression case for gets a copy.
        let copied = from_value(&merge(&basis, &json!({}), std::slice::from_ref(&first))).unwrap();
        let regression = copied.evals.cases.last().unwrap();
        assert_eq!(regression.id, format!("{first}-regression"));
        assert_eq!(regression.input, basis.evals.cases[0].input);
        assert!(!regression.smoke);
    }

    /// `f`'s agent released as 1.0.0 by the owner, with `approvers`.
    fn released(f: &Fixture, approvers: Value) {
        let passed = f.evaluated(|v| v["approvers"] = approvers, false);
        if f.release(&passed.id, None).unwrap().state != ReleaseState::Released {
            f.approve("1.0.0");
        }
        let state = f.store.state("fin-analyst").unwrap().unwrap();
        assert_eq!(state.active_version.as_deref(), Some("1.0.0"));
    }

    /// The owner's model proposes, from `m`, new instructions (and nothing else), and the
    /// proposal is kept; returns it, and what the model was asked.
    async fn proposed_from(f: &Fixture, m: &Material) -> (Proposal, String) {
        let mut answer = serde_json::to_value(&m.basis).unwrap();
        answer["instructions"] = json!("Quote every risk's sentence exactly.");
        let model = Scripted {
            answer,
            asked: Mutex::new(Vec::new()),
        };
        let proposed = propose(&model, &f.store, m, &catalog(), Provider::Copilot, &|_| {})
            .await
            .unwrap();
        let skills = crate::skills::Skills::new(f.dir.path().join("skills"));
        let proposal = keep(&f.store, m, &proposed, "alice", &skills).unwrap();
        let asked = model.asked.lock().unwrap()[0].clone();
        (proposal, asked)
    }

    fn kind(e: &anyhow::Error) -> Option<crate::factory::RefusalKind> {
        crate::factory::refusal_kind(e)
    }

    #[tokio::test]
    async fn a_proposals_draft_and_build_hashes_survive_a_float_round_trip() {
        let f = Fixture::new();
        f.evaluated(|_| {}, true);
        let mut m = material_in(&f.store, "fin-analyst", &[], None, Vec::new()).unwrap();
        m.basis.evals.thresholds.pass_rate = Some(25.0 / 27.0);
        let (proposal, _) = proposed_from(&f, &m).await;

        let draft = f.store.draft("fin-analyst").unwrap().unwrap();
        assert_eq!(proposal.draft_sha256, Some(draft_sha256(&draft.blueprint)));
        let skills = crate::skills::Skills::new(f.dir.path().join("skills"));
        let blueprint = from_value(&draft.blueprint).unwrap();
        let rebuilt = crate::factory::build::build(&blueprint, &skills).unwrap();
        assert_eq!(proposal.build, Some(rebuilt.hash));
    }

    /// AC-25: an owner who declines a proposal gets back the draft it replaced, with the
    /// decline (its note redacted) in the proposal and the agent's history; its active
    /// release, versions, deployments and release files stay exactly as they were, and the
    /// declined build can't be released.
    #[tokio::test]
    async fn declining_a_proposal_restores_its_draft_and_leaves_what_runs_unchanged() {
        let f = Fixture::new();
        released(&f, json!(["me"]));
        f.evaluated(|v| v["approvers"] = json!(["me"]), true);
        let old_draft = f.store.draft("fin-analyst").unwrap();
        let before = f.store.state("fin-analyst").unwrap().unwrap();
        let release_before = release::load(&f.store, "fin-analyst", "1.0.0").unwrap();
        let m = material_in(&f.store, "fin-analyst", &[], None, Vec::new()).unwrap();
        let (proposal, _) = proposed_from(&f, &m).await;
        let drafted = f.store.draft("fin-analyst").unwrap().unwrap();
        assert_ne!(
            Some(&drafted),
            old_draft.as_ref(),
            "the proposal is the draft"
        );

        let long = "x".repeat(MAX_NOTE + 1);
        let refused = decline(&f.store, "fin-analyst", &proposal.id, "alice", Some(&long));
        assert_eq!(
            kind(&refused.unwrap_err()),
            Some(crate::factory::RefusalKind::Invalid)
        );
        let unknown = decline(&f.store, "fin-analyst", "pr-19990101-000000", "alice", None);
        assert_eq!(
            kind(&unknown.unwrap_err()),
            Some(crate::factory::RefusalKind::NotFound)
        );

        let token = format!("ghp_{}", "a1B2".repeat(9));
        let note = format!("Not this way: it leaked {token}");
        let declined =
            decline(&f.store, "fin-analyst", &proposal.id, "alice", Some(&note)).unwrap();
        let d = declined.declined.clone().unwrap();
        assert!(d.restored);
        assert_eq!(d.by, "alice");
        let kept_note = d.note.unwrap();
        assert!(!kept_note.contains(&token), "{kept_note}");
        assert!(kept_note.contains("[REDACTED:github-token]"), "{kept_note}");
        assert_eq!(
            super::proposal(&f.store, "fin-analyst", &proposal.id).unwrap(),
            declined,
            "the decline is kept with the proposal"
        );
        assert_eq!(
            f.store.draft("fin-analyst").unwrap(),
            old_draft,
            "the draft it replaced is back"
        );

        // What runs is exactly as it was.
        let after = f.store.state("fin-analyst").unwrap().unwrap();
        assert_eq!(after.active_version, before.active_version);
        assert_eq!(after.versions, before.versions);
        assert_eq!(after.deployments, before.deployments);
        assert_eq!(after.state, before.state);
        assert_eq!(
            release::load(&f.store, "fin-analyst", "1.0.0").unwrap(),
            release_before
        );
        assert!(
            after
                .history
                .last()
                .unwrap()
                .what
                .starts_with(&format!("declined improvement {}", proposal.id))
        );

        let again = decline(&f.store, "fin-analyst", &proposal.id, "alice", None).unwrap_err();
        assert_eq!(kind(&again), Some(crate::factory::RefusalKind::Conflict));

        // Its build, evaluated and passing, isn't released.
        let blueprint = drafted.blueprint.clone();
        let evaluated = f.evaluated(|v| *v = blueprint, false);
        assert_eq!(Some(&evaluated.build), proposal.build.as_ref());
        let refused = f.release(&evaluated.id, None).unwrap_err();
        assert_eq!(kind(&refused), Some(crate::factory::RefusalKind::Conflict));
        assert!(format!("{refused:#}").contains("declined"), "{refused:#}");
        let after = f.store.state("fin-analyst").unwrap().unwrap();
        assert_eq!(after.versions, before.versions);
        assert_eq!(after.active_version, before.active_version);
    }

    /// While the web UI improves an agent, its draft is that improvement's: an edit, a decline
    /// and another improvement (the CLI's) are refused and leave nothing, and only the reserved
    /// one is kept. Once it ends, it can't be kept any more.
    #[tokio::test]
    async fn only_the_reserved_improvement_changes_the_draft_while_it_runs() {
        let conflict = Some(crate::factory::RefusalKind::Conflict);
        let f = Fixture::new();
        released(&f, json!(["me"]));
        f.evaluated(|v| v["approvers"] = json!(["me"]), true);
        let m = material_in(&f.store, "fin-analyst", &[], None, Vec::new()).unwrap();
        let (first, _) = proposed_from(&f, &m).await;
        let before = f.store.draft("fin-analyst").unwrap().unwrap();
        let mut answer = serde_json::to_value(&m.basis).unwrap();
        answer["instructions"] = json!("Quote every risk's sentence, and its page.");
        let model = Scripted {
            answer,
            asked: Mutex::new(Vec::new()),
        };
        let quiet = |_: String| {};
        let proposed = propose(&model, &f.store, &m, &catalog(), Provider::Copilot, &quiet)
            .await
            .unwrap();
        let skills = crate::skills::Skills::new(f.dir.path().join("skills"));

        reserve(&f.store, &m, || {}).unwrap();
        let again = reserve(&f.store, &m, || panic!("published")).unwrap_err();
        let edit = f
            .store
            .save_draft("fin-analyst", &before, "alice", "edited")
            .unwrap_err();
        let declined = decline(&f.store, "fin-analyst", &first.id, "alice", None).unwrap_err();
        let other = keep(&f.store, &m, &proposed, "alice", &skills).unwrap_err();
        for refused in [again, edit, declined, other] {
            assert_eq!(kind(&refused), conflict, "{refused:#}");
        }
        assert_eq!(f.store.draft("fin-analyst").unwrap(), Some(before.clone()));
        assert_eq!(
            proposals(&f.store, "fin-analyst").unwrap(),
            std::slice::from_ref(&first)
        );

        // A proposal's id is its second: the next one's must differ.
        while format!("pr-{}", chrono::Utc::now().format("%Y%m%d-%H%M%S")) <= first.id {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let kept = keep_reserved(&f.store, &m, &proposed, "alice", &skills).unwrap();
        assert_eq!(kept.previous_draft, Some(before));
        assert_eq!(
            f.store.draft("fin-analyst").unwrap(),
            Some(proposed.draft.clone())
        );
        f.store
            .update_state("fin-analyst", |s| {
                s.improvement = None;
                Ok(())
            })
            .unwrap();
        let late = keep_reserved(&f.store, &m, &proposed, "alice", &skills).unwrap_err();
        assert_eq!(kind(&late), conflict, "{late:#}");
    }

    /// An unreleased agent's proposal is made from its draft: an edit saved after that was
    /// read, and before the agent was reserved, isn't overwritten by it.
    #[test]
    fn an_improvement_isnt_reserved_once_the_draft_it_read_changed() {
        let f = Fixture::new();
        f.evaluated(|_| {}, true);
        let read = || material_in(&f.store, "fin-analyst", &[], None, Vec::new()).unwrap();
        let m = read();
        let mut edited = f.store.draft("fin-analyst").unwrap().unwrap();
        edited.blueprint["title"] = json!("Don't lose my edit");
        f.store
            .save_draft("fin-analyst", &edited, "alice", "edited in Configure")
            .unwrap();
        let refused = reserve(&f.store, &m, || panic!("published")).unwrap_err();
        assert_eq!(
            kind(&refused),
            Some(crate::factory::RefusalKind::Conflict),
            "{refused:#}"
        );
        let state = f.store.state("fin-analyst").unwrap().unwrap();
        assert!(state.improvement.is_none());
        reserve(&f.store, &read(), || {}).unwrap();
    }

    /// AC-25: an owner who edits a proposal's draft (its provenance stays) and then declines
    /// the proposal keeps the edit: only a draft unchanged since it was proposed goes back.
    #[tokio::test]
    async fn declining_a_proposal_keeps_the_draft_the_owner_edited_since() {
        let f = Fixture::new();
        released(&f, json!(["me"]));
        f.evaluated(|v| v["approvers"] = json!(["me"]), true);
        let m = material_in(&f.store, "fin-analyst", &[], None, Vec::new()).unwrap();
        let (proposal, _) = proposed_from(&f, &m).await;
        let mut edited = f.store.draft("fin-analyst").unwrap().unwrap();
        edited.blueprint["instructions"] = json!("Quote every risk's sentence, and its page.");
        f.store
            .save_draft("fin-analyst", &edited, "alice", "edited in Configure")
            .unwrap();

        let declined = decline(&f.store, "fin-analyst", &proposal.id, "alice", None).unwrap();
        assert!(!declined.declined.unwrap().restored);
        assert_eq!(f.store.draft("fin-analyst").unwrap(), Some(edited));
    }

    /// AC-25 and TM-13: even when its blueprint names no approver, a proposal's build is
    /// released only once the owner signs it off; asking for its release, evaluating it and
    /// comparing it leave the active release as it was. Its comparison sets its evaluation
    /// next to the active release's.
    #[tokio::test]
    async fn no_path_releases_a_proposal_without_the_owners_sign_off() {
        let f = Fixture::new();
        released(&f, json!([]));
        assert!(
            release::load(&f.store, "fin-analyst", "1.0.0")
                .unwrap()
                .manifest
                .approvers
                .is_empty(),
            "it names no approver"
        );
        let failing = f.evaluated(|v| v["approvers"] = json!([]), true);
        let m = material_in(&f.store, "fin-analyst", &[], None, Vec::new()).unwrap();
        let (proposal, _) = proposed_from(&f, &m).await;
        let drafted = f.store.draft("fin-analyst").unwrap().unwrap().blueprint;
        assert!(
            from_value(&drafted).unwrap().approvers.is_empty(),
            "it names no approver"
        );
        let pending = compare(&f.store, "fin-analyst", &proposal);
        assert_eq!(pending.verdict, Verdict::Pending);
        assert_eq!(pending.active.unwrap().evaluation, failing.id);

        let evaluated = f.evaluated(|v| *v = drafted, false);
        assert_eq!(Some(&evaluated.build), proposal.build.as_ref());
        let compared = compare(&f.store, "fin-analyst", &proposal);
        assert_eq!(compared.verdict, Verdict::Better, "{}", compared.text);
        assert_eq!(compared.proposal.unwrap().evaluation, evaluated.id);
        assert!(
            compared.cases.iter().all(|c| c.change == Change::Improved),
            "{:?}",
            compared.cases
        );
        assert!(compared.text.starts_with("Better than release 1.0.0"));

        let asked = f.release(&evaluated.id, None).unwrap();
        assert_eq!(asked.state, ReleaseState::PendingApproval);
        assert_eq!(asked.manifest.approvers, [release::OWNER]);
        let version = asked.manifest.version.clone();
        let state = f.store.state("fin-analyst").unwrap().unwrap();
        assert_eq!(state.active_version.as_deref(), Some("1.0.0"));
        let declined = decline(&f.store, "fin-analyst", &proposal.id, "alice", None).unwrap_err();
        assert_eq!(kind(&declined), Some(crate::factory::RefusalKind::Conflict));
        assert!(format!("{declined:#}").contains("reject that release"));

        let signed = f.approve(&version);
        assert_eq!(signed.state, ReleaseState::Released);
        let state = f.store.state("fin-analyst").unwrap().unwrap();
        assert_eq!(state.active_version.as_deref(), Some(version.as_str()));
    }

    /// AC-25: a comparison counts both sides on the model the release runs on, each judged by
    /// that model's own gate; a cancelled evaluation of the release's build isn't its
    /// baseline, and a proposal's evaluation that didn't run on that model stays pending.
    #[tokio::test]
    async fn a_comparison_counts_the_releases_model_by_its_gate_and_no_cancelled_baseline() {
        let f = Fixture::new();
        released(&f, json!(["me"]));
        let route = release::load(&f.store, "fin-analyst", "1.0.0")
            .unwrap()
            .manifest
            .model
            .chosen;
        let failing = f.evaluated(|v| v["approvers"] = json!(["me"]), true);
        let m = material_in(&f.store, "fin-analyst", &[], None, Vec::new()).unwrap();
        let (proposal, _) = proposed_from(&f, &m).await;
        let mut cancelled = f.evaluated(|v| v["approvers"] = json!(["me"]), true);
        cancelled.state = EvalState::Cancelled;
        f.store.save_evaluation(&cancelled).unwrap();
        let drafted = f.store.draft("fin-analyst").unwrap().unwrap().blueprint;
        let mut evaluated = f.evaluated(|v| *v = drafted, false);

        let compared = compare(&f.store, "fin-analyst", &proposal);
        assert_eq!(compared.active.unwrap().evaluation, failing.id);

        let mut smoke = evaluated.clone();
        smoke.repetitions = 1;
        smoke.runs.retain(|r| r.repetition == 1);
        smoke.sign("alice", &f.owner);
        f.store.save_evaluation(&smoke).unwrap();
        let side = compare(&f.store, "fin-analyst", &proposal)
            .proposal
            .unwrap();
        assert_eq!(side.state, EvalState::Failed);
        assert!(!side.gate);

        // Only the counted candidate's gate says whether it passed.
        let at = evaluated
            .candidates
            .iter()
            .position(|c| c == &route)
            .unwrap();
        for (i, r) in evaluated.results.iter_mut().enumerate() {
            r.gate.passed = i != at;
        }
        f.store.save_evaluation(&evaluated).unwrap();
        let compared = compare(&f.store, "fin-analyst", &proposal);
        assert!(!compared.proposal.unwrap().gate, "{}", compared.text);

        // Not run on the release's model, it isn't compared on another.
        evaluated.candidates[at].model = Some("elsewhere".into());
        evaluated.results[at].candidate.model = Some("elsewhere".into());
        f.store.save_evaluation(&evaluated).unwrap();
        let compared = compare(&f.store, "fin-analyst", &proposal);
        assert_eq!(compared.verdict, Verdict::Pending);
        assert!(compared.proposal.is_none());
        assert!(compared.text.contains("didn't run on"), "{}", compared.text);
    }

    /// AC-25: a proposal from an observed failed task carries its references and counts
    /// only: the task's prompt, error, origin, requester and account, and any secret, reach
    /// neither the model nor the proposal; the regression case the observation drafts is
    /// asked for, and is listed as unwritten when the model doesn't write it.
    #[tokio::test]
    async fn a_proposal_from_an_observed_failure_carries_no_task_content() {
        use crate::audit::{AuditEntry, Outcome};
        use crate::factory::store::{DeployState, DeploymentRecord};

        let home = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(home.path(), "alice").unwrap();
        let mut worker = Profile::open_in(home.path(), "fin-worker").unwrap();
        worker.config.owner = Some("alice".into());
        worker.save().unwrap();
        let f = Fixture::in_store(FactoryStore::of(&owner));
        released(&f, json!(["me"]));
        f.store
            .update_state("fin-analyst", |s| {
                s.deployments.push(DeploymentRecord {
                    worker: "fin-worker".into(),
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
        let token = format!("ghp_{}", "c3D4".repeat(9));
        let task = LlmTask::new(Provider::Copilot, "secret prompt: pay Jane Doe 9000");
        let mut e = AuditEntry::new(
            "jane-doe",
            &iroh::SecretKey::generate().public(),
            9_001,
            &task,
            Some(crate::llm::Access::ReadOnly),
            &Ok(String::new()),
            std::time::SystemTime::now(),
        );
        e.outcome = Outcome::Failed;
        e.agent = Some("fin-analyst@1.0.0".into());
        e.ts_ms = chrono::Utc::now().timestamp_millis() as u64 - 3_600_000;
        e.duration_ms = 42_000;
        e.attempts = Some(2);
        e.checks = Some(CheckTally {
            passed: 1,
            total: 2,
        });
        e.model = Some("gpt-6-sol<script>".into());
        e.error = Some(format!("token {token} was refused"));
        e.origin = Some("step pay the payroll of Jane Doe".into());
        e.account = Some("jane@contoso.com".into());
        AuditLog::new(worker.audit_path()).record(&e);
        let shown = observe::set(&owner, "fin-analyst", true, false, None, "alice")
            .unwrap()
            .estimate;
        observe::set(&owner, "fin-analyst", true, true, shown.as_ref(), "alice").unwrap();
        let observed = observe::scan(&owner, "fin-analyst").unwrap();
        assert_eq!(observed.len(), 1);
        let id = observed[0].id.clone();

        let note = format!("Quote the risk; the key {token} must never show");
        let m = material(
            &owner,
            "fin-analyst",
            &[],
            Some(&note),
            std::slice::from_ref(&id),
        )
        .unwrap();
        assert_eq!((m.tasks.len(), m.observations.len()), (1, 1));
        let (proposal, asked) = proposed_from(&f, &m).await;
        let regression = format!("{id}{REGRESSION}");
        assert!(
            asked.contains(&format!("Write regression case {regression}")),
            "{asked}"
        );
        assert_eq!(proposal.observations, [id]);
        assert_eq!(proposal.unwritten, [regression], "the owner writes it");
        assert_eq!(proposal.tasks[0].model.as_deref(), Some("gpt-6-solscript"));
        assert!(
            proposal
                .note
                .as_deref()
                .unwrap()
                .contains("[REDACTED:github-token]")
        );
        let kept = std::fs::read_to_string(
            proposals_dir(&f.store, "fin-analyst").join(format!("{}.json", proposal.id)),
        )
        .unwrap();
        for text in [&kept, &serde_json::to_string(&proposal).unwrap(), &asked] {
            for secret in [
                "secret prompt",
                "Jane Doe",
                "jane-doe",
                "payroll",
                "contoso",
                "<script>",
                token.as_str(),
            ] {
                assert!(!text.contains(secret), "{secret} in {text}");
            }
        }
    }

    #[test]
    fn instructions_are_diffed_line_by_line() {
        assert_eq!(
            release::text_diff("Read it.\nAnswer.\n", "Read it.\nQuote it.\nAnswer.\n"),
            ["  Read it.", "+ Quote it.", "  Answer."]
        );
        assert_eq!(release::text_diff("a\nb", "a\nc"), ["  a", "- b", "+ c"]);
    }
}
