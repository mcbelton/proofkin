//! Resuming a plan run that stopped (`proofkin runs resume`, `POST /api/runs/{id}/resume`):
//! a new run of the same plan text. The steps that finished there keep their signed results
//! and work, read from the stopped run's record as a run that goes on after its agent
//! restarts does (see [`crate::plan::Resume`]), and get no task. Its failed, cancelled and
//! skipped steps run, in plan order, and so do the steps after any step done again, sign-offs
//! included: their results were about the old work.
//!
//! Each failed step goes on as its owner picks ([`GoOn`]): it runs again, where the plan put
//! it or on another peer or folder the plan check accepts; or it sends the work it built on
//! back with its result: the model steps that made that work ([`send_back_to`]) are done
//! again first, each from its own earlier work and told what the failed step found, as a
//! sign-off's Ask for changes does (see [`Rework`]), then it runs again with the new work.
//!
//! A step its timeout cut short goes on from the work it left, on the member that kept it, as
//! one tried again now does (see `kept_work`, #4837).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::agent::{Agent, Network, PeerInfo};
use crate::audit::{HoldCarried, MergeHoldEvent, MergeHoldRecord};
use crate::evidence::{EvidenceKind, GitCommit};
use crate::knowledge::{KnowledgeBase, union_labels};
use crate::llm::Access;
use crate::plan::conventions::Linked;
use crate::plan::{
    self, ANY_SQUAD, Escalation, Escalations, Found, Plan, Problem, Recipients, Resume, Rework,
    RunCancellation, RunContext, SquadStore, Step, StepModel, StepState, Target, TimedOut, WorkLog,
    WorkRecord, result_labels,
};
use crate::profile::{InstanceLock, Profile, name_ok};
use crate::pulls::retry::{self, PullRepo, Receipt};
use crate::pulls::{PullRequestAsk, PullTakeover};
use crate::release_publish::Gate;
use crate::repo_lessons::release_auto::owners_own;
use crate::run_ledger::RunLedger;
use crate::runs::{RunRecord, StepRecord, context_path};
use crate::shares::ShareInfo;
use crate::skills::Skills;
use crate::tracker::TrackedRun;
use crate::workiq::context::WorkContext;
use crate::workiq::notice::Notifier;

pub mod automatic;
pub(crate) mod kept;
mod kept_work;
pub mod queued;
pub mod retries;

/// The longest note the owner may add for the steps a failed step's work goes back to, in
/// characters.
pub const MAX_NOTE: usize = 4_000;

/// How a failed step goes on in the run that resumes its run (see [`Ask`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "how", rename_all = "snake_case")]
pub enum GoOn {
    /// It runs again: where the plan put it, or `on` (`@peer:folder`, `@peer`, `#squad:folder`
    /// or `#squad`; see [`parse_on`]), which the plan check must accept; with `timeout`, a
    /// timeout of its own, written as the plan's `timeout=` (such as `2h`), say for one its
    /// timeout cancelled (#1629); with `model` or `effort`, on another model or at another
    /// reasoning effort, written as the plan's `model=` and `effort=`, which the plan check
    /// must accept too (#3830).
    Again {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
    },
    /// It sends the work it built on back with its result: the model steps that made that
    /// work are done again with what it found (see [`send_back_to`]), then it runs again.
    SendBack,
}

/// What the owner asks of the run that resumes a stopped one: how each failed step goes on
/// (one it doesn't name runs again where the plan put it), and a note for the steps whose
/// work is sent back.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ask {
    #[serde(default)]
    pub steps: BTreeMap<String, GoOn>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The steps that start over, without the work their timeout cut short (#4837).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub start_over: Vec<String>,
}

impl Ask {
    /// What `proofkin runs resume` asks with `--send-back STEP`, `--on STEP=@peer:folder`,
    /// `--model STEP=MODEL`, `--effort STEP=EFFORT` and `--note TEXT`. A step may be given one
    /// each of `--on`, `--model` and `--effort`, or `--send-back` alone.
    pub fn of_cli(
        send_back: &[String],
        on: &[String],
        model: &[String],
        effort: &[String],
        note: Option<String>,
    ) -> Result<Self> {
        let mut steps = BTreeMap::new();
        for step in send_back {
            if steps.insert(step.clone(), GoOn::SendBack).is_some() {
                bail!("--send-back {step} is given twice");
            }
        }
        for (option, form, all) in [
            ("--on", "runs where: STEP=@peer:folder", on),
            ("--model", "runs on which model: STEP=MODEL", model),
            (
                "--effort",
                "runs at which reasoning effort: STEP=EFFORT",
                effort,
            ),
        ] {
            for given in all {
                let (step, value) = given
                    .split_once('=')
                    .with_context(|| format!("{option} {given}: say which step {form}"))?;
                let go_on = steps.entry(step.to_owned()).or_insert(GoOn::Again {
                    on: None,
                    timeout: None,
                    model: None,
                    effort: None,
                });
                let GoOn::Again {
                    on, model, effort, ..
                } = go_on
                else {
                    bail!(
                        "step {step} is given more than one way to go on: --send-back or {option}, not both"
                    );
                };
                let choice = match option {
                    "--on" => on,
                    "--model" => model,
                    _ => effort,
                };
                if choice.replace(value.to_owned()).is_some() {
                    bail!("step {step} is given more than one {option}");
                }
            }
        }
        Ok(Self {
            steps,
            note,
            start_over: Vec::new(),
        })
    }

    /// The note, checked.
    fn note(&self) -> Result<String> {
        let note = self.note.as_deref().unwrap_or_default().trim();
        if note.chars().count() > MAX_NOTE {
            bail!("the note has more than {MAX_NOTE} characters");
        }
        Ok(note.to_owned())
    }
}

/// Where a step that runs again goes instead of where the plan put it: `@peer` or `#squad`,
/// with `:folder` for another folder (without, the plan's).
pub fn parse_on(text: &str) -> Result<(Target, Option<String>)> {
    let bad = || {
        anyhow!(
            "{text:?} isn't a peer or squad to run it on: write @peer:folder, @peer, #squad:folder or #squad"
        )
    };
    let (squad, rest) = match (text.strip_prefix('@'), text.strip_prefix('#')) {
        (Some(rest), _) => (false, rest),
        (None, Some(rest)) => (true, rest),
        (None, None) => return Err(bad()),
    };
    let (name, folder) = match rest.split_once(':') {
        Some((name, folder)) => (name, Some(folder)),
        None => (rest, None),
    };
    if !name_ok(name) || folder.is_some_and(|f| !name_ok(f)) {
        return Err(bad());
    }
    if !squad && (name == plan::WORKIQ_TARGET || name == "me") {
        bail!("@{name} runs no model steps: name the peer or squad to run it on");
    }
    let target = if squad {
        Target::Squad(name.to_owned())
    } else {
        Target::Peer(name.to_owned())
    };
    Ok((target, folder.map(str::to_owned)))
}

/// Why run `id` can't be resumed now, if it is still going, or a run that resumes it is
/// (`progress_dir` keeps the runs going, see [`crate::profile::Profile::runs_in_progress_dir`]).
pub fn still_going(progress_dir: &Path, id: &str) -> Option<String> {
    for entry in std::fs::read_dir(progress_dir).ok()?.flatten() {
        let Ok(bytes) = crate::read_counts::read(&entry.path()) else {
            continue;
        };
        let Ok(progress) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        if progress["run_id"] == id {
            return Some(format!(
                "run {id} is still going: it can be resumed once it has stopped"
            ));
        }
        if progress["resumes"]["run"] == id {
            let by = progress["run_id"].as_str().unwrap_or("another run");
            return Some(format!(
                "run {id} is being resumed by run {by}, which is still going"
            ));
        }
    }
    None
}

/// Held for a run from when a resume of it is ready until that resume ended: a lock on a file in
/// the run's folder. A resume outside the web UI keeps no checkpoint (see [`still_going`]), so
/// this is how another process, such as `proofkin tracker sync`, knows of it. The system releases
/// it if the process dies. The boss holds it alone while it closes what the run left (see
/// [`Self::keep_out`]), so neither starts during the other.
pub(crate) struct ResumeHold(std::fs::File);

impl Drop for ResumeHold {
    fn drop(&mut self) {
        // A child being started may have inherited the file: closing ours isn't enough.
        if let Err(error) = self.0.unlock() {
            eprintln!("could not release the resumed run's lock: {error}");
        }
    }
}

impl ResumeHold {
    const FILE: &str = "resuming.lock";
    /// How long a resume waits for the lock: longer than [`is_held`] takes it for.
    const WAIT: Duration = Duration::from_secs(1);

    fn open(runs_dir: &Path, id: &str) -> Result<(std::fs::File, PathBuf)> {
        let path = runs_dir.join(id).join(Self::FILE);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        Ok((file, path))
    }

    /// For a resume of run `id`. Refused while the boss closes what the run left, which may take
    /// it minutes.
    pub(crate) fn of(runs_dir: &Path, id: &str) -> Result<Self> {
        let (file, path) = Self::open(runs_dir, id)?;
        let deadline = std::time::Instant::now() + Self::WAIT;
        loop {
            match file.try_lock_shared() {
                Ok(()) => return Ok(Self(file)),
                Err(std::fs::TryLockError::WouldBlock) => {}
                Err(std::fs::TryLockError::Error(e)) => {
                    return Err(e).with_context(|| format!("locking {}", path.display()));
                }
            }
            if std::time::Instant::now() >= deadline {
                bail!(
                    "run {id} was not resumed: the issues it left are being closed now, as what \
                     it worked on is closed. Resume it again in a moment: that reopens them"
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Keeps resumes of run `id` from starting, in any process, until it is dropped. None if one
    /// is ready to start or going on.
    pub(crate) fn keep_out(runs_dir: &Path, id: &str) -> Result<Option<Self>> {
        let (file, path) = Self::open(runs_dir, id)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self(file))),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(e)) => {
                Err(e).with_context(|| format!("locking {}", path.display()))
            }
        }
    }
}

/// Whether a resume of run `id` is ready to start or going on, in any process, or is kept out
/// (see [`ResumeHold::keep_out`]). One that can't be told counts as going on.
pub(crate) fn is_held(runs_dir: &Path, id: &str) -> bool {
    match std::fs::File::open(runs_dir.join(id).join(ResumeHold::FILE)) {
        Ok(file) => file.try_lock().is_err() || file.unlock().is_err(),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Why the agent `boss_id` can't resume run `id`, if `owner`, another agent, ran it.
pub(crate) fn another_agents(id: &str, owner: &str, boss_id: &str) -> Option<String> {
    (owner != boss_id)
        .then(|| format!("run {id} is another agent's: only the agent that ran it resumes it"))
}

const AUTO_DELAYS: [Duration; 2] = [Duration::from_secs(5 * 60), Duration::from_secs(20 * 60)];
/// How many times the boss resumes a run by itself.
pub const AUTO_TRIES: usize = AUTO_DELAYS.len();

/// The automatic resume's record, kept in its checkpoint and its evidence run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Automatic {
    pub try_number: usize,
    pub message: String,
    /// Squad steps stay in their squads, but don't go back to these members.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub avoid: BTreeMap<String, String>,
    /// The fan-ins that ran out of time, and how each goes on: on the plan's code model, or on
    /// its light one again, and why (#3830).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub escalated: BTreeMap<String, Escalation>,
}

impl Automatic {
    /// Only runs whose failures are all machine stops or timeouts can be resumed unattended:
    /// whether run `id`, whose steps ended as `ended` says, is, after the automatic resume
    /// `earlier` (the one that made it, if one did); with the resume, why the run stopped. A
    /// run still going passes only the steps that ended: the rest are taken to end well (#2961).
    /// An automatic resume whose pull request step waited for the member holding its branch
    /// until it had been away too long (#4013) isn't followed by another: it is its owner's.
    pub(crate) fn of_steps<'a>(
        id: &str,
        ended: impl IntoIterator<Item = (&'a Step, &'a StepState)>,
        earlier: Option<&Self>,
    ) -> Result<Option<(Self, String)>, String> {
        let mut first = None;
        let mut avoid = BTreeMap::new();
        let ended: Vec<_> = ended.into_iter().collect();
        let stayed_away = ended
            .iter()
            .find_map(|(step, state)| Self::stayed_away(step, state));
        if earlier.is_some()
            && let Some(reason) = stayed_away
        {
            return Err(format!("run {id} needs the owner: {reason}"));
        }
        for (step, state) in ended {
            match state {
                StepState::Done { .. } | StepState::Skipped { .. } => {}
                // Its own answer failed it (#4569): trying again is its owner's to say.
                StepState::Failed {
                    judged: Some(_), ..
                } => return Ok(None),
                StepState::Failed {
                    peer,
                    machine_stop: Some(why),
                    ..
                } => {
                    if let (Target::Squad(_), Some(peer)) = (&step.target, peer) {
                        avoid.insert(step.id.clone(), peer.clone());
                    }
                    let peer = peer.clone().unwrap_or_else(|| match &step.target {
                        Target::Peer(name) => name.clone(),
                        target => target.to_string(),
                    });
                    first.get_or_insert_with(|| {
                        format!(
                            "{} stopped on {peer}: {}",
                            step.id,
                            crate::runs::one_line(why)
                        )
                    });
                }
                // Its timeout cancelled it: it runs again with twice the time (see
                // [`Self::ask`]).
                StepState::Failed { error, .. }
                    if step.availability.is_none() && TimedOut::of_error(error).is_some() =>
                {
                    let timeout = TimedOut::of_error(error).map_or(0, |t| t.timeout);
                    first.get_or_insert_with(|| {
                        format!(
                            "{} took longer than its timeout={}",
                            step.id,
                            plan::timeout_text(timeout)
                        )
                    });
                }
                _ => return Ok(None),
            }
        }
        let Some(reason) = first else { return Ok(None) };
        let max = AUTO_DELAYS.len();
        let try_number = earlier.map_or(1, |a| a.try_number.saturating_add(1));
        if try_number > max {
            return Err(format!(
                "run {id} needs the owner: {reason}; {max} automatic resumes already tried"
            ));
        }
        let automatic = Self {
            try_number,
            message: format!("resumed run {id} automatically: {reason}; try {try_number} of {max}"),
            avoid,
            escalated: BTreeMap::new(),
        };
        Ok(Some((automatic, reason)))
    }

    /// Why pull request step `step`, now `state`, gave up on the member holding its branch, if
    /// it did (#4013).
    fn stayed_away<'a>(step: &Step, state: &'a StepState) -> Option<&'a str> {
        match state {
            StepState::Failed {
                peer: None,
                error,
                machine_stop: None,
                ..
            } if step.pr && plan::gave_up_on_holder(error) => Some(error),
            _ => None,
        }
    }

    /// What the automatic resume of stopped run `run` asks: each step its timeout cancelled
    /// runs again with twice the timeout it ran with, at most the 7 days a `timeout=` may be;
    /// the rest run again where the plan put them.
    pub(crate) fn ask(run: &RunRecord) -> Ask {
        let steps = run
            .steps
            .iter()
            .filter_map(|record| {
                let StepState::Failed { error, .. } = &record.state else {
                    return None;
                };
                let timed_out = TimedOut::of_error(error)?;
                let timeout = Some(plan::timeout_text(timed_out.doubled()));
                let again = GoOn::Again {
                    on: None,
                    timeout,
                    model: None,
                    effort: None,
                };
                Some((record.step.id.clone(), again))
            })
            .collect();
        Ask {
            steps,
            ..Ask::default()
        }
    }

    pub(crate) fn delay(&self) -> Duration {
        AUTO_DELAYS[self.try_number - 1]
    }
}

/// What a run that resumes another is kept with while it goes (so that after its agent
/// restarts it goes on as it started): the run it resumes, the steps it reuses from it, the
/// steps it runs elsewhere than the plan put them or with another timeout, model or effort,
/// and those it does again first.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Resuming {
    pub run: String,
    #[serde(default)]
    pub reused: Vec<String>,
    #[serde(default)]
    pub moved: BTreeMap<String, String>,
    /// The steps that run with another timeout than the plan gives them, and theirs, in
    /// seconds (see [`GoOn::Again`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub timeouts: BTreeMap<String, u64>,
    /// The steps that run on another model or at another reasoning effort than the plan gives
    /// them, and theirs: as their resume gave them, or as a fan-in that ran out of time goes on
    /// (#3830).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, StepModel>,
    #[serde(default)]
    pub redo: BTreeMap<String, Rework>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automatic: Option<Automatic>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pulls: BTreeMap<String, ContinuedPull>,
    /// The pull request steps that ship from the kept work of the step that made their branch
    /// while the member holding it is away (see [`plan::Resume::kept_branches`]).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub kept_branches: BTreeSet<String>,
    /// The pull request steps that waited for the member holding their branch as the run was
    /// resumed (see [`plan::Resume::held_branches`]).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub held_branches: BTreeSet<String>,
}

/// Puts the steps of `plan` that `moved` names where it says they run now (`@peer:folder`,
/// see [`parse_on`]).
pub fn move_steps(plan: &mut Plan, moved: &BTreeMap<String, String>) -> Result<()> {
    for step in &mut plan.steps {
        let Some(place) = moved.get(&step.id) else {
            continue;
        };
        let (target, folder) = parse_on(place).with_context(|| format!("step {}", step.id))?;
        step.target = target;
        if folder.is_some() {
            step.share = folder;
        }
    }
    Ok(())
}

/// Gives the steps of `plan` that `timeouts` names the timeout it says (seconds).
pub fn set_timeouts(plan: &mut Plan, timeouts: &BTreeMap<String, u64>) {
    for step in &mut plan.steps {
        if let Some(secs) = timeouts.get(&step.id) {
            step.timeout = Some(*secs);
        }
    }
}

/// Gives the steps of `plan` that `models` names the model and effort it says.
pub fn set_models(plan: &mut Plan, models: &BTreeMap<String, StepModel>) {
    for step in &mut plan.steps {
        if let Some(given) = models.get(&step.id) {
            step.model.clone_from(&given.model);
            step.effort.clone_from(&given.effort);
        }
    }
}

/// `plan` without the steps `reused`: what the steps that run need set up (Work IQ's
/// account, the notices of sign-offs) is set up for those only.
pub fn running_plan(plan: &Plan, reused: &[String]) -> Plan {
    let mut plan = plan.clone();
    plan.steps.retain(|s| !reused.contains(&s.id));
    plan
}

/// `plan` with the steps `reused` saving no knowledge: theirs was saved when they ran.
pub fn knowledge_plan(plan: &Plan, reused: &[String]) -> Plan {
    let mut plan = plan.clone();
    for step in &mut plan.steps {
        if reused.contains(&step.id) {
            step.save = None;
        }
    }
    plan
}

/// What the steps `reused` of run `earlier` (of `runs_dir`) found with `workiq=`, with the
/// text that run kept for them: the steps after them are given it as they were then.
pub fn reused_workiq(
    runs_dir: &Path,
    earlier: &RunRecord,
    reused: &[String],
) -> BTreeMap<String, WorkRecord> {
    let dir = runs_dir.join(&earlier.id);
    reused
        .iter()
        .filter_map(|s| {
            let mut record = earlier.workiq.get(s)?.clone();
            if let Ok(text) = crate::read_counts::read_to_string(&context_path(&dir, s)) {
                record.text = text;
            }
            Some((s.clone(), record))
        })
        .collect()
}

/// The plan that actually ran a reused step. Its task may already have been cleared.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CarriedFrom {
    pub plan: u64,
    pub run: String,
    pub task: Option<u64>,
}

/// A stopped run made ready to resume (see [`prepare`]).
#[derive(Debug, Clone)]
pub struct Resumed {
    /// The run it resumes, as it was saved.
    pub earlier: RunRecord,
    /// The plan that runs: that run's, with the steps the owner moved where they go now.
    pub plan: Plan,
    /// The steps reused as they ended, and those that run, in plan order.
    pub reused: Vec<String>,
    pub runs: Vec<String>,
    /// The steps that run elsewhere than the plan put them, and where (`@peer:folder`).
    pub moved: BTreeMap<String, String>,
    /// The steps that run with another timeout than the plan gives them, and theirs (seconds).
    pub timeouts: BTreeMap<String, u64>,
    /// The steps that run on another model or effort than the plan gives them, and theirs.
    pub models: BTreeMap<String, StepModel>,
    /// The steps done again from their earlier work first, with what failed steps found in it.
    pub redo: BTreeMap<String, Rework>,
    /// The reused steps' results, as re-checked now (a done step with its patch).
    pub finished: BTreeMap<String, StepState>,
    /// What the reused steps with `workiq=` found, with the text that run kept for them.
    pub workiq: BTreeMap<String, WorkRecord>,
    /// Each failed step, and the steps its work would be sent back to (none: it can only run
    /// again).
    pub send_back: BTreeMap<String, Vec<String>>,
    pub(crate) pulls: BTreeMap<String, ContinuedPull>,
    /// The pull request steps that run whose branch a reused step made and kept as a patch:
    /// they ship from that work on another member while the member holding the branch is away
    /// (see [`plan::Resume::kept_branches`]).
    pub(crate) kept_branches: BTreeSet<String>,
    /// The pull request steps that wait for the member holding their branch, as the resume's
    /// check says (see [`plan::Resume::held_branches`]).
    held_branches: BTreeSet<String>,
    requested_pulls: BTreeSet<String>,
    /// The steps the owner has start over, whatever work of them was kept (see [`Ask`]).
    start_over: BTreeSet<String>,
}

struct PreviewStep<'a> {
    step: &'a Step,
    peer: Option<&'a str>,
    error: Option<&'a str>,
    movable: bool,
}

/// Where a resumed pull request step goes on with its pull request (see
/// [`ContinuedPull::place_for`]).
#[derive(Debug, PartialEq, Eq)]
enum PullPlace {
    /// `@peer:folder`.
    Peer(String),
    /// The original signer, an older agent, goes on with its own clone.
    Legacy,
    /// No one can take it over: the boss watches it for merging.
    Boss,
}

/// A stopped step continuing an existing pull request instead of opening one again.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContinuedPull {
    pub(crate) request: PullTakeover,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repo: Option<PullRepo>,
    #[serde(default)]
    pub(crate) on_boss: bool,
}

impl ContinuedPull {
    fn from_receipt(
        plan: &Plan,
        step: &Step,
        states: &BTreeMap<String, StepState>,
        receipt: Receipt,
    ) -> Option<Self> {
        if !step.pr {
            return None;
        }
        let (peer, why) = match &states[&step.id] {
            StepState::Failed {
                peer,
                error,
                machine_stop,
                judged: _,
                evidence: _,
                verified: _,
                model: _,
                note: _,
            } if !error
                .lines()
                .next()
                .is_some_and(|s| s.contains("was closed without being merged")) =>
            {
                (peer, machine_stop.as_ref().unwrap_or(error).clone())
            }
            StepState::Cancelled { peer, by, .. } => {
                (peer, format!("the step was cancelled by {by}"))
            }
            _ => return None,
        };
        receipt.pull.repository()?;
        let (from, branch, commit, repo, workers) = if let Some(work) = receipt.work {
            (work.peer, work.branch, work.commit, work.repo, work.workers)
        } else {
            // Older receipts kept only the URL. Only the original signer could open it.
            let from = peer.as_ref()?;
            let ask = plan::pr_ask(plan, step, states, from).ok()?;
            (from.clone(), ask.branch, ask.commit, None, Vec::new())
        };
        let signed = signed_work(plan, step, states, &branch, &commit)?;
        Some(Self {
            request: PullTakeover {
                pull: receipt.pull,
                signed,
                from,
                why,
                round: None,
                workers,
            },
            repo,
            on_boss: false,
        })
    }

    /// The open pull request `pull` that pull request step `step` follows on `from`, to take
    /// over where its owner moves the step (#1309), as a resumed run's takeover does: with
    /// the signed work its task there carries (`asked`: the work it opened the pull request
    /// from, or that of the pull request it had taken over, #1519), in `repo` (host and slug),
    /// the repository `from` links the step's folder to, else the one `before` (a takeover of
    /// it known already) was in. Why it can't be taken over elsewhere, if it can't.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn moved(
        plan: &Plan,
        step: &Step,
        states: &BTreeMap<String, StepState>,
        from: &str,
        from_id: Option<iroh::EndpointId>,
        pull: retry::PullRef,
        repo: Option<(String, String)>,
        asked: &PullRequestAsk,
        before: Option<&Self>,
        why: String,
    ) -> std::result::Result<Self, String> {
        let number = pull.number;
        if !step.pr {
            return Err(format!("step {} isn't a pull request step", step.id));
        }
        if pull.repository().is_none() {
            return Err(format!(
                "pull request #{number} has no GitHub address the boss can check"
            ));
        }
        // Not the work `from` committed: a step that took its pull request over has none.
        let signed = match &asked.takeover {
            Some(takeover) => Some(takeover.signed.clone()),
            None => signed_work(plan, step, states, &asked.branch, &asked.commit),
        };
        let Some(signed) = signed else {
            return Err(format!(
                "no step before it has a verified signed record of the work pull request \
                 #{number} carries, which another peer needs to take it over"
            ));
        };
        let folder = step.share.as_deref().unwrap_or_default();
        let Some(repo) = repo
            .map(|(host, slug)| PullRepo { host, slug })
            .or_else(|| before.and_then(|before| before.repo.clone()))
        else {
            return Err(format!(
                "{from} doesn't say which repository its folder '{folder}' is linked to, so \
                 pull request #{number} can't be shown to be in it"
            ));
        };
        if !pull.in_repo(&repo.host, &repo.slug) {
            return Err(format!(
                "pull request #{number} isn't in {}/{}, the repository folder '{folder}' on \
                 {from} is linked to",
                repo.host, repo.slug
            ));
        }
        Ok(Self {
            request: PullTakeover {
                pull,
                signed,
                from: from.to_owned(),
                why,
                round: None,
                workers: from_id
                    .map_or_else(Vec::new, |id| asked.workers(id))
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
            },
            repo: Some(repo),
            on_boss: false,
        })
    }

    pub(crate) fn git(&self) -> &GitCommit {
        self.request.signed.git.as_ref().expect("signed PR work")
    }

    pub(crate) fn ask(&self, step: &Step, peer: &PeerInfo) -> Option<PullRequestAsk> {
        if self.repo.is_none()
            && self
                .signer_share(step, peer)
                .is_some_and(|s| !s.pull_request_takeover)
        {
            return None;
        }
        Some(PullRequestAsk {
            branch: self.git().branch.clone(),
            commit: self.git().commit.clone().expect("signed PR commit"),
            title: crate::llm::title_of(step.own_text()),
            signoffs: Vec::new(),
            reviewers: Vec::new(),
            update_off: step.update_off,
            comments_off: step.comments_off,
            ci_off: step.ci_off,
            ci_cancel_off: false,
            draft: step.draft,
            // Not added again to the pull request it takes over, but the checks they start still
            // hold its merge and get CI-fix rounds (#1646).
            labels: step.labels.clone(),
            retry_profile: None,
            takeover: Some(Box::new(self.request.clone())),
            boss_merges: false,
            people: crate::pulls::approvals::PeopleAsk::Now,
            requester_github: None,
            copilot_review: false,
            work_item: None,
            // It takes over a pull request already open, whose description it doesn't change.
            supersedes: Vec::new(),
            lessons: None,
            description: None,
        })
    }

    pub(crate) fn repository(&self) -> Result<&PullRepo> {
        let repo = self
            .repo
            .as_ref()
            .context("the receipt doesn't record the step folder's linked repository")?;
        if !self.request.pull.in_repo(&repo.host, &repo.slug) {
            bail!("the recorded pull request isn't in the step folder's linked repository");
        }
        Ok(repo)
    }

    pub(crate) fn repository_wait(&self, error: &anyhow::Error) -> String {
        let who = if self.repo.is_none() {
            format!(
                "{}, the original signer, or a person",
                self.request.signed.signer
            )
        } else {
            "a person".to_owned()
        };
        format!(
            "pull request #{}: {error}; waiting for {who}",
            self.request.pull.number
        )
    }

    fn accepts(&self, share: &ShareInfo) -> bool {
        share.pull_request_takeover
            && share.pull_requests
            && share.worktrees
            && share.access >= Access::WorkspaceWrite
            && self.repository().is_ok_and(|repo| {
                share.repo_parts().is_some_and(|(host, slug)| {
                    host.eq_ignore_ascii_case(&repo.host) && slug.eq_ignore_ascii_case(&repo.slug)
                })
            })
    }

    /// Why `peer` would drop what the round it takes over had changed (#4476), if it would.
    pub(crate) fn drops_changes(&self, peer: &PeerInfo) -> Option<String> {
        self.request.round.as_ref()?.refusal(peer)
    }

    pub(crate) fn accepts_peer(&self, step: &Step, peer: &PeerInfo) -> bool {
        if self.drops_changes(peer).is_some() {
            return false;
        }
        if self.repo.is_none() {
            return self.signer_share(step, peer).is_some();
        }
        peer.shares
            .iter()
            .any(|s| Some(&s.name) == step.share.as_ref() && self.accepts(s))
    }

    fn places(&self, peers: &[PeerInfo]) -> Vec<String> {
        let mut places: Vec<_> = peers
            .iter()
            .filter(|peer| available(peer))
            .flat_map(|peer| {
                peer.shares
                    .iter()
                    .filter(|s| self.accepts(s))
                    .map(|s| format!("@{}:{}", peer.name, s.name))
            })
            .collect();
        places.sort();
        places
    }

    pub(crate) fn original_online(&self, step: &Step, peers: &[PeerInfo]) -> bool {
        if self.repo.is_none() {
            return peers
                .iter()
                .any(|peer| available(peer) && self.signer_share(step, peer).is_some());
        }
        self.repository().is_ok()
            && (self.original_place(step, peers).is_some() || self.legacy_here(step, peers))
    }

    fn original_place(&self, step: &Step, peers: &[PeerInfo]) -> Option<String> {
        let peer = peers
            .iter()
            .find(|p| p.name == self.request.from && available(p))?;
        let share = peer
            .shares
            .iter()
            .filter(|s| self.accepts(s))
            .min_by(|a, b| {
                let here = |name| Some(name) == step.share.as_ref();
                (here(&b.name), &a.name).cmp(&(here(&a.name), &b.name))
            })?;
        Some(format!("@{}:{}", peer.name, share.name))
    }

    // Older original signers can still use the former resume path with their own clone.
    fn legacy_here(&self, step: &Step, peers: &[PeerInfo]) -> bool {
        peers.iter().any(|peer| {
            available(peer)
                && self
                    .signer_share(step, peer)
                    .is_some_and(|s| !s.pull_request_takeover)
        })
    }

    /// Where pull request step `step` goes on with this pull request when its owner didn't
    /// say, of `peers`: the peer that followed it, else the first other place that can take it
    /// over. A step on a squad goes only to a member of that squad, as `squads` has it now
    /// (#1309): when none can take it over, the boss watches it.
    fn place_for(&self, step: &Step, peers: &[PeerInfo], squads: &SquadStore) -> PullPlace {
        let members: Vec<PeerInfo> = match &step.target {
            Target::Squad(squad) => squads
                .online(squad, peers)
                .map_or_else(Vec::new, |online| online.into_iter().cloned().collect()),
            _ => peers.to_vec(),
        };
        if let Some(original) = self.original_place(step, &members) {
            PullPlace::Peer(original)
        } else if self.legacy_here(step, peers) {
            PullPlace::Legacy
        } else {
            self.places(&members)
                .into_iter()
                .next()
                .map_or(PullPlace::Boss, PullPlace::Peer)
        }
    }

    /// An unbound receipt can only be used by the signer in the original folder.
    fn signer_share<'a>(&self, step: &Step, peer: &'a PeerInfo) -> Option<&'a ShareInfo> {
        if !matches!(&step.target, Target::Peer(target) if target == &peer.name)
            || peer.name != self.request.from
            || peer.id.to_string() != self.request.signed.signer_id
        {
            return None;
        }
        peer.shares.iter().find(|s| {
            Some(&s.name) == step.share.as_ref()
                && s.pull_requests
                && s.worktrees
                && s.access >= Access::WorkspaceWrite
                && s.repo_parts()
                    .map_or(!s.pull_request_takeover, |(host, slug)| {
                        self.request.pull.in_repo(host, slug)
                    })
        })
    }
}

fn available(peer: &PeerInfo) -> bool {
    !peer.availability.standby && peer.pause().is_none()
}

/// The signed record of the step before pull request step `step` that made `branch` at
/// `commit`: the work its pull request carries.
fn signed_work(
    plan: &Plan,
    step: &Step,
    states: &BTreeMap<String, StepState>,
    branch: &str,
    commit: &str,
) -> Option<crate::evidence::Evidence> {
    plan::ancestors(plan, &step.id).into_iter().find_map(|id| {
        let StepState::Done {
            evidence: Some(e),
            verified: true,
            peer: _,
            output: _,
            patch: _,
            model: _,
            note: _,
            pull: _,
            built_on: _,
            repo: _,
            handed_on_by: _,
        } = states.get(&id)?
        else {
            return None;
        };
        (e.kind == EvidenceKind::Task
            && e.git
                .as_ref()
                .is_some_and(|g| g.branch == branch && g.commit.as_deref() == Some(commit)))
        .then(|| e.clone())
    })
}

/// Run `id` of `runs_dir` made ready to resume as `ask` asks, for the agent whose endpoint id
/// is `boss_id`. Refused if that agent didn't run it, if every step of it is done, if `ask`
/// names a step it hasn't or one that is done, sends back the work of a step that didn't
/// fail or get skipped for missing model work, or if a record it reuses doesn't check out
/// now (its signature, or its patch's hash), saying which step and why.
pub fn prepare(runs_dir: &Path, id: &str, boss_id: &str, ask: &Ask) -> Result<Resumed> {
    prepare_with(runs_dir, id, boss_id, ask, None, None, &|_| {})
}

/// As [`prepare`], with the profile's receipts for PRs that steps already opened.
pub fn prepare_profile(profile: &Profile, id: &str, boss_id: &str, ask: &Ask) -> Result<Resumed> {
    let runs_dir = profile.runs_dir();
    prepare_with(&runs_dir, id, boss_id, ask, Some(profile), None, &|_| {})
}

/// A run and its checks, as [`RunRecord::reverified`] makes them.
pub(crate) type Reverified = (RunRecord, Vec<(String, Result<String>)>);

/// Only for a preview request, telling `lap` as each part of the work ends. It takes the checks
/// `report` has, and finds the run's receipts as [`kept::Kept::receipts`] does. An actual resume
/// always reads and checks the run anew.
pub(crate) fn prepare_preview(
    profile: &Profile,
    id: &str,
    boss_id: &str,
    ask: &Ask,
    report: &Reverified,
    lap: &dyn Fn(&str),
) -> Result<Resumed> {
    let runs_dir = profile.runs_dir();
    let report = Some(report);
    prepare_with(&runs_dir, id, boss_id, ask, Some(profile), report, lap)
}

fn prepare_with(
    runs_dir: &Path,
    id: &str,
    boss_id: &str,
    ask: &Ask,
    profile: Option<&Profile>,
    report: Option<&Reverified>,
    lap: &dyn Fn(&str),
) -> Result<Resumed> {
    let earlier = match report {
        Some((run, _)) => run.clone(),
        None => RunRecord::load(runs_dir, id)?,
    };
    if let Some(why) = another_agents(id, &earlier.boss_id, boss_id) {
        bail!(why);
    }
    let written = Plan::parse(&earlier.plan_text)
        .with_context(|| format!("run {id}'s plan doesn't parse now"))?;
    let mut plan = written.clone();
    // As it ran: a step an earlier resume moved stays where it went, and one it gave another
    // timeout, model or effort keeps it.
    for step in &mut plan.steps {
        if let Some(ran) = earlier.steps.iter().find(|s| s.step.id == step.id) {
            step.target = ran.step.target.clone();
            step.share = ran.step.share.clone();
            step.timeout = ran.step.timeout;
            // Even to none: a fan-in's code model may take no effort of its plan's (#3830).
            step.model.clone_from(&ran.step.model);
            step.effort.clone_from(&ran.step.effort);
        }
    }
    let dir = runs_dir.join(&earlier.id);
    let patch_of =
        |step: &str| crate::read_counts::read_to_string(&dir.join(format!("{step}.patch"))).ok();
    let fresh;
    let (checked, checks) = match report {
        Some(report) => report,
        None => {
            fresh = earlier.reverified(Some(&dir));
            &fresh
        }
    };
    let mut states: BTreeMap<String, StepState> = BTreeMap::new();
    for record in &checked.steps {
        let mut state = record.state.clone();
        if let StepState::Done { patch, .. } = &mut state {
            *patch = patch_of(&record.step.id);
        }
        states.insert(record.step.id.clone(), state);
    }
    let done = |step: &str| matches!(states.get(step), Some(StepState::Done { .. }));
    if plan.steps.iter().all(|s| done(&s.id)) {
        bail!("every step of run {id} is done: there is nothing to resume");
    }
    let doesnt_check_out = |step: &str| {
        checks
            .iter()
            .find(|(s, _)| s == step)
            .and_then(|(_, check)| check.as_ref().err())
            .map(|e| anyhow!("step {step} of run {id} doesn't check out: {e:#}"))
    };

    lap("plan and patches");
    // Receipts are filed by task across the whole profile. Only an unfinished PR step
    // can continue one, and an actual resume must read them all anew.
    let receipts = if let Some(profile) = profile
        && plan.steps.iter().any(|step| step.pr && !done(&step.id))
    {
        match report {
            Some(_) => kept::Kept::of(profile).receipts(id),
            None => retry::for_run(profile, id),
        }
    } else {
        Ok(BTreeMap::new())
    };
    lap("receipts");
    let mut receipts = receipts?;
    let mut pulls: BTreeMap<_, _> = plan
        .steps
        .iter()
        .filter_map(|step| {
            let receipt = receipts.remove(&step.id)?;
            ContinuedPull::from_receipt(&plan, step, &states, receipt)
                .map(|pull| (step.id.clone(), pull))
        })
        .collect();
    let mut requested_pulls = BTreeSet::new();
    let send_back: BTreeMap<String, Vec<String>> = plan
        .steps
        .iter()
        .filter_map(|step| {
            let targets = send_back_to(&plan, step, &states);
            (matches!(states.get(&step.id), Some(StepState::Failed { .. })) || !targets.is_empty())
                .then(|| (step.id.clone(), targets))
        })
        .collect();
    let note = ask.note()?;
    for (name, how) in &ask.steps {
        let Some(step) = plan.steps.iter().find(|s| &s.id == name) else {
            bail!("run {id} has no step {name}");
        };
        if done(name) {
            bail!(
                "step {name} of run {id} is done: only a step that didn't finish runs elsewhere or sends its work back"
            );
        }
        check_settings(step, how).with_context(|| format!("step {name}"))?;
        match how {
            GoOn::Again {
                on: Some(place), ..
            } => {
                if !pulls.contains_key(name) && !can_retarget(step, states.get(name)) {
                    bail!(
                        "step {name} runs where the plan puts it: only a model, team, unsent pull request step, or step with a recorded open pull request runs on another peer or folder"
                    );
                }
                let (target, _) = parse_on(place).with_context(|| format!("step {name}"))?;
                if pulls.contains_key(name) {
                    if !matches!(target, Target::Peer(_)) {
                        bail!("step {name} needs a peer with the same repository, not a squad");
                    }
                    requested_pulls.insert(name.clone());
                }
            }
            GoOn::SendBack if !send_back.contains_key(name) => {
                bail!(
                    "step {name} of run {id} didn't fail: only a failed step sends its work back, with what it found"
                );
            }
            _ => {}
        }
    }

    let mut redo: BTreeMap<String, Rework> = BTreeMap::new();
    for step in &plan.steps {
        if ask.steps.get(&step.id) != Some(&GoOn::SendBack) {
            continue;
        }
        let name = &step.id;
        let targets = send_back.get(name).cloned().unwrap_or_default();
        if targets.is_empty() {
            bail!(
                "step {name} can't send its work back: no model step before it made any work (run it again instead)"
            );
        }
        let peer = match &states[name] {
            StepState::Failed { peer, .. } => peer.as_deref(),
            StepState::Skipped { .. } => None,
            _ => continue,
        };
        if peer.is_none() && targets.iter().any(|target| committed(states.get(target))) {
            bail!(
                "step {name} of run {id} never reached a peer, so it found nothing in the work before it (run it again instead)"
            );
        }
        let peer = peer.unwrap_or(&earlier.boss);
        if let Some(e) = doesnt_check_out(name) {
            return Err(e);
        }
        let found_labels = result_labels(&states[name]).unwrap_or_default();
        for target in targets {
            let patch = if committed(states.get(&target)) {
                Some(patch_of(&target).with_context(|| {
                    format!(
                        "step {target} of run {id} doesn't check out: run {id} kept no patch of its work"
                    )
                })?)
            } else {
                None
            };
            let labels = union_labels(
                &result_labels(&states[&target]).unwrap_or_default(),
                &found_labels,
            );
            // Done again from that work, it keeps what that started from (#2480).
            let built_on = patch
                .as_ref()
                .and(states.get(&target))
                .and_then(StepState::built_on)
                .cloned();
            let made_by = (patch.as_ref().and(states.get(&target)))
                .map(StepState::makers)
                .unwrap_or_default();
            let rework = redo.entry(target).or_insert_with(|| Rework {
                signoff: name.clone(),
                by: peer.to_owned(),
                note: note.clone(),
                patch,
                labels: Vec::new(),
                previous_answer: None,
                found: Vec::new(),
                built_on,
                made_by,
            });
            rework.labels = union_labels(&rework.labels, &labels);
            rework.found.push(Found {
                step: name.clone(),
                peer: peer.to_owned(),
                result: plan::findings(&states[name]),
            });
        }
    }

    // What didn't finish runs, and what is done again; then every step after one that runs.
    let mut running: BTreeSet<String> = plan
        .steps
        .iter()
        .filter(|s| !done(&s.id))
        .map(|s| s.id.clone())
        .collect();
    running.extend(redo.keys().cloned());
    with_steps_after(&plan, &mut running);
    if let Some(step) = ask.start_over.iter().find(|step| !running.contains(*step)) {
        bail!("step {step} can't start over: it isn't a step this resume of run {id} runs again");
    }
    pulls.retain(|step, _| plan::ancestors(&plan, step).is_disjoint(&running));
    // A pull request step that runs, whose branch a reused step made and this run kept as a
    // patch, ships from that work on another member while the member holding it is away
    // (#2176). One that follows its open pull request opens none.
    let kept_branches: BTreeSet<String> = plan
        .steps
        .iter()
        .filter(|step| step.pr && running.contains(&step.id) && !pulls.contains_key(&step.id))
        .filter(
            |step| match plan::pr_branch_sources(&plan, step).as_slice() {
                [source] => {
                    let kept = states.get(&source.id);
                    !running.contains(&source.id)
                        && committed(kept)
                        && matches!(kept, Some(StepState::Done { patch: Some(_), .. }))
                }
                _ => false,
            },
        )
        .map(|step| step.id.clone())
        .collect();
    if let Some(step) = requested_pulls
        .iter()
        .find(|step| !pulls.contains_key(*step))
    {
        bail!(
            "step {step} can only move to follow the open pull request when the steps before it are reused"
        );
    }
    for step in &plan.steps {
        let reused = !running.contains(&step.id);
        if (reused || redo.contains_key(&step.id))
            && let Some(e) = doesnt_check_out(&step.id)
        {
            return Err(e);
        }
        // A step that runs applies the work of a reused one: that run must have kept it (each
        // one's, for a fan-in).
        if !reused
            && let Some(source) = step.apply.iter().find(|source| {
                !running.contains(source.as_str())
                    && committed(states.get(source.as_str()))
                    && patch_of(source.as_str()).is_none()
            })
        {
            bail!(
                "step {source} of run {id} doesn't check out: run {id} kept no patch of its work, which step {} applies",
                step.id
            );
        }
    }

    let (reused, runs): (Vec<&Step>, Vec<&Step>) =
        plan.steps.iter().partition(|s| !running.contains(&s.id));
    let reused: Vec<String> = reused.into_iter().map(|s| s.id.clone()).collect();
    let runs: Vec<String> = runs.into_iter().map(|s| s.id.clone()).collect();
    let finished: BTreeMap<String, StepState> = reused
        .iter()
        .filter_map(|s| Some((s.clone(), states.get(s)?.clone())))
        .collect();
    let workiq = reused_workiq(runs_dir, &earlier, &reused);
    for step in &mut plan.steps {
        let Some(GoOn::Again {
            on,
            timeout,
            model,
            effort,
        }) = ask.steps.get(&step.id)
        else {
            continue;
        };
        if let Some(place) = on {
            let (target, folder) = parse_on(place)?;
            step.target = target;
            if folder.is_some() {
                step.share = folder;
            }
        }
        if let Some(timeout) = timeout {
            step.timeout = Some(timeout_of(step, timeout)?);
        }
        if let Some(model) = model {
            step.model = Some(model_of(step, model)?);
        }
        if let Some(effort) = effort {
            step.effort = Some(effort_of(step, effort)?);
        }
    }
    // Moved now, or by an earlier resume of the run.
    let moved = moved_steps(&plan, &written);
    // Given another timeout now, or by an earlier resume.
    let timeouts: BTreeMap<String, u64> = plan
        .steps
        .iter()
        .zip(&written.steps)
        .filter(|(now, then)| now.timeout != then.timeout)
        .filter_map(|(now, _)| Some((now.id.clone(), now.timeout?)))
        .collect();
    // And another model or effort.
    let models = other_models(&plan, &written);
    lap("what resumes");
    Ok(Resumed {
        earlier,
        plan,
        reused,
        runs,
        moved,
        timeouts,
        models,
        redo,
        finished,
        workiq,
        send_back,
        pulls,
        kept_branches,
        held_branches: BTreeSet::new(),
        requested_pulls,
        start_over: ask.start_over.iter().cloned().collect(),
    })
}

/// The steps of `plan` that run elsewhere than `written`, the plan as its text has it, puts
/// them, and where (`@peer:folder`).
fn moved_steps(plan: &Plan, written: &Plan) -> BTreeMap<String, String> {
    plan.steps
        .iter()
        .zip(&written.steps)
        .filter(|(now, then)| place_of(now) != place_of(then))
        .map(|(now, _)| (now.id.clone(), place_of(now)))
        .collect()
}

/// The steps of `plan` that run on another model or effort than `written`, the plan as its text
/// has it, gives them, and theirs.
fn other_models(plan: &Plan, written: &Plan) -> BTreeMap<String, StepModel> {
    plan.steps
        .iter()
        .zip(&written.steps)
        .filter(|(now, then)| (&now.model, &now.effort) != (&then.model, &then.effort))
        .map(|(now, _)| {
            let model = StepModel {
                model: now.model.clone(),
                effort: now.effort.clone(),
            };
            (now.id.clone(), model)
        })
        .collect()
}

/// The seconds of `timeout`, a timeout for `step` to run again with, written as the plan's
/// `timeout=` is (see [`GoOn::Again`]).
fn timeout_of(step: &Step, timeout: &str) -> Result<u64> {
    if step.availability.is_some() {
        bail!("an availability step takes no timeout=");
    }
    plan::parse_timeout(timeout)
}

/// The model `model` for `step` to run again on, written as the plan's `model=` is (see
/// [`GoOn::Again`]). Whether its peer offers it is the plan check's to say.
fn model_of(step: &Step, model: &str) -> Result<String> {
    if !step.runs_model() {
        bail!("it runs no model of its own, so it takes no model=");
    }
    let model = model.trim();
    crate::models::check_name(model)?;
    Ok(model.to_owned())
}

/// The reasoning effort `effort` for `step` to run again at, as [`model_of`] is its model.
fn effort_of(step: &Step, effort: &str) -> Result<String> {
    if !step.runs_model() {
        bail!("it runs no model of its own, so it takes no effort=");
    }
    crate::models::check_effort(effort)?;
    Ok(effort.trim().to_ascii_lowercase())
}

/// Checks the timeout, model and effort that `go_on` gives `step`, if it gives any.
fn check_settings(step: &Step, go_on: &GoOn) -> Result<()> {
    let GoOn::Again {
        on: _,
        timeout,
        model,
        effort,
    } = go_on
    else {
        return Ok(());
    };
    if let Some(timeout) = timeout {
        timeout_of(step, timeout)?;
    }
    if let Some(model) = model {
        model_of(step, model)?;
    }
    if let Some(effort) = effort {
        effort_of(step, effort)?;
    }
    Ok(())
}

/// What step `id` took the last time it was placed on a member, as run ledger `ledger` kept it
/// (#2535): that member, its wall time there, its model's time and its checks' time (in
/// seconds), and its attempts. Null when the ledger has no placement of it.
fn last_run(ledger: Option<&RunLedger>, id: &str) -> Value {
    let Some(execution) = ledger
        .and_then(|ledger| ledger.steps.get(id))
        .and_then(|step| step.executions.last())
    else {
        return Value::Null;
    };
    let secs = |ms: u64| ms.saturating_add(500) / 1000;
    let split = &execution.split;
    json!({
        "member": execution.member,
        "took_secs": secs(split.wall_ms),
        "model_secs": secs(split.model_ms),
        "checks_secs": secs(split.checks_ms),
        "attempts": execution.all_attempts().count(),
    })
}

fn can_retarget(step: &Step, state: Option<&StepState>) -> bool {
    step.runs_model()
        || step.team.is_some()
        // A step cancelled while waiting on pause hasn't opened a pull request.
        || (step.pr && matches!(state, Some(StepState::Cancelled { peer: None, .. })))
}

/// Whether `state` is a done step's that committed work.
fn committed(state: Option<&StepState>) -> bool {
    matches!(
        state,
        Some(StepState::Done { evidence: Some(e), .. })
            if e.git.as_ref().is_some_and(|g| g.commit.is_some())
    )
}

/// Adds to `running` the steps of `plan` after one in it, and the steps after those, and so
/// on: what they found was about the work of steps that run again.
fn with_steps_after(plan: &Plan, running: &mut BTreeSet<String>) {
    loop {
        let more: Vec<String> = plan
            .steps
            .iter()
            .filter(|s| !running.contains(&s.id) && s.after.iter().any(|d| running.contains(d)))
            .map(|s| s.id.clone())
            .collect();
        if more.is_empty() {
            break;
        }
        running.extend(more);
    }
}

/// Where `step` runs: `@peer:folder`, `@peer`, `#squad:folder` or `#squad`.
fn place_of(step: &Step) -> String {
    let folder = step
        .share
        .as_deref()
        .map(|f| format!(":{f}"))
        .unwrap_or_default();
    format!("{}{folder}", step.target)
}

/// The model steps to redo with a later step's result and the owner's note, in plan order.
/// If the work was missing, redo the step that needed to supply it without an earlier patch:
/// for a fan-in (#2309), the step it applies that left none, though the others made theirs.
pub fn send_back_to(plan: &Plan, step: &Step, states: &BTreeMap<String, StepState>) -> Vec<String> {
    if matches!(states.get(&step.id), Some(StepState::Failed { .. })) {
        if step.fans_in()
            && let Some(missing) = missing_source(plan, step, states)
        {
            return vec![missing];
        }
        let made = committed_sources(plan, step, states);
        if !made.is_empty() {
            return made;
        }
    }
    missing_source(plan, step, states).into_iter().collect()
}

fn missing_source(
    plan: &Plan,
    step: &Step,
    states: &BTreeMap<String, StepState>,
) -> Option<String> {
    // Each model step whose work it applies (several, for a fan-in), or its branch's.
    let sources: Vec<&Step> = if !step.apply.is_empty() && step.runs_model() {
        step.apply
            .iter()
            .filter_map(|applied| {
                plan.steps
                    .iter()
                    .find(|s| &s.id == applied && s.runs_model())
            })
            .collect()
    } else if step.pr {
        let sources = plan::pr_branch_sources(plan, step);
        let [source] = sources.as_slice() else {
            return None;
        };
        vec![*source]
    } else {
        return None;
    };
    let state = states.get(&step.id)?;
    let rerun = |source: &Step| {
        let Some(source_state) = states.get(&source.id) else {
            return false;
        };
        match state {
            StepState::Failed { .. } => {
                matches!(source_state, StepState::Done { .. }) && !committed(Some(source_state))
            }
            StepState::Skipped { .. } => matches!(
                source_state,
                StepState::Failed { error, .. }
                    if error.starts_with(crate::evidence::NO_CHANGES)
                        || error.rsplit_once("\n\n").is_some_and(|(_, reason)| {
                            reason.starts_with(crate::evidence::NO_CHANGES)
                        })
            ),
            _ => false,
        }
    };
    sources
        .into_iter()
        .find(|source| rerun(source))
        .map(|source| source.id.clone())
}

/// Each step it applies, following applied-only steps, or the nearest model step that
/// committed along each line of steps before it.
fn committed_sources(
    plan: &Plan,
    failed: &Step,
    states: &BTreeMap<String, StepState>,
) -> Vec<String> {
    let made_work = |s: &Step| s.runs_model() && committed(states.get(&s.id));
    let mut found = BTreeSet::new();
    if !failed.apply.is_empty() {
        for applied in &failed.apply {
            let Some(mut source) = plan.steps.iter().find(|s| &s.id == applied) else {
                continue;
            };
            let mut seen = BTreeSet::new();
            while let Some(made) = plan::applied_only(plan, source, states) {
                if !seen.insert(made.id.as_str()) {
                    break;
                }
                source = made;
            }
            if made_work(source) {
                found.insert(source.id.as_str());
            }
        }
    } else {
        let mut seen = BTreeSet::new();
        let mut todo: Vec<&str> = failed.after.iter().map(String::as_str).collect();
        while let Some(id) = todo.pop() {
            if !seen.insert(id) {
                continue;
            }
            let Some(step) = plan.steps.iter().find(|s| s.id == id) else {
                continue;
            };
            if made_work(step) {
                found.insert(id);
            } else {
                todo.extend(step.after.iter().map(String::as_str));
            }
        }
    }
    plan.steps
        .iter()
        .filter(|s| found.contains(s.id.as_str()))
        .map(|s| s.id.clone())
        .collect()
}

impl Resumed {
    fn route_pulls(
        &mut self,
        peers: &[PeerInfo],
        squads: &SquadStore,
        mut automatic: Option<&mut Automatic>,
    ) -> Result<()> {
        for step in &mut self.plan.steps {
            let Some(pull) = self.pulls.get_mut(&step.id) else {
                continue;
            };
            if let Some(auto) = automatic.as_deref_mut() {
                auto.avoid.remove(&step.id);
            }
            if let Err(error) = pull.repository() {
                if self.requested_pulls.contains(&step.id) {
                    bail!("step {} cannot move: {error}", step.id);
                }
                pull.on_boss = false;
                continue;
            }
            let places = pull.places(peers);
            let here = place_of(step);
            let to = if self.requested_pulls.contains(&step.id) {
                if !places.contains(&here) {
                    bail!(
                        "step {} can only go on from a connected peer with edit access to a folder that takes pull request steps in the same repository",
                        step.id
                    );
                }
                Some(here.clone())
            } else {
                match pull.place_for(step, peers, squads) {
                    PullPlace::Peer(place) => Some(place),
                    PullPlace::Legacy => {
                        self.pulls.remove(&step.id);
                        continue;
                    }
                    PullPlace::Boss => None,
                }
            };
            if let Some(to) = to {
                let (target, folder) = parse_on(&to)?;
                let from = &pull.request.from;
                if let Some(auto) = automatic.as_deref_mut()
                    && let Target::Peer(peer) = &target
                    && peer != from
                {
                    pull.request.why = if peers.iter().any(|p| &p.name == from) {
                        format!("{from} wasn't available to follow the pull request")
                    } else {
                        format!("{from} didn't connect again within an hour")
                    };
                    auto.message.push_str(&format!(
                        "; moved the pull request step for #{} to {peer}: {}",
                        pull.request.pull.number, pull.request.why
                    ));
                }
                if to != here {
                    step.target = target;
                    step.share = folder;
                    self.moved.insert(step.id.clone(), to);
                }
            } else {
                pull.on_boss = true;
                // A step on a squad goes only to its members (#1309): none can take it over.
                if let (Some(auto), Target::Squad(squad)) = (automatic.as_deref_mut(), &step.target)
                {
                    auto.message.push_str(&format!(
                        "; no member of #{squad} can take over the pull request for #{}: the \
                         boss watches it for merging",
                        pull.request.pull.number
                    ));
                }
            }
        }
        Ok(())
    }

    /// What the new run starts from: the reused steps as they ended, and the steps done
    /// again from their earlier work.
    pub fn resume(&self) -> Resume {
        Resume {
            finished: self.finished.clone(),
            sent: BTreeMap::new(),
            clocks: BTreeMap::new(),
            automatic: false,
            avoid: BTreeMap::new(),
            escalated: BTreeMap::new(),
            redo: self.redo.clone(),
            pulls: self.pulls.clone(),
            kept_branches: self.kept_branches.clone(),
            held_branches: self.held_branches.clone(),
        }
    }

    /// The plan check's errors that stop it, from `problems`: those of the steps that run,
    /// and of the plan as a whole (a reused step needn't be able to run now).
    pub fn errors(&self, problems: &[Problem]) -> Vec<String> {
        problems
            .iter()
            .filter(|p| p.error && p.step.as_ref().is_none_or(|s| self.runs.contains(s)))
            .filter(|p| p.step.as_ref().is_none_or(|s| !self.pulls.contains_key(s)))
            .map(|p| match &p.step {
                Some(step) => format!("step {step}: {}", p.message),
                None => p.message.clone(),
            })
            .collect()
    }

    /// The plan of the steps that run, for what they need set up (Work IQ's account, the
    /// notices of sign-offs).
    pub fn running_plan(&self) -> Plan {
        running_plan(&self.plan, &self.reused)
    }

    /// The fan-ins of its run that ran out of time, for an automatic resume, which runs them
    /// on the plan's code model (#3830), but for those a resume gave a model or effort; none
    /// when no other fan-in did.
    fn escalations(&self, profile: &Profile) -> Result<Option<Escalations>> {
        let ready = self.plan.prepare(&profile.knowledge(), &profile.skills())?;
        let ended = self.earlier.steps.iter().map(|s| (&s.step, &s.state));
        Ok(Escalations::of(
            ready,
            ended,
            &self.models,
            &self.finished,
            || Linked::of_plan(profile, &self.plan),
        ))
    }

    /// Runs `plan` instead: its plan with some steps moved or on another model.
    fn run_instead(&mut self, plan: Plan) -> Result<()> {
        let written = Plan::parse(&self.earlier.plan_text)?;
        self.moved = moved_steps(&plan, &written);
        self.models = other_models(&plan, &written);
        self.plan = plan;
        Ok(())
    }

    /// Where a reused step ran, unless its task already names an earlier origin.
    pub(crate) fn carried_from(&self, task: Option<u64>) -> Option<CarriedFrom> {
        Some(CarriedFrom {
            plan: self.earlier.plan?,
            run: self.earlier.id.clone(),
            task,
        })
    }

    /// What the new run is kept with while it goes (see [`Resuming`]).
    pub fn resuming(&self) -> Resuming {
        Resuming {
            run: self.earlier.id.clone(),
            reused: self.reused.clone(),
            moved: self.moved.clone(),
            timeouts: self.timeouts.clone(),
            models: self.models.clone(),
            redo: self.redo.clone(),
            automatic: None,
            pulls: self.pulls.clone(),
            kept_branches: self.kept_branches.clone(),
            held_branches: self.held_branches.clone(),
        }
    }

    /// The GitHub issues of the run it resumes, if it was tracked on some.
    pub fn tracked(&self) -> Option<&TrackedRun> {
        self.earlier.tracked.as_ref().filter(|t| t.issue.is_some())
    }

    /// Marks `run`, the new run's record, as resuming this one (see [`mark`]).
    pub fn mark(&self, run: &mut RunRecord) {
        mark(run, &self.earlier);
    }

    /// The holds of the run it resumes that the new run holds again (#2454): each merge hold
    /// and step hold of a step of its plan, with the same who, from where and since when, and
    /// what `merge=hold` held there (released, it stays released). When one can't be carried
    /// over, each pull request step that runs holds its merge itself, as `merge=hold` does, and
    /// says why. A run whose record kept no holds carries the merge holds its audit log says
    /// it had, which [`ready_with`] puts in its record first (see [`plan::RunHolds::audited`]).
    pub fn carried_holds(&self) -> CarriedHolds {
        let mut carried = CarriedHolds::default();
        let Some(holds) = &self.earlier.holds else {
            return carried;
        };
        let step = |id: &str| self.plan.steps.iter().find(|s| s.id == id);
        let mut lost = Vec::new();
        for (id, pause) in &holds.merges {
            match step(id) {
                Some(s) if s.pr => carried.hold(MergeHoldEvent::Hold, id, pause.clone(), None),
                Some(_) => lost.push(format!(
                    "step {id}'s merge hold (it isn't a pull request step now)"
                )),
                None => lost.push(format!(
                    "step {id}'s merge hold (the plan has no step {id})"
                )),
            }
        }
        for (id, pause) in &holds.steps {
            match step(id) {
                Some(_) => carried.hold(MergeHoldEvent::StepHold, id, pause.clone(), None),
                None => lost.push(format!("step {id}'s hold (the plan has no step {id})")),
            }
        }
        carried.paused.planned_holds = holds
            .planned
            .iter()
            .filter(|id| step(id).is_some())
            .cloned()
            .collect();
        // A paused plan doesn't merge either: it stays paused until its owner resumes it.
        carried.paused.plan = holds.plan.clone();
        if lost.is_empty() {
            return carried;
        }
        let why = format!(
            "{} couldn't be carried over from run {}",
            lost.join(", "),
            self.earlier.id
        );
        for s in &self.plan.steps {
            if s.pr && self.runs.contains(&s.id) && !carried.paused.merge_holds.contains_key(&s.id)
            {
                let pause = plan::Pause::now(&format!("you (resume: {why})"));
                carried.hold(MergeHoldEvent::Hold, &s.id, pause, Some(why.clone()));
            }
        }
        carried
    }

    /// The combined preview adds placement choices to the summary, running the caller's
    /// plan check on this thread. Each failed step says whether it takes a model and an
    /// effort (`takes_model`: it runs a model), the `provider` whose models it runs, and the
    /// `model` and `effort` it runs with unless its resume names others: its own, else the
    /// plan's, else the model of the agent it acts as, from `skills` (null: its member's
    /// default), for the dialog to offer others (#3830).
    pub fn preview(
        &self,
        peers: &[PeerInfo],
        squads: &SquadStore,
        ledger: Option<&RunLedger>,
        skills: &Skills,
        check: impl Fn(&Plan) -> Vec<Problem>,
    ) -> Value {
        let mut summary = self.preview_summary(ledger, skills);
        summary
            .as_object_mut()
            .unwrap()
            .remove("placements_pending");
        let base = self.errors(&check(&self.plan));
        let failed = summary["failed"].as_array_mut().unwrap();
        for (row, (step, mut places)) in failed.iter_mut().zip(self.placement_rows(peers, squads)) {
            let pull = self.pulls.get(&step.id);
            if pull.is_none() {
                places.retain(|place| self.accepts_placement(&step.id, place, &base, &check));
            }
            row["original_online"] = json!(pull.is_some_and(|p| p.original_online(step, peers)));
            row["places"] = json!(places);
        }
        summary
    }

    fn ended(&self, id: &str) -> Option<&StepState> {
        self.earlier
            .steps
            .iter()
            .find(|s| s.step.id == id)
            .map(|s| &s.state)
    }

    /// Both parts name the same steps in plan order, including movable cancellations.
    fn failed_steps(&self) -> impl Iterator<Item = PreviewStep<'_>> {
        self.plan.steps.iter().filter_map(|step| {
            let state = self.ended(&step.id)?;
            let movable = self.pulls.contains_key(&step.id) || can_retarget(step, Some(state));
            let (peer, error) = match state {
                StepState::Failed { peer, error, .. } => (peer, Some(error.as_str())),
                StepState::Cancelled { peer, .. } if movable => (peer, None),
                _ => return None,
            };
            Some(PreviewStep {
                step,
                peer: peer.as_deref(),
                error,
                movable,
            })
        })
    }

    /// What resuming it reuses and runs when each failed step runs again where it ran, for the
    /// Resume… dialog: each step in plan order with how it ended there and the steps it runs
    /// after, and each failed step with where it ran, the steps its work would be sent back
    /// to (none: it can only run again) and every step that would run then. Other places
    /// are checked separately by [`Self::placements`]. Each failed step says its timeout as
    /// it ran (`timeout_secs`), whether it takes one (`takes_timeout`: an availability step
    /// doesn't), when its timeout cancelled it, how long it ran and had waited at its member
    /// (`timed_out`, in seconds; null where its run didn't say), and what it took the last time
    /// it ran, from the run's ledger `ledger` (`last_run`, see [`last_run`]), for the dialog to
    /// offer it another timeout (#1629, #2535).
    pub(crate) fn preview_summary(&self, ledger: Option<&RunLedger>, skills: &Skills) -> Value {
        let steps: Vec<Value> = self
            .plan
            .steps
            .iter()
            .map(|s| {
                let status = match self.ended(&s.id) {
                    Some(StepState::Done { .. }) => "done",
                    Some(StepState::Failed { .. }) => "failed",
                    Some(StepState::Skipped { .. }) => "skipped",
                    Some(StepState::Cancelled { .. }) => "cancelled",
                    _ => "unfinished",
                };
                json!({ "step": s.id, "status": status, "after": s.after })
            })
            .collect();
        let mut placements_pending = false;
        let failed: Vec<Value> = self
            .failed_steps()
            .map(|failed| {
                let step = failed.step;
                placements_pending |= failed.movable;
                let pull = self.pulls.get(&step.id);
                let timed_out = failed.error.and_then(TimedOut::of_error);
                let mut send_back = self.send_back.get(&step.id).cloned().unwrap_or_default();
                // A step that never reached a peer couldn't review work, but the boss
                // may have found that the work was missing.
                if failed.peer.is_none() {
                    send_back.retain(|source| !committed(self.ended(source)));
                }
                let mut running: BTreeSet<String> = self.runs.iter().cloned().collect();
                running.extend(send_back.iter().cloned());
                with_steps_after(&self.plan, &mut running);
                let then: Vec<&String> = if send_back.is_empty() {
                    Vec::new()
                } else {
                    self.plan
                        .steps
                        .iter()
                        .map(|s| &s.id)
                        .filter(|id| running.contains(*id))
                        .collect()
                };
                let takes_model = step.runs_model();
                let as_ran = |own: &Option<String>, plans: &Option<String>| {
                    own.clone().or(plans.clone()).filter(|_| takes_model)
                };
                // As Plan::prepare resolves it. An agent that can't be read now is the plan
                // check's to report.
                let model = as_ran(&step.model, &self.plan.model).or_else(|| {
                    let agented = plan::with_agent(step, &self.plan, skills).ok()?;
                    agented.model.filter(|_| takes_model)
                });
                json!({
                    "step": step.id,
                    "cancelled": failed.error.is_none(),
                    "peer": failed.peer,
                    "on": place_of(step),
                    "pull_request": pull.map(|p| p.request.pull.number),
                    "pull_request_wait": pull.and_then(|p| {
                        p.repository().err().map(|error| p.repository_wait(&error))
                    }),
                    "send_back": send_back,
                    "runs_if_sent_back": then,
                    "movable": failed.movable,
                    "timeout_secs": step.timeout,
                    "takes_timeout": step.availability.is_none(),
                    "takes_model": takes_model,
                    "provider": step.provider,
                    "model": model,
                    "effort": as_ran(&step.effort, &self.plan.effort),
                    "timed_out": timed_out.map(|t| {
                        json!({ "ran_secs": t.ran, "waited_secs": t.waited })
                    }),
                    "last_run": last_run(ledger, &step.id),
                })
            })
            .collect();
        json!({
            "steps": steps, "reused": self.reused, "runs": self.runs, "failed": failed,
            "placements_pending": placements_pending,
        })
    }

    fn placement_rows(&self, peers: &[PeerInfo], squads: &SquadStore) -> Vec<(&Step, Vec<String>)> {
        self.failed_steps()
            .map(|failed| {
                let step = failed.step;
                let places = if let Some(pull) = self.pulls.get(&step.id) {
                    let here = place_of(step);
                    pull.places(peers)
                        .into_iter()
                        .filter(|p| p != &here)
                        .collect()
                } else if failed.movable {
                    self.candidates(step, peers, squads)
                } else {
                    Vec::new()
                };
                (step, places)
            })
            .collect()
    }

    /// Reject errors on the moved step and any other new error that would stop the run.
    fn accepts_placement(
        &self,
        id: &str,
        place: &str,
        base: &[String],
        check: impl FnOnce(&Plan) -> Vec<Problem>,
    ) -> bool {
        let Ok((target, folder)) = parse_on(place) else {
            return false;
        };
        let mut plan = self.plan.clone();
        let moved = plan.steps.iter_mut().find(|s| s.id == id).unwrap();
        moved.target = target;
        if folder.is_some() {
            moved.share = folder;
        }
        let problems = check(&plan);
        !problems
            .iter()
            .any(|p| p.error && p.step.as_deref() == Some(id))
            && self.errors(&problems).iter().all(|e| base.contains(e))
    }

    /// Check independent moves against the unchanged plan, not against one another.
    /// Pull request takeovers have their own repository and signer checks. With `only`, just
    /// that step's moves are checked.
    /// Once `abandoned`, it starts no other check, waits for those running and returns None.
    pub(crate) fn placements(
        &self,
        only: Option<&str>,
        peers: &[PeerInfo],
        squads: &SquadStore,
        check: impl Fn(&Plan, Option<(&str, &str)>) -> Vec<Problem> + Sync,
        abandoned: impl Fn() -> bool + Sync,
    ) -> Option<Vec<(&Step, Vec<String>)>> {
        if abandoned() {
            return None;
        }
        let mut rows = self.placement_rows(peers, squads);
        rows.retain(|(step, _)| only.is_none_or(|id| step.id == id));
        // Bound the number of plan clones and workers even with many steps and folders.
        // Fill the existing slots so completion order never changes the menu order.
        let jobs: Vec<_> = rows
            .iter_mut()
            .filter(|(step, _)| !self.pulls.contains_key(&step.id))
            .flat_map(|(step, places)| {
                let id = step.id.as_str();
                places.iter_mut().map(move |place| (id, place))
            })
            .collect();
        if !jobs.is_empty() {
            let base = self.errors(&check(&self.plan, None));
            let accepted = |id: &str, place: &str| {
                self.accepts_placement(id, place, &base, |plan| check(plan, Some((id, place))))
            };
            let workers = jobs.len().min(16);
            let pending = std::sync::Mutex::new(jobs.into_iter());
            std::thread::scope(|scope| {
                for _ in 0..workers {
                    scope.spawn(|| {
                        while !abandoned() {
                            let Some((id, place)) = pending.lock().unwrap().next() else {
                                break;
                            };
                            if !accepted(id, place) {
                                place.clear();
                            }
                        }
                    });
                }
            });
        }
        // The places left unchecked must not pass for accepted ones.
        if abandoned() {
            return None;
        }
        for (_, places) in &mut rows {
            places.retain(|p| !p.is_empty());
        }
        Some(rows)
    }

    /// The other places failed step `step` could run on again: each folder of `peers`
    /// (`@peer:folder`) and of the members of `squads` (`#squad:folder`; `#any`: of every
    /// peer), or for a step that names no folder, each peer and squad (`@peer`, `#squad`);
    /// before checking the plan at each place. Peers first, each
    /// list sorted; for a step that checks the work of a reused step (`apply=`), the peers
    /// other than the one that made that work come before it.
    fn candidates(&self, step: &Step, peers: &[PeerInfo], squads: &SquadStore) -> Vec<String> {
        let maker = plan::made_by(step, &self.finished);
        let (mut on_peers, mut on_maker) = (BTreeSet::new(), BTreeSet::new());
        for peer in peers {
            let places = if maker == Some(peer.name.as_str()) {
                &mut on_maker
            } else {
                &mut on_peers
            };
            if step.share.is_some() {
                places.extend(
                    peer.shares
                        .iter()
                        .map(|f| format!("@{}:{}", peer.name, f.name)),
                );
            } else {
                places.insert(format!("@{}", peer.name));
            }
        }
        let mut names: Vec<&str> = Vec::new();
        if squads.is_any(ANY_SQUAD) {
            names.push(ANY_SQUAD);
        }
        names.extend(squads.squads.iter().map(|s| s.name.as_str()));
        let mut on_squads = BTreeSet::new();
        for name in names {
            if step.share.is_none() {
                on_squads.insert(format!("#{name}"));
                continue;
            }
            for peer in squads.online(name, peers).unwrap_or_default() {
                on_squads.extend(peer.shares.iter().map(|f| format!("#{name}:{}", f.name)));
            }
        }
        let here = place_of(step);
        on_peers
            .into_iter()
            .chain(on_maker)
            .chain(on_squads)
            .filter(|place| place != &here)
            .collect()
    }
}

/// Marks `run` as the run that resumes `earlier`: it says so, naming that run's plan, it
/// starts when that one did (so the reused steps' evidence falls within it), and it knows the
/// keys of the peers that did the reused steps, as that run knew them. It carries the session
/// keeping watch as its origin when `earlier` did (#1814, see [`RunRecord::by_watch`]), and
/// where `earlier` was started, unless it says where it was (#2435, see [`RunRecord::via`]).
/// Likewise the name of the schedule that launched `earlier` (see [`RunRecord::schedule`]).
pub fn mark(run: &mut RunRecord, earlier: &RunRecord) {
    run.resumes = Some(earlier.id.clone());
    run.resumes_plan = earlier.plan;
    run.started_unix = earlier.started_unix;
    run.by_watch |= earlier.by_watch;
    if run.via.is_none() {
        run.via.clone_from(&earlier.via);
    }
    if run.schedule.is_none() {
        run.schedule.clone_from(&earlier.schedule);
    }
    let reused: BTreeSet<&str> = earlier
        .steps
        .iter()
        .filter_map(|s| match &s.state {
            StepState::Done {
                evidence: Some(e), ..
            } => Some(e.signature.as_str()),
            _ => None,
        })
        .collect();
    for record in &run.steps {
        if let StepState::Done {
            peer,
            evidence: Some(e),
            ..
        } = &record.state
            && reused.contains(e.signature.as_str())
            && let Some(id) = earlier.peer_ids.get(peer)
        {
            run.peer_ids.insert(peer.clone(), id.clone());
        }
    }
}

/// The profile's agent with its peers connected within `wait` over `network`, to resume a
/// run when the profile's own agent doesn't run (`proofkin runs resume`).
pub async fn connect(
    profile: &Profile,
    wait: Duration,
    network: Network,
) -> Result<(Agent, InstanceLock)> {
    let (agent, instance) = crate::factory::manage::peer_agent(
        profile,
        network,
        "resume the run",
        "Tasks › the run's card › Resume…",
    )
    .await?;
    agent.say_branch_needs(profile);
    agent.watch_lessons_tended(profile, Duration::from_secs(3));
    let trust = profile.trust()?;
    for peer in &trust.peers {
        let (agent, addr) = (agent.clone(), peer.addr());
        tokio::spawn(async move {
            let _ = agent.connect(addr).await;
        });
    }
    let deadline = std::time::Instant::now() + wait;
    while std::time::Instant::now() < deadline && agent.peers().len() < trust.peers.len() {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    // The folders each shares come with its hello: a moment for the last ones.
    tokio::time::sleep(Duration::from_millis(500)).await;
    agent.settle_peers().await;
    // A resumed run may take hours: peers that drop are dialed again.
    agent.keep_connected(Duration::from_secs(30));
    Ok((agent, instance))
}

/// The holds a resumed run carries over from the run it resumes (#2454; see
/// [`Resumed::carried_holds`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CarriedHolds {
    /// What the new run starts with held.
    pub paused: plan::Paused,
    /// Each hold it starts with, in the order the audit says them.
    pub holds: Vec<CarriedHold>,
}

/// A hold a resumed run starts with: a merge hold ([`MergeHoldEvent::Hold`]) or step hold
/// ([`MergeHoldEvent::StepHold`]) of step `step`, as the run it resumes had it, or, with `why`,
/// the merge hold a pull request step takes itself because a hold couldn't be carried over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarriedHold {
    pub kind: MergeHoldEvent,
    pub step: String,
    pub pause: plan::Pause,
    pub why: Option<String>,
}

impl CarriedHolds {
    /// What of it only its owner can release, and only in the web UI: each merge hold it
    /// carries over but `merge=hold`'s (a run without the web UI takes those too), each step
    /// hold and the plan's pause. None if nothing; a resume without the web UI refuses
    /// otherwise, as it couldn't release them.
    pub fn needs_web_ui(&self) -> Option<String> {
        let paused = &self.paused;
        let mut held: Vec<String> = paused
            .merge_holds
            .iter()
            .filter(|(_, pause)| !pause.planned())
            .map(|(step, pause)| format!("step {step}'s merge (held by {})", pause.by))
            .collect();
        held.extend(
            paused
                .steps
                .iter()
                .map(|(step, pause)| format!("step {step} (held by {})", pause.by)),
        );
        if let Some(pause) = &paused.plan {
            held.push(format!("the plan (paused by {})", pause.by));
        }
        (!held.is_empty()).then(|| held.join(", "))
    }

    fn hold(&mut self, kind: MergeHoldEvent, step: &str, pause: plan::Pause, why: Option<String>) {
        let held = match kind {
            MergeHoldEvent::StepHold => &mut self.paused.steps,
            _ => &mut self.paused.merge_holds,
        };
        held.insert(step.to_owned(), pause.clone());
        self.holds.push(CarriedHold {
            kind,
            step: step.to_owned(),
            pause,
            why,
        });
    }

    /// Audits each hold run `run`, which resumes `earlier`, starts with, saying that it
    /// carried it over from that run, and says it in the activity: the records, in order.
    pub fn report(
        &self,
        agent: &Agent,
        profile: &Profile,
        earlier: &RunRecord,
        run: &str,
    ) -> Vec<MergeHoldRecord> {
        let ts_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let records: Vec<MergeHoldRecord> = self
            .holds
            .iter()
            .map(|hold| MergeHoldRecord {
                ts_ms,
                merge_hold: hold.kind,
                by: hold.pause.by.clone(),
                from: hold.pause.from,
                run: Some(run.to_owned()),
                step: Some(hold.step.clone()),
                pull: None,
                carried: Some(HoldCarried {
                    run: earlier.id.clone(),
                    plan: earlier.plan,
                }),
            })
            .collect();
        for record in &records {
            agent.report_merge_hold(profile, record);
        }
        records
    }
}

/// A stopped run checked and ready to resume as `profile`'s agent (see [`start`]).
pub struct ReadyResume {
    pub resumed: Resumed,
    /// Its plan prepared to run (knowledge and skills put in).
    pub ready: Plan,
    pub squads: SquadStore,
    pub kb: KnowledgeBase,
    pub recipients: Recipients,
    pub profile: Profile,
    pub work: Option<Arc<dyn WorkContext>>,
    pub notices: Option<Arc<Notifier>>,
    pub(crate) automatic: Option<Automatic>,
    /// What launches it, if the boss resumes the run by itself: told of its steps as it runs.
    pub(crate) retrier: Option<automatic::Retrier>,
    /// What its owner pauses of it as it runs (see [`plan::Paused`]): it starts with the holds
    /// it carries over (`carried`).
    pub pauses: plan::RunPauses,
    /// The holds it carries over from the run it resumes (#2454), which its start audits.
    pub carried: CarriedHolds,
    /// It starts with the work its steps go on from (see `kept_work`).
    pub retries: plan::RunRetries,
    _hold: ResumeHold,
}

/// Run `id` of `profile`, made ready to resume as `ask` asks (see [`prepare`]) and checked as
/// a new run is, against the peers connected to `agent`: the steps that run must be able to
/// (a reused step needn't). Refused while it, or a run resuming it, is still going.
pub fn start(agent: &Agent, profile: &Profile, id: &str, ask: &Ask) -> Result<ReadyResume> {
    let squads = agent.squads(profile);
    start_with(agent, profile, squads, id, ask)
}

/// [`start`], with the profile's squads as `squads` has them.
pub fn start_with(
    agent: &Agent,
    profile: &Profile,
    squads: SquadStore,
    id: &str,
    ask: &Ask,
) -> Result<ReadyResume> {
    if let Some(why) = still_going(&profile.runs_in_progress_dir(), id) {
        bail!("{why}");
    }
    let resumed = prepare_profile(profile, id, &agent.id().to_string(), ask)?;
    ready_with(agent, profile, squads, resumed, None)
}

pub(crate) fn ready_with(
    agent: &Agent,
    profile: &Profile,
    squads: SquadStore,
    mut resumed: Resumed,
    mut automatic: Option<Automatic>,
) -> Result<ReadyResume> {
    let kb = profile.knowledge();
    let skills = profile.skills();
    let recipients = Recipients::of(agent, profile);
    let peers = agent.peers();
    resumed.route_pulls(&peers, &squads, automatic.as_mut())?;
    let problems = plan::preflight_resumed(
        &resumed.plan,
        &peers,
        &squads,
        &kb,
        &skills,
        &recipients,
        &resumed.finished,
    );
    let id = &resumed.earlier.id;
    let errors = resumed.errors(&problems);
    if !errors.is_empty() {
        bail!("run {id} was not resumed: {}", errors.join("; "));
    }
    // No online member can make the branch these steps need now (#4013): each waits for the
    // member holding it, unless one that can make it from its kept work connects meanwhile.
    resumed.held_branches = problems
        .iter()
        .filter(|problem| problem.code == Some(plan::WAITS_FOR_HOLDER))
        .filter_map(|problem| problem.step.clone())
        .collect();
    let mut ready = resumed.plan.prepare(&kb, &skills)?;
    // Its sign-offs are the owner's, as when the web UI resumes it.
    ready.delegate_off |= is_release(&resumed.earlier);
    if let Some(automatic) = &mut automatic {
        // A step stopped on the member holding its branch goes back there: only that member can
        // open its pull request from that branch (#4013).
        automatic.avoid.retain(|id, stopped| {
            let step = ready.steps.iter().find(|step| &step.id == id);
            step.and_then(|step| plan::holds_branch(&ready, step, &resumed.finished, &squads))
                .is_none_or(|holder| holder != *stopped)
        });
        plan::check_resume_members(&ready, &peers, &squads, &automatic.avoid)?;
    }
    let check = |plan: &Plan| {
        plan::preflight_resumed_untimed(
            plan,
            &peers,
            &squads,
            &kb,
            &skills,
            &recipients,
            &resumed.finished,
        )
    };
    let runs = profile.runs_dir();
    let retries = resumed.goes_on_from(agent, &peers, &squads, &runs, automatic.as_ref(), check);
    let running = resumed.running_plan();
    let work = plan::work_context(profile, &running)?;
    let notices = plan::notices(profile, &running);
    // A run whose record kept no holds (saved before #2454) holds again the merge holds its
    // audit log says it had: its own, and those of no run on its steps' pull requests.
    if resumed.earlier.holds.is_none() {
        let pulls = resumed
            .pulls
            .iter()
            .map(|(step, pull)| (step.clone(), pull.request.pull.url.clone()))
            .collect();
        resumed.earlier.holds = plan::RunHolds::audited(&profile.audit_path(), id, &pulls);
    }
    let carried = resumed.carried_holds();
    let hold = ResumeHold::of(&profile.runs_dir(), &resumed.earlier.id)?;
    Ok(ReadyResume {
        resumed,
        ready,
        squads,
        kb,
        recipients,
        profile: profile.clone(),
        work,
        notices,
        automatic,
        retrier: None,
        pauses: plan::RunPauses::new(carried.paused.clone()),
        carried,
        retries: plan::RunRetries::new(retries),
        _hold: hold,
    })
}

/// Refuses a command to resume `run`, the bump of a protected repository's release, in a model's
/// shell or a check (#4742): it goes on to open and merge the bump's pull request.
pub fn check_shell(profile: &Profile, run: &RunRecord) -> Result<()> {
    if bumps_protected(profile, run)? {
        owners_own("resume a release of a protected repository")?;
    }
    Ok(())
}

/// Whether `run` is the bump of a protected repository's release.
fn bumps_protected(profile: &Profile, run: &RunRecord) -> Result<bool> {
    if !is_release(run) {
        return Ok(false);
    }
    let repos = crate::github::RepoStore::load(&profile.repos_path())?;
    for step in &run.steps {
        if let Some(repo) = step.step.share.as_deref().and_then(|s| repos.get(s).ok())
            && Gate::find(profile, &repo.host, &repo.slug)?.protects(&repo.slug)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the automatic release flow started `run`.
fn is_release(run: &RunRecord) -> bool {
    run.via.as_deref() == Some(crate::repo_lessons::release_flow::VIA)
}

impl Resumed {
    /// Verifies the run it resumes anew, as it is saved now, for the moment its resume starts:
    /// it was prepared before that, and an automatic resume may have waited for its peers since.
    /// Refused unless each step whose work it uses is still recorded as it was then, checks out
    /// if it was signed (see [`prepare`]), and has the work that was read then and runs now.
    pub(crate) fn recheck(&self, runs_dir: &Path) -> Result<()> {
        let id = &self.earlier.id;
        let saved = RunRecord::load(runs_dir, id)?;
        let checks = saved.verify(Some(&runs_dir.join(id)));
        let found = self.redo.values().flat_map(|rework| &rework.found);
        let uses: BTreeSet<&String> = self
            .finished
            .keys()
            .chain(self.redo.keys())
            .chain(found.map(|found| &found.step))
            .collect();
        for step in uses {
            if let Err(e) = self.recheck_step(step, &saved, &checks) {
                bail!("step {step} of run {id} doesn't check out: {e:#}");
            }
        }
        Ok(())
    }

    /// [`Self::recheck`]s step `step`, by the run as it is `saved` now and its `checks`.
    fn recheck_step(
        &self,
        step: &str,
        saved: &RunRecord,
        checks: &[(String, Result<String>)],
    ) -> Result<()> {
        let mut checked = false;
        for (_, check) in checks.iter().filter(|(of, _)| of == step) {
            if let Err(e) = check {
                bail!("{e:#}");
            }
            checked = true;
        }
        // A step without evidence has no check, so one that lost it, or its record, shows here.
        let records = |run: &RunRecord| -> Vec<StepRecord> {
            let of_step = run.steps.iter().filter(|record| record.step.id == step);
            of_step.cloned().collect()
        };
        let prepared = records(&self.earlier);
        if records(saved) != prepared {
            bail!("its saved record changed after the resume was prepared");
        }
        let evidence = prepared.iter().find_map(|record| match &record.state {
            StepState::Done { evidence, .. } | StepState::Failed { evidence, .. } => {
                evidence.as_ref()
            }
            _ => None,
        });
        if evidence.is_some() && !checked {
            bail!("its signed evidence wasn't checked");
        }
        let patch = match self.finished.get(step) {
            Some(StepState::Done { patch, .. }) => patch.as_ref(),
            _ => self.redo.get(step).and_then(|rework| rework.patch.as_ref()),
        };
        // A team's evidence is checked by its own run, not by the patch.
        let signed = evidence
            .filter(|evidence| evidence.team.is_none())
            .and_then(|evidence| evidence.git.as_ref()?.patch_sha256.as_ref());
        if let (Some(patch), Some(signed)) = (patch, signed)
            && &crate::evidence::sha256_hex(patch.as_bytes()) != signed
        {
            bail!("the patch the resume was prepared with doesn't match the signed patch hash");
        }
        if let Some(work) = self.workiq.get(step)
            && !work.text.is_empty()
            && !work.sha256.is_empty()
            && crate::evidence::sha256_hex(work.text.as_bytes()) != work.sha256
        {
            bail!("the Work IQ context the resume was prepared with doesn't have its hash");
        }
        Ok(())
    }
}

impl ReadyResume {
    /// Runs it: on the GitHub issues of the run it resumes, if that run was tracked; then
    /// saves its evidence record, which says which run it resumes, and the knowledge the
    /// steps that ran produced. Returns the run (saved unless saving failed, which is
    /// printed, like tracking problems). Refused, with nothing started or saved, if the saved
    /// work it uses doesn't check out any more: it may have changed since this was made ready.
    pub async fn run(
        self,
        agent: &Agent,
        on_update: impl FnMut(&str, &StepState),
    ) -> Result<RunRecord> {
        plan::on_heap(|| self.run_cancellable(agent, RunCancellation::default(), on_update)).await
    }

    /// As [`Self::run`], with explicit cancellation that still saves the run.
    pub async fn run_cancellable(
        self,
        agent: &Agent,
        cancellation: RunCancellation,
        on_update: impl FnMut(&str, &StepState),
    ) -> Result<RunRecord> {
        plan::on_heap(|| self.run_whole(agent, cancellation, on_update)).await
    }

    /// [`Self::run_cancellable`]'s work, which that keeps on the heap: what a run holds from
    /// start to end is large (#4474).
    async fn run_whole(
        self,
        agent: &Agent,
        cancellation: RunCancellation,
        mut on_update: impl FnMut(&str, &StepState),
    ) -> Result<RunRecord> {
        let _awake = agent.plan_in_progress();
        let resumed = &self.resumed;
        resumed.recheck(&self.profile.runs_dir())?;
        let mut resume = resumed.resume();
        if let Some(automatic) = &self.automatic {
            println!("{}", automatic.message);
            resume.automatic = true;
            resume.avoid.clone_from(&automatic.avoid);
            resume.escalated.clone_from(&automatic.escalated);
        }
        let run_id = crate::runs::new_run_id();
        let going = agent.resume_in_progress(&run_id, &resumed.earlier.id);
        let repos = crate::tracker::work_repositories(
            &self.profile,
            &resumed.plan,
            &agent.peers(),
            &self.squads,
        );
        let tracking = match resumed.tracked() {
            None => None,
            Some(tracked) => {
                let plan = plan::with_result_labels(&resumed.plan, &resumed.finished);
                let info = crate::tracker::PlanInfo {
                    text: Some(resumed.earlier.plan_text.clone()),
                    started: Some(crate::runs::unix_now()),
                    resumes: Some(crate::tracker::Resumed {
                        run: resumed.earlier.id.clone(),
                        plan: resumed.earlier.plan,
                        reused: resumed.reused.clone(),
                    }),
                    ended: resumed.finished.clone(),
                    repos: repos.clone(),
                    ..crate::tracker::PlanInfo::default()
                };
                // On the heap, as what it awaits below, to keep the run's future small (#1532).
                match plan::on_heap(|| {
                    crate::tracker::take_up(
                        &self.profile,
                        &plan,
                        &run_id,
                        agent.name(),
                        tracked,
                        &info,
                    )
                })
                .await
                {
                    Ok(tracking) => tracking,
                    // The privacy guard refused it: none of its steps runs again.
                    Err(e) if crate::tracker::refused(&e).is_some() => {
                        eprintln!("the run was refused: {e:#}");
                        cancellation.request(crate::tracker::REFUSED_BY);
                        None
                    }
                    Err(e) => {
                        eprintln!("the run's issues aren't taken up: {e:#}");
                        None
                    }
                }
            }
        };
        if let Some(t) = &tracking {
            for line in t.tracked.describe() {
                eprintln!("{line}");
            }
        }
        let ctx = RunContext {
            run_id: Some(run_id.clone()),
            repos,
            issues: tracking
                .as_ref()
                .map(|t| t.refs.clone())
                .unwrap_or_default(),
            issue_texts: tracking
                .as_ref()
                .map(|t| t.texts.clone())
                .unwrap_or_default(),
            recipients: self.recipients.clone(),
            work_context: self.work.clone(),
            work_log: WorkLog::with(resumed.workiq.clone()),
            resume,
            cancellation,
            pauses: self.pauses.clone(),
            retries: self.retries.clone(),
            notices: self.notices.clone(),
            retro: crate::retro::Trace::new(&self.ready),
            // It goes on from the ledger of the run it resumes (#2267).
            ledger: crate::run_ledger::Ledger::open(
                &self.profile.runs_dir(),
                &run_id,
                Some(&resumed.earlier.id),
            ),
            owner_profile: Some(self.profile.clone()),
            release: is_release(&resumed.earlier),
            ..RunContext::default()
        };
        if let Some(t) = &tracking {
            ctx.ledger.tracked(&t.tracked);
        }
        for record in self
            .carried
            .report(agent, &self.profile, &resumed.earlier, &run_id)
        {
            eprintln!("{}", record.text());
        }
        // The reused steps' issues ended with the run they ran in, unless a sign-off has one
        // done again.
        let mut ended_before: BTreeSet<String> = resumed.reused.iter().cloned().collect();
        let states = plan::run_plan_with(agent, &self.squads, &self.ready, &ctx, |step, state| {
            if ended_before.contains(step) && !state.finished() {
                ended_before.remove(step);
            }
            if let Some(t) = &tracking
                && !ended_before.contains(step)
            {
                t.update(step, state);
            }
            if let (Some(retrier), Some(automatic)) = (&self.retrier, &self.automatic)
                && let Some(step) = resumed.plan.steps.iter().find(|s| s.id == step)
            {
                let text = &resumed.earlier.plan_text;
                retrier.step_changed(text, &run_id, step, state, automatic);
            }
            on_update(step, state);
        })
        .await;
        let mut run = RunRecord::new(
            agent.name(),
            &agent.id().to_string(),
            &resumed.earlier.plan_text,
            &resumed.plan,
            &states,
            resumed.earlier.started_unix,
        );
        run.id = run_id;
        run.peer_ids = crate::runs::peer_ids(agent);
        run.workiq = ctx.work_log.records();
        resumed.mark(&mut run);
        run.automatic_resume = self.automatic;
        run.holds = Some(plan::RunHolds::of(&ctx.pauses.now()));
        let snapshot = ctx.retries.now();
        run.keep_retries(&snapshot);
        run.retries = snapshot;
        if let Some(t) = tracking {
            let known = t.tracked.problems.len();
            let tracked = plan::on_heap(|| t.finish(&run)).await;
            for problem in tracked.warnings(known) {
                eprintln!("tracker: {problem}");
            }
            run.tracked = Some(tracked);
        }
        if let Err(e) = run.save(&self.profile.runs_dir()) {
            eprintln!("could not save the run: {e:#}");
        }
        drop(going);
        ctx.ledger.finish(&run);
        plan::save_knowledge(
            &self.kb,
            &knowledge_plan(
                &plan::with_actual_labels(&resumed.plan, &ctx.work_log),
                &resumed.reused,
            ),
            &states,
            &run.id,
        );
        // Ctrl+C after the run is saved needn't wait for its retrospective or its development
        // lessons.
        tokio::select! {
            biased;
            _ = ctx.cancellation.cancelled() => {},
            _ = plan::on_heap(|| async {
                crate::retro::finish(
                    agent.local_executor(),
                    &self.profile,
                    &self.ready,
                    &ctx.retro,
                    &mut run,
                    |line| eprintln!("{line}"),
                )
                .await;
                crate::repo_lessons::finish(
                    agent.local_executor(),
                    &self.profile,
                    &self.ready,
                    &ctx.lessons,
                    &run,
                    |line| eprintln!("{line}"),
                )
                .await;
            }) => {},
        }
        Ok(run)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_runs_again_on_another_peer_or_squad_and_folder() {
        assert_eq!(
            parse_on("@fast:app").unwrap(),
            (Target::Peer("fast".into()), Some("app".into()))
        );
        assert_eq!(
            parse_on("@fast").unwrap(),
            (Target::Peer("fast".into()), None)
        );
        assert_eq!(
            parse_on("#qa:shop").unwrap(),
            (Target::Squad("qa".into()), Some("shop".into()))
        );
        for bad in [
            "fast", "@", "@fast:", "@fa st", "#qa:a/b", "@workiq", "@me", "@.x",
        ] {
            assert!(parse_on(bad).is_err(), "{bad}");
        }
    }

    /// A connected peer for the takeover test: its folder `app` is linked to acme/app and
    /// takes over pull requests if `takes`.
    fn takeover_peer(name: &str, takes: bool) -> PeerInfo {
        PeerInfo {
            name: name.into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: vec![crate::llm::Provider::Copilot],
            shares: vec![ShareInfo {
                name: "app".into(),
                access: Access::WorkspaceWrite,
                repo: Some("github.com/acme/app".into()),
                worktrees: true,
                pull_requests: true,
                pull_request_takeover: takes,
                ..Default::default()
            }],
            owner: None,
            role: None,
            agent: None,
            load: None,
            paused: false,
            can_control: false,
            control_scope: Default::default(),
            availability: Default::default(),
            machine: None,
            models: Default::default(),
            offers: Default::default(),
            refusals: Vec::new(),
        }
    }

    /// Issue #1309: a resumed pull request step that was on a squad goes on only with a
    /// member of that squad, as the squad is now: the peer that followed it if it still is
    /// one, else another member that can take it over, never another peer on the allowlist.
    /// When no member can, the boss watches it. A step pinned to a peer that is gone still
    /// goes to any peer that can take it over.
    #[test]
    fn a_resumed_squad_pull_request_step_goes_only_to_a_member_of_its_squad() {
        let key = iroh::SecretKey::generate().public();
        let pull = ContinuedPull {
            request: PullTakeover {
                pull: retry::PullRef {
                    number: 7,
                    url: "https://github.com/acme/app/pull/7".into(),
                },
                signed: crate::evidence::Evidence::new(EvidenceKind::Task, "worker", key, key, 1),
                from: "worker".into(),
                why: "worker stopped".into(),
                round: None,
                workers: Vec::new(),
            },
            repo: Some(PullRepo {
                host: "github.com".into(),
                slug: "acme/app".into(),
            }),
            on_boss: false,
        };
        let ship = |text: &str| {
            let plan = Plan::parse(text).unwrap();
            plan.steps.into_iter().find(|s| s.id == "ship").unwrap()
        };
        let on_squad = ship("make #devs:app do it\nship after make pr #devs:app");
        let pinned = ship("make @worker:app do it\nship after make pr @worker:app");
        let mut squads = SquadStore::default();
        squads.set("devs", vec!["member".into()]).unwrap();
        let outsider = takeover_peer("outsider", true);

        // Its only member can't take it over: the boss watches it, not the outsider.
        let peers = [outsider.clone(), takeover_peer("member", false)];
        assert_eq!(pull.place_for(&on_squad, &peers, &squads), PullPlace::Boss);
        // A step pinned to a peer that is gone goes to the outsider.
        assert_eq!(
            pull.place_for(&pinned, &peers, &squads),
            PullPlace::Peer("@outsider:app".into())
        );

        // A member that can take it over does, even with the peer that followed it back,
        // once that peer has left the squad.
        let peers = [
            takeover_peer("worker", true),
            outsider,
            takeover_peer("member", true),
        ];
        assert_eq!(
            pull.place_for(&on_squad, &peers, &squads),
            PullPlace::Peer("@member:app".into())
        );
        // The peer that followed it goes on with it while it is a member.
        squads
            .set("devs", vec!["member".into(), "worker".into()])
            .unwrap();
        assert_eq!(
            pull.place_for(&on_squad, &peers, &squads),
            PullPlace::Peer("@worker:app".into())
        );
    }

    /// Issue #1519: a moved pull request step hands on the signed work its task carries, to
    /// take its open pull request over where it goes: the work it opened the pull request
    /// from, or, when its task had taken that pull request over, the work of the takeover,
    /// though the peer it moves from committed none of it. It isn't handed on without the
    /// repository the step's folder there is linked to (or one known before), nor outside it,
    /// nor with work no step before it signed.
    #[test]
    fn a_moved_pull_request_step_hands_on_the_work_its_task_carries() {
        let plan = Plan::parse("make @worker:app Make it\nship after make pr @worker:app").unwrap();
        let ship = &plan.steps[1];
        let key = iroh::SecretKey::generate().public();
        let mut record = crate::evidence::Evidence::new(EvidenceKind::Task, "worker", key, key, 1);
        record.git = Some(GitCommit {
            branch: "p2p/boss/1".into(),
            base: "a".repeat(40),
            commit: Some("b".repeat(40)),
            files: vec!["README.md".into()],
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        });
        let states = BTreeMap::from([
            (
                "make".to_owned(),
                StepState::Done {
                    peer: "worker".into(),
                    output: "Made it".into(),
                    evidence: Some(record.clone()),
                    verified: true,
                    patch: None,
                    model: None,
                    note: None,
                    pull: None,
                    built_on: None,
                    repo: None,
                    handed_on_by: Vec::new(),
                },
            ),
            ("ship".to_owned(), StepState::Waiting),
        ]);
        let pull = retry::PullRef {
            number: 7,
            url: "https://github.com/acme/app/pull/7".into(),
        };
        let linked = || Some(("github.com".to_owned(), "acme/app".to_owned()));
        let ids =
            BTreeMap::from(["worker", "w2"].map(|w| (w, iroh::SecretKey::generate().public())));
        let followed = |by: &[&str]| -> Vec<String> {
            by.iter().map(|worker| ids[worker].to_string()).collect()
        };
        let moved = |from: &str,
                     repo: Option<(String, String)>,
                     asked: &PullRequestAsk,
                     before: Option<&ContinuedPull>| {
            ContinuedPull::moved(
                &plan,
                ship,
                &states,
                from,
                ids.get(from).copied(),
                pull.clone(),
                repo,
                asked,
                before,
                "moved by you".into(),
            )
        };

        // It opened the pull request on worker: the work it opened it from goes with it.
        let opened = plan::pr_ask(&plan, ship, &states, "worker").unwrap();
        let first = moved("worker", linked(), &opened, None).unwrap();
        assert_eq!(first.request.signed, record);
        assert_eq!(first.request.from, "worker");
        assert_eq!(first.request.workers, followed(&["worker"]));
        // Its task on w2 took that pull request over, and w2 committed none of its work: the
        // takeover's work goes on with it.
        assert!(plan::pr_ask(&plan, ship, &states, "w2").is_err());
        let mut taken = opened.clone();
        taken.takeover = Some(Box::new(first.request.clone()));
        let second = moved("w2", linked(), &taken, None).unwrap();
        assert_eq!(second.request.signed, record);
        assert_eq!(second.request.from, "w2");
        // What each of them signed on it still counts where it goes next.
        assert_eq!(second.request.workers, followed(&["w2", "worker"]));
        assert!(second.repository().is_ok());
        // Without the repository w2 links the step's folder to, the one known before holds.
        let known = moved("w2", None, &taken, Some(&first)).unwrap();
        assert!(known.repository().is_ok());
        assert_eq!(
            moved("w2", None, &taken, None).err().as_deref(),
            Some(
                "w2 doesn't say which repository its folder 'app' is linked to, so pull request \
                 #7 can't be shown to be in it"
            )
        );
        let elsewhere = Some(("github.com".to_owned(), "acme/other".to_owned()));
        assert_eq!(
            moved("w2", elsewhere, &taken, None).err().as_deref(),
            Some(
                "pull request #7 isn't in github.com/acme/other, the repository folder 'app' on \
                 w2 is linked to"
            )
        );
        let mut unsigned = opened;
        unsigned.commit = "c".repeat(40);
        let refused = moved("worker", linked(), &unsigned, None).unwrap_err();
        assert!(
            refused.starts_with("no step before it has a verified signed record"),
            "{refused}"
        );
    }

    /// Issue #1646: a pull request step that takes its open pull request over, resumed or
    /// moved, keeps the labels it names (`labels=`) in what it asks the peer that takes it
    /// over, so that the boss still waits for the checks they start before it merges, and
    /// that peer fixes a failed one.
    #[test]
    fn a_pull_request_step_that_takes_its_pull_request_over_keeps_its_labels() {
        let plan =
            Plan::parse("make @worker:app Make it\nship after make pr @worker:app labels=windows")
                .unwrap();
        let key = iroh::SecretKey::generate().public();
        let mut signed = crate::evidence::Evidence::new(EvidenceKind::Task, "worker", key, key, 1);
        signed.git = Some(GitCommit {
            branch: "p2p/boss/1".into(),
            base: "a".repeat(40),
            commit: Some("b".repeat(40)),
            files: vec!["README.md".into()],
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        });
        let pull = ContinuedPull {
            request: PullTakeover {
                pull: retry::PullRef {
                    number: 7,
                    url: "https://github.com/acme/app/pull/7".into(),
                },
                signed,
                from: "worker".into(),
                why: "worker stopped".into(),
                round: None,
                workers: Vec::new(),
            },
            repo: Some(PullRepo {
                host: "github.com".into(),
                slug: "acme/app".into(),
            }),
            on_boss: false,
        };
        let ask = pull
            .ask(&plan.steps[1], &takeover_peer("replacement", true))
            .unwrap();
        assert!(ask.takeover.is_some());
        assert_eq!(ask.labels, ["windows"]);
    }

    #[test]
    fn the_cli_asks_what_the_api_asks_and_each_step_goes_on_one_way() {
        let cli = Ask::of_cli(
            &["review".into()],
            &["test=@fast:app".into()],
            &[],
            &[],
            Some("mind the docs".into()),
        )
        .unwrap();
        let api: Ask = serde_json::from_value(json!({
            "steps": {
                "review": { "how": "send_back" },
                "test": { "how": "again", "on": "@fast:app" },
            },
            "note": "mind the docs",
        }))
        .unwrap();
        assert_eq!(cli, api);
        let plain: Ask =
            serde_json::from_value(json!({ "steps": { "x": { "how": "again" } } })).unwrap();
        assert_eq!(
            plain.steps["x"],
            GoOn::Again {
                on: None,
                timeout: None,
                model: None,
                effort: None,
            }
        );
        // A step's place, model and effort are one way to go on (#3830).
        let cli = Ask::of_cli(
            &[],
            &["review=@fast:app".into()],
            &["review=gpt-5.5".into(), "test=o9".into()],
            &["review=high".into()],
            None,
        )
        .unwrap();
        let api: Ask = serde_json::from_value(json!({
            "steps": {
                "review": {
                    "how": "again", "on": "@fast:app", "model": "gpt-5.5", "effort": "high",
                },
                "test": { "how": "again", "model": "o9" },
            },
        }))
        .unwrap();
        assert_eq!(cli, api);
        let refused = |send_back: &[&str], on: &[&str], model: &[&str], effort: &[&str]| {
            let given = |texts: &[&str]| -> Vec<String> {
                texts.iter().map(|text| (*text).to_owned()).collect()
            };
            let (send_back, on) = (given(send_back), given(on));
            Ask::of_cli(&send_back, &on, &given(model), &given(effort), None)
                .unwrap_err()
                .to_string()
        };
        for (why, said) in [
            (
                refused(&["review"], &["review=@fast"], &[], &[]),
                "--send-back or --on",
            ),
            (refused(&["a", "a"], &[], &[], &[]), "given twice"),
            (refused(&[], &["review"], &[], &[]), "STEP=@peer:folder"),
            (
                refused(&[], &["a=@fast", "a=@slow"], &[], &[]),
                "more than one --on",
            ),
            (
                refused(&["review"], &[], &["review=o9"], &[]),
                "--send-back or --model",
            ),
            (
                refused(&["review"], &[], &[], &["review=low"]),
                "--send-back or --effort",
            ),
            (
                refused(&[], &[], &["a=o9", "a=gpt-5.5"], &[]),
                "more than one --model",
            ),
            (refused(&[], &[], &["o9"], &[]), "STEP=MODEL"),
            (refused(&[], &[], &[], &["high"]), "STEP=EFFORT"),
        ] {
            assert!(why.contains(said), "{why}");
        }
        for bad in [
            json!({ "steps": { "review": { "how": "later" } } }),
            json!({ "stpes": {} }),
        ] {
            assert!(serde_json::from_value::<Ask>(bad.clone()).is_err(), "{bad}");
        }
        let long = Ask {
            note: Some("x".repeat(MAX_NOTE + 1)),
            ..Ask::default()
        };
        assert!(long.note().is_err());
    }

    #[test]
    fn a_run_still_going_or_being_resumed_is_not_resumed() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(still_going(dir.path(), "run-1"), None);
        let file = dir.path().join("7.json");
        std::fs::write(&file, json!({ "run_id": "run-1" }).to_string()).unwrap();
        assert_eq!(
            still_going(dir.path(), "run-1").as_deref(),
            Some("run run-1 is still going: it can be resumed once it has stopped")
        );
        std::fs::write(
            &file,
            json!({ "run_id": "run-2", "resumes": { "run": "run-1" } }).to_string(),
        )
        .unwrap();
        assert_eq!(
            still_going(dir.path(), "run-1").as_deref(),
            Some("run run-1 is being resumed by run run-2, which is still going")
        );
        assert_eq!(still_going(dir.path(), "run-3"), None);
    }

    /// For previews of plans that use no agents.
    fn no_skills() -> Skills {
        Skills::new("no-such-folder/skills")
    }

    /// A run of `text` whose steps ended as `states` says, saved as run-1 of the boss `boss`
    /// in `runs`.
    fn saved(runs: &Path, boss: &str, text: &str, states: &[(&str, StepState)]) {
        let plan = Plan::parse(text).unwrap();
        let states: BTreeMap<String, StepState> = states
            .iter()
            .map(|(step, state)| ((*step).to_owned(), state.clone()))
            .collect();
        let mut run = RunRecord::new("boss", boss, text, &plan, &states, 0);
        run.id = "run-1".into();
        run.save(runs).unwrap();
    }

    /// A stopped run, saved as run-1 of plan 1953 in `runs`, whose pull request step `ship`
    /// stopped with its member and whose sign-off `ok` didn't start, which held `holds`: the
    /// run that resumes it.
    fn held_resume(runs: &Path, holds: plan::RunHolds) -> Resumed {
        let text = "make @w:app do it\nship after make pr @w:app Ship it\nok after ship approve \
                    @me Sign it";
        let done = StepState::Done {
            peer: "w".into(),
            output: "did it".into(),
            evidence: None,
            verified: false,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let stopped = StepState::failed(Some("w".into()), "w stopped".into());
        let skipped = StepState::Skipped {
            reason: "step ship did not succeed".into(),
        };
        saved(
            runs,
            "boss-id",
            text,
            &[("make", done), ("ship", stopped), ("ok", skipped)],
        );
        let mut earlier = RunRecord::load(runs, "run-1").unwrap();
        earlier.plan = Some(1953);
        earlier.holds = Some(holds);
        earlier.save(runs).unwrap();
        prepare(runs, "run-1", "boss-id", &Ask::default()).unwrap()
    }

    /// A run that resumes a scheduled one is listed under that schedule's name too, unless it
    /// has a schedule of its own.
    #[test]
    fn a_resumed_run_keeps_the_name_of_the_schedule_that_launched_it() {
        let runs = tempfile::tempdir().unwrap();
        let mut resumed = held_resume(runs.path(), plan::RunHolds::default());
        let mut run = resumed.earlier.clone();
        run.id = "run-2".into();
        resumed.mark(&mut run);
        assert_eq!(run.schedule, None);
        resumed.earlier.schedule = Some("smoke".into());
        resumed.mark(&mut run);
        assert_eq!(run.schedule.as_deref(), Some("smoke"));
        run.schedule = Some("nightly".into());
        resumed.mark(&mut run);
        assert_eq!(run.schedule.as_deref(), Some("nightly"));
    }

    /// Issue #2454: a resumed run holds again each merge hold and step hold of the run it
    /// resumes, of the steps it reuses (here `make`) or runs again, with the same who, from
    /// where and since when; what `merge=hold` held stays released there only for steps of its
    /// plan, and its plan stays paused. A record that kept no holds carries nothing by itself
    /// (see [`plan::RunHolds::audited`] for what its audit log adds).
    #[test]
    fn a_resumed_run_carries_over_its_merge_and_step_holds_as_they_were() {
        let runs = tempfile::tempdir().unwrap();
        let merge = plan::Pause {
            by: "you".into(),
            at: 1_765_000_000,
            from: Some(crate::audit::MergeHoldFrom::WebUi),
            place: None,
        };
        let step = plan::Pause {
            by: "lead".into(),
            at: 1_765_000_100,
            from: Some(crate::audit::MergeHoldFrom::Lead),
            place: None,
        };
        let reused = plan::Pause {
            by: "you".into(),
            at: 1_765_000_050,
            from: None,
            place: None,
        };
        let paused = plan::Pause {
            by: "you".into(),
            at: 1_765_000_200,
            from: None,
            place: None,
        };
        let holds = plan::RunHolds {
            merges: BTreeMap::from([("ship".into(), merge.clone())]),
            steps: BTreeMap::from([("ok".into(), step.clone()), ("make".into(), reused.clone())]),
            planned: ["ship".to_owned(), "gone".to_owned()].into(),
            plan: Some(paused.clone()),
            owner_merges: BTreeMap::new(),
            marked_handled: Vec::new(),
            replied_reviews: Vec::new(),
        };
        let resumed = held_resume(runs.path(), holds);
        assert_eq!(resumed.runs, ["ship", "ok"]);
        assert_eq!(resumed.reused, ["make"]);
        let carried = resumed.carried_holds();
        assert_eq!(
            carried.paused.merge_holds,
            BTreeMap::from([("ship".into(), merge.clone())])
        );
        assert_eq!(
            carried.paused.steps,
            BTreeMap::from([("ok".into(), step.clone()), ("make".into(), reused.clone())])
        );
        assert_eq!(carried.paused.planned_holds, ["ship".to_owned()].into());
        // A paused plan doesn't merge either: it stays paused.
        assert_eq!(carried.paused.plan, Some(paused));
        assert_eq!(
            carried.holds,
            [
                CarriedHold {
                    kind: MergeHoldEvent::Hold,
                    step: "ship".into(),
                    pause: merge,
                    why: None,
                },
                CarriedHold {
                    kind: MergeHoldEvent::StepHold,
                    step: "make".into(),
                    pause: reused,
                    why: None,
                },
                CarriedHold {
                    kind: MergeHoldEvent::StepHold,
                    step: "ok".into(),
                    pause: step,
                    why: None,
                },
            ]
        );
        // The new run starts with them held.
        let pauses = plan::RunPauses::new(carried.paused.clone());
        assert_eq!(pauses.merge_hold("ship").unwrap().by, "you");
        assert!(pauses.holds("ok") && pauses.holds("make"));
        assert!(pauses.now().plan.is_some());

        let mut legacy = RunRecord::load(runs.path(), "run-1").unwrap();
        legacy.holds = None;
        legacy.save(runs.path()).unwrap();
        let resumed = prepare(runs.path(), "run-1", "boss-id", &Ask::default()).unwrap();
        assert_eq!(resumed.carried_holds(), CarriedHolds::default());
    }

    /// Issue #2454: when a hold can't be carried over, here a merge hold of a step the plan no
    /// longer has, each pull request step the resumed run runs holds its merge itself, as
    /// `merge=hold` does, saying why; the holds that can be carried still are.
    #[test]
    fn a_hold_that_cant_be_carried_over_holds_each_resumed_pull_request_steps_merge() {
        let runs = tempfile::tempdir().unwrap();
        let gone = plan::Pause {
            by: "you".into(),
            at: 1_765_000_000,
            from: None,
            place: None,
        };
        let step = plan::Pause {
            by: "you".into(),
            at: 1_765_000_100,
            from: None,
            place: None,
        };
        let holds = plan::RunHolds {
            merges: BTreeMap::from([("gone".into(), gone)]),
            steps: BTreeMap::from([("ok".into(), step.clone())]),
            planned: Default::default(),
            plan: None,
            owner_merges: BTreeMap::new(),
            marked_handled: Vec::new(),
            replied_reviews: Vec::new(),
        };
        let carried = held_resume(runs.path(), holds).carried_holds();
        let why = "step gone's merge hold (the plan has no step gone) couldn't be carried over \
                   from run run-1";
        let held = &carried.paused.merge_holds["ship"];
        assert_eq!(held.by, format!("you (resume: {why})"));
        assert!(held.at > 0);
        assert_eq!(carried.paused.merge_holds.len(), 1, "{carried:?}");
        assert_eq!(carried.paused.steps, BTreeMap::from([("ok".into(), step)]));
        let fallback = carried.holds.iter().find(|h| h.step == "ship").unwrap();
        assert_eq!(fallback.kind, MergeHoldEvent::Hold);
        assert_eq!(fallback.why.as_deref(), Some(why));
        let pauses = plan::RunPauses::new(carried.paused);
        assert!(pauses.merge_hold("ship").is_some());
        assert!(
            pauses.release_merge("ship"),
            "a person releases it as any other"
        );
    }

    /// Issue #2454: a resume without the web UI (`proofkin runs resume`, or an automatic one
    /// on an agent without it) refuses to carry over a hold only the web UI releases: a merge
    /// hold someone took, a step hold or the plan's pause, each said. `merge=hold`'s own
    /// merge hold, which such a run takes too, doesn't stop it, and neither does nothing held.
    #[test]
    fn a_resume_without_the_web_ui_says_the_holds_only_it_releases() {
        let pause = |by: &str| plan::Pause {
            by: by.into(),
            at: 1_765_000_000,
            from: None,
            place: None,
        };
        let runs = tempfile::tempdir().unwrap();
        let planned = plan::RunHolds {
            merges: BTreeMap::from([("ship".into(), pause("you (merge=hold)"))]),
            planned: ["ship".to_owned()].into(),
            ..Default::default()
        };
        assert_eq!(
            held_resume(runs.path(), planned)
                .carried_holds()
                .needs_web_ui(),
            None
        );
        let runs = tempfile::tempdir().unwrap();
        let none = held_resume(runs.path(), plan::RunHolds::default());
        assert_eq!(none.carried_holds().needs_web_ui(), None);
        let runs = tempfile::tempdir().unwrap();
        let held = plan::RunHolds {
            merges: BTreeMap::from([("ship".into(), pause("you"))]),
            steps: BTreeMap::from([("ok".into(), pause("lead"))]),
            plan: Some(pause("you")),
            ..Default::default()
        };
        assert_eq!(
            held_resume(runs.path(), held)
                .carried_holds()
                .needs_web_ui(),
            Some(
                "step ship's merge (held by you), step ok (held by lead), the plan (paused by \
                 you)"
                    .into()
            )
        );
    }

    /// Issue #4569: a run a step's own answer failed isn't resumed on its own, not even for the
    /// step beside it that its machine stopped. Its owner still resumes it by hand.
    #[test]
    fn a_run_a_steps_answer_failed_is_resumed_only_by_its_owner() {
        let runs = tempfile::tempdir().unwrap();
        let text = "a @w:app one\nb @w:app two\nc after a,b @w:app three";
        let state = |state: Value| -> StepState { serde_json::from_value(state).unwrap() };
        let stopped = state(json!({
            "status": "failed", "peer": "w", "error": "w went away",
            "machine_stop": "w went away",
        }));
        let not_done = state(json!({
            "status": "failed", "peer": "w", "error": "Not done: no access",
            "judged": "NOT DONE: no access",
        }));
        let skipped = StepState::Skipped {
            reason: "step a did not succeed".into(),
        };
        let resumes = |a: &StepState, b: &StepState| {
            let ended = [("a", a.clone()), ("b", b.clone()), ("c", skipped.clone())];
            saved(runs.path(), "boss-id", text, &ended);
            let run = RunRecord::load(runs.path(), "run-1").unwrap();
            automatic::pending_of(&run).is_some()
        };
        assert!(resumes(&stopped, &stopped));
        assert!(!resumes(&not_done, &not_done));
        assert!(!resumes(&stopped, &not_done));
        let resumed = prepare(runs.path(), "run-1", "boss-id", &Ask::default()).unwrap();
        assert_eq!(resumed.runs, ["a", "b", "c"]);
    }

    #[test]
    fn what_cant_be_resumed_is_refused_saying_why() {
        let runs = tempfile::tempdir().unwrap();
        let text = "a @w:app one\nb after a @w:app two\nok after b approve @me Sign it";
        let done = StepState::Done {
            peer: "w".into(),
            output: "did one".into(),
            evidence: None,
            verified: false,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let failed = StepState::failed(Some("w".into()), "broke".into());
        let skipped = StepState::Skipped {
            reason: "step b did not succeed".into(),
        };
        saved(
            runs.path(),
            "boss-id",
            text,
            &[("a", done.clone()), ("b", failed), ("ok", skipped)],
        );
        let refused = |boss: &str, ask: Value| {
            let ask: Ask = serde_json::from_value(ask).unwrap();
            format!(
                "{:#}",
                prepare(runs.path(), "run-1", boss, &ask).unwrap_err()
            )
        };
        assert_eq!(
            refused("other", json!({})),
            "run run-1 is another agent's: only the agent that ran it resumes it"
        );
        assert_eq!(
            refused("boss-id", json!({ "steps": { "zz": { "how": "again" } } })),
            "run run-1 has no step zz"
        );
        assert!(
            refused("boss-id", json!({ "steps": { "a": { "how": "again" } } }))
                .starts_with("step a of run run-1 is done")
        );
        assert!(
            refused(
                "boss-id",
                json!({ "steps": { "ok": { "how": "send_back" } } })
            )
            .starts_with("step ok of run run-1 didn't fail")
        );
        assert!(
            refused(
                "boss-id",
                json!({ "steps": { "ok": { "how": "again", "on": "@w" } } })
            )
            .starts_with("step ok runs where the plan puts it")
        );
        // Step a made no work it signed for: there is nothing to send back.
        assert_eq!(
            refused(
                "boss-id",
                json!({ "steps": { "b": { "how": "send_back" } } })
            ),
            "step b can't send its work back: no model step before it made any work (run it again instead)"
        );

        // By default, what didn't finish runs; what did is reused as it ended.
        let resumed = prepare(runs.path(), "run-1", "boss-id", &Ask::default()).unwrap();
        assert_eq!(resumed.reused, ["a"]);
        assert_eq!(resumed.runs, ["b", "ok"]);
        assert_eq!(resumed.finished["a"], done);
        assert_eq!(resumed.send_back["b"], Vec::<String>::new());
        let moved = prepare(
            runs.path(),
            "run-1",
            "boss-id",
            &Ask::of_cli(&[], &["b=@fast".into()], &[], &[], None).unwrap(),
        )
        .unwrap();
        assert_eq!(moved.moved["b"], "@fast:app");
        assert_eq!(moved.plan.steps[1].target, Target::Peer("fast".into()));

        saved(runs.path(), "boss-id", "a @w:app one", &[("a", done)]);
        assert_eq!(
            refused("boss-id", json!({})),
            "every step of run run-1 is done: there is nothing to resume"
        );
    }

    #[test]
    fn send_back_restarts_a_model_step_that_left_no_work_with_the_note() {
        for later in [
            "review after impl @w:app apply=impl check it",
            "review after impl pr @w:app",
        ] {
            let runs = tempfile::tempdir().unwrap();
            let text = ["impl @w:app make it", later].join("\n");
            let done = StepState::Done {
                peer: "w".into(),
                output: "No changes committed".into(),
                evidence: None,
                verified: false,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            };
            // Older runs marked the model step done even though the boss had no work to send.
            let failed = StepState::failed(None, "step impl left no work to use".into());
            saved(
                runs.path(),
                "boss-id",
                &text,
                &[("impl", done), ("review", failed)],
            );
            let note = Some("keep the API".into());
            let ask = Ask::of_cli(&["review".into()], &[], &[], &[], note).unwrap();
            let resumed = prepare(runs.path(), "run-1", "boss-id", &ask).unwrap();
            assert_eq!(resumed.runs, ["impl", "review"]);
            assert!(resumed.reused.is_empty());
            assert_eq!(resumed.send_back["review"], ["impl"]);
            let start = resumed.resume();
            let redo = &start.redo["impl"];
            assert_eq!(redo.note, "keep the API");
            assert_eq!(redo.patch, None);
            assert_eq!(redo.found[0].result, "step impl left no work to use");
        }
    }

    #[test]
    fn send_back_from_a_step_skipped_after_an_empty_attempt_runs_both_with_the_note() {
        let runs = tempfile::tempdir().unwrap();
        let text = "impl @w:app make it
review after impl @w:app apply=impl check it";
        let reason = "the model changed nothing, and step review builds on this step's work";
        let skipped = StepState::Skipped {
            reason: "step impl did not succeed".into(),
        };
        for error in [
            reason.to_owned(),
            format!("I couldn't run cargo.\n\n{reason}"),
        ] {
            let failed = StepState::failed(Some("w".into()), error);
            saved(
                runs.path(),
                "boss-id",
                text,
                &[("impl", failed), ("review", skipped.clone())],
            );
            let plain = prepare(runs.path(), "run-1", "boss-id", &Ask::default()).unwrap();
            assert_eq!(plain.runs, ["impl", "review"]);
            assert!(plain.redo.is_empty());

            let note = Some("leave a patch".into());
            let ask = Ask::of_cli(&["review".into()], &[], &[], &[], note).unwrap();
            let resumed = prepare(runs.path(), "run-1", "boss-id", &ask).unwrap();
            assert_eq!(resumed.runs, ["impl", "review"]);
            assert!(resumed.reused.is_empty());
            let start = resumed.resume();
            assert_eq!(start.redo["impl"].note, "leave a patch");
            assert_eq!(start.redo["impl"].patch, None);
        }
    }

    /// Issue #2309: a failed fan-in sends its work back to each step it applies that made work,
    /// in plan order; when one of them left no work to apply, to that one, which it needs.
    #[test]
    fn a_failed_fan_in_sends_its_work_back_to_the_steps_it_applies() {
        let key = iroh::SecretKey::generate().public();
        let made = |id: &str| {
            let mut evidence = crate::evidence::Evidence::new(EvidenceKind::Task, "w", key, key, 1);
            evidence.git = Some(GitCommit {
                branch: format!("p2p/boss/{id}"),
                base: "base".into(),
                commit: Some(format!("c-{id}")),
                files: vec![format!("{id}.rs")],
                patch_sha256: None,
                merged: None,
                left_out: Vec::new(),
            });
            let state = StepState::Done {
                peer: "w".into(),
                output: format!("made {id}"),
                evidence: Some(evidence),
                verified: true,
                patch: Some(format!("the work of {id}")),
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            };
            (id.to_owned(), state)
        };
        let plan = Plan::parse(
            "core @w:app Write it\n\
             docs @w:app Document it\n\
             join after core,docs @w:app apply=docs,core Join them",
        )
        .unwrap();
        let join = &plan.steps[2];
        let failed = StepState::failed(Some("w".into()), "the tests fail".into());
        let states = BTreeMap::from([made("core"), made("docs"), ("join".into(), failed)]);
        assert_eq!(send_back_to(&plan, join, &states), ["core", "docs"]);
        let empty = StepState::Done {
            peer: "w".into(),
            output: "made nothing".into(),
            evidence: None,
            verified: false,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let missing = StepState::failed(None, "step docs left no patch to apply".into());
        let states = BTreeMap::from([
            made("core"),
            ("docs".into(), empty),
            ("join".into(), missing),
        ]);
        assert_eq!(send_back_to(&plan, join, &states), ["docs"]);
    }

    /// Of the places a failed step that checks a reused step's work (`apply=`) can run again
    /// on, those on peers other than the one that made that work come first.
    #[test]
    fn a_step_that_checks_work_lists_the_other_peers_first_to_run_again_on() {
        let runs = tempfile::tempdir().unwrap();
        let text = "impl #any:app make it\nreview after impl #any:app apply=impl check it";
        let made = StepState::Done {
            peer: "w2".into(),
            output: "made it".into(),
            evidence: None,
            verified: false,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let failed = StepState::failed(Some("w3".into()), "broke".into());
        saved(
            runs.path(),
            "boss-id",
            text,
            &[("impl", made), ("review", failed)],
        );
        let resumed = prepare(runs.path(), "run-1", "boss-id", &Ask::default()).unwrap();
        let app = crate::shares::ShareInfo {
            name: "app".into(),
            ..Default::default()
        };
        let peer = |name: &str| PeerInfo {
            name: name.into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: Vec::new(),
            shares: vec![app.clone()],
            owner: None,
            role: None,
            agent: None,
            load: None,
            paused: false,
            can_control: false,
            control_scope: Default::default(),
            availability: Default::default(),
            machine: None,
            models: Default::default(),
            offers: Default::default(),
            refusals: Vec::new(),
        };
        let peers = [peer("w1"), peer("w2"), peer("w3"), peer("w4")];
        let squads = SquadStore::default();
        let check = |plan: &Plan| {
            if place_of(&plan.steps[1]) != "@w4:app" {
                return Vec::new();
            }
            vec![Problem {
                step: Some("review".into()),
                claim: None,
                code: None,
                error: true,
                info: false,
                message: "w4 lacks the required check".into(),
                details: Vec::new(),
                fixes: Vec::new(),
            }]
        };
        let checked = std::cell::RefCell::new(Vec::new());
        let preview = resumed.preview(&peers, &squads, None, &no_skills(), |plan| {
            checked.borrow_mut().push(place_of(&plan.steps[1]));
            check(plan)
        });
        assert_eq!(
            checked.into_inner(),
            ["#any:app", "@w1:app", "@w3:app", "@w4:app", "@w2:app"]
        );
        // The first choice can't finish until a later choice is being checked.
        let (send, receive) = std::sync::mpsc::channel();
        let receive = std::sync::Mutex::new(receive);
        let overlapping = |plan: &Plan, _: Option<(&str, &str)>| {
            match place_of(&plan.steps[1]).as_str() {
                "@w1:app" => receive
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .expect("placement checks overlap"),
                "@w3:app" => send.send(()).unwrap(),
                _ => {}
            }
            check(plan)
        };
        let placements = resumed
            .placements(None, &peers, &squads, overlapping, || false)
            .unwrap();
        assert_eq!(placements[0].0.id, "review");
        assert_eq!(json!(placements[0].1), preview["failed"][0]["places"]);
        assert_eq!(
            preview["failed"][0]["places"],
            json!(["@w1:app", "@w3:app", "@w2:app"]),
            "w2 made impl's work: {preview}"
        );

        // Abandoned at the first of 40 moves, each worker finishes at most the one it has.
        let many: Vec<_> = (0..40).map(|n| peer(&format!("p{n}"))).collect();
        let moves = std::sync::atomic::AtomicUsize::new(0);
        let count = |_: &Plan, placement: Option<(&str, &str)>| {
            if placement.is_some() {
                moves.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            Vec::new()
        };
        let checked = || moves.load(std::sync::atomic::Ordering::SeqCst);
        let abandoned = resumed.placements(None, &many, &squads, count, || checked() > 0);
        assert!(abandoned.is_none(), "unchecked places aren't offered");
        assert!((1..=16).contains(&checked()), "{} moves checked", checked());
    }

    /// Issue #1629: resuming a step its timeout cancelled with `{"how":"again","timeout":"2h"}`
    /// runs it with two hours: the plan that runs gives it them, a restart keeps them, and so
    /// does a later resume of its run. The Resume… dialog learns it timed out, how long it ran
    /// and had waited, and its timeout. A timeout the plan's `timeout=` refuses is refused.
    #[test]
    fn a_step_its_timeout_cancelled_runs_again_with_the_timeout_its_resume_gives() {
        let runs = tempfile::tempdir().unwrap();
        let text = "docs @w:app timeout=1h Write the docs\nship after docs @w:app Ship them";
        let timed_out = TimedOut {
            timeout: 3600,
            ran: Some(3600),
            waited: Some(2640),
        };
        let failed = StepState::failed(Some("w".into()), timed_out.to_string());
        let skipped = StepState::Skipped {
            reason: "step docs did not succeed".into(),
        };
        let ended = [("docs", failed), ("ship", skipped)];
        saved(runs.path(), "boss-id", text, &ended);
        let plain = prepare(runs.path(), "run-1", "boss-id", &Ask::default()).unwrap();
        let preview = plain.preview_summary(None, &no_skills());
        let docs = &preview["failed"][0];
        assert_eq!(docs["step"], "docs");
        assert_eq!(docs["timeout_secs"], 3600);
        assert_eq!(
            docs["timed_out"],
            json!({ "ran_secs": 3600, "waited_secs": 2640 })
        );

        let ask: Ask = serde_json::from_value(json!({
            "steps": { "docs": { "how": "again", "timeout": "2h" } },
        }))
        .unwrap();
        let resumed = prepare(runs.path(), "run-1", "boss-id", &ask).unwrap();
        assert_eq!(resumed.runs, ["docs", "ship"]);
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = crate::skills::Skills::new(dir.path().join("skills"));
        let ready = resumed.plan.prepare(&kb, &skills).unwrap();
        let timeouts: Vec<Option<u64>> = ready.steps.iter().map(|s| s.timeout).collect();
        assert_eq!(timeouts, [Some(7200), None]);
        let kept = resumed.resuming();
        assert_eq!(kept.timeouts, BTreeMap::from([("docs".to_owned(), 7200)]));
        let mut restarted = Plan::parse(text).unwrap();
        set_timeouts(&mut restarted, &kept.timeouts);
        assert_eq!(restarted.steps[0].timeout, Some(7200));

        // Its own run, resumed in turn, keeps the timeout it ran with.
        let states: BTreeMap<String, StepState> = ended
            .iter()
            .map(|(step, state)| ((*step).to_owned(), state.clone()))
            .collect();
        let mut again = RunRecord::new("boss", "boss-id", text, &resumed.plan, &states, 0);
        again.id = "run-2".into();
        again.save(runs.path()).unwrap();
        let next = prepare(runs.path(), "run-2", "boss-id", &Ask::default()).unwrap();
        assert_eq!(next.plan.steps[0].timeout, Some(7200));

        for (timeout, said) in [("2w", "timeout= needs a unit"), ("8d", "at most 7 days")] {
            let ask: Ask = serde_json::from_value(json!({
                "steps": { "docs": { "how": "again", "timeout": timeout } },
            }))
            .unwrap();
            let refused = prepare(runs.path(), "run-1", "boss-id", &ask).unwrap_err();
            let refused = format!("{refused:#}");
            assert!(
                refused.starts_with("step docs: ") && refused.contains(said),
                "{refused}"
            );
        }
    }

    /// Issue #3830: a run resumed with its fan-in on the plan's code model and moved to its
    /// squad keeps both when the boss restarts during it, and when its own run is resumed in
    /// turn, whose automatic resume leaves it there. The plan's `model:` counts as the model
    /// of the steps the fan-in applies.
    #[test]
    fn a_fan_in_moved_to_the_code_model_keeps_it_after_a_restart_and_in_the_next_resume() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let runs = profile.runs_dir();
        let text = "model: big\none #devs:app Write one\ntwo #devs:app Write two\n\
                    join after one,two @w:app apply=one,two model=light timeout=15m Join them";
        let done = StepState::Done {
            peer: "w".into(),
            output: "did it".into(),
            evidence: None,
            verified: false,
            patch: Some("diff --git a/a.md b/a.md".into()),
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let timed_out = TimedOut {
            timeout: 900,
            ran: Some(900),
            waited: None,
        };
        let late = StepState::failed(Some("w".into()), timed_out.to_string());
        let ended = [("one", done.clone()), ("two", done), ("join", late)];
        saved(&runs, "boss-id", text, &ended);
        let ask = Ask::default();
        let mut resumed = prepare(&runs, "run-1", "boss-id", &ask).unwrap();
        let mut squads = SquadStore::default();
        squads.set("devs", vec!["w".into()]).unwrap();
        let mut plan = resumed.plan.clone();
        let (peers, recipients) = ([takeover_peer("w", false)], Recipients::default());
        let (kb, skills) = (profile.knowledge(), profile.skills());
        let escalated = resumed.escalations(&profile).unwrap().unwrap().apply(
            &mut plan,
            &peers,
            &squads,
            &recipients,
            |plan| plan::preflight(plan, &peers, &squads, &kb, &skills, &recipients),
        );
        assert_eq!(
            escalated["join"].line("join"),
            "join ran out of time on light; trying again on big"
        );
        resumed.run_instead(plan).unwrap();

        let kept: Resuming =
            serde_json::from_value(serde_json::to_value(resumed.resuming()).unwrap()).unwrap();
        let mut restarted = Plan::parse(text).unwrap();
        set_models(&mut restarted, &kept.models);
        assert_eq!(restarted.steps[2].model.as_deref(), Some("big"));
        assert_eq!(kept.moved["join"], "#devs:app");

        let states: BTreeMap<String, StepState> = ended
            .iter()
            .map(|(step, state)| ((*step).to_owned(), state.clone()))
            .collect();
        let mut again = RunRecord::new("boss", "boss-id", text, &resumed.plan, &states, 0);
        again.id = "run-2".into();
        again.automatic_resume = Some(Automatic {
            try_number: 1,
            message: "join timed out".into(),
            avoid: BTreeMap::new(),
            escalated,
        });
        again.save(&runs).unwrap();
        let next = prepare(&runs, "run-2", "boss-id", &ask).unwrap();
        assert_eq!(next.plan.steps[2].model.as_deref(), Some("big"));
        assert_eq!(next.plan.steps[2].target, Target::Squad("devs".into()));
        assert!(next.escalations(&profile).unwrap().is_none());
    }

    /// Issue #3830: a fan-in whose resume gave it a model or an effort keeps it when it runs
    /// out of time again: the automatic resume doesn't move it to the plan's code model.
    #[test]
    fn a_late_fan_in_keeps_the_model_or_effort_its_owner_gave_it() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let runs = profile.runs_dir();
        let text = "one @w:app model=big Write one\ntwo @w:app model=big Write two\n\
                    join after one,two @w:app apply=one,two model=light Join them";
        let timed_out = TimedOut {
            timeout: 900,
            ran: Some(900),
            waited: None,
        };
        let late = StepState::failed(Some("w".into()), timed_out.to_string());
        saved(&runs, "boss-id", text, &[("join", late.clone())]);
        let plain = prepare(&runs, "run-1", "boss-id", &Ask::default()).unwrap();
        assert!(plain.escalations(&profile).unwrap().is_some());

        let states = BTreeMap::from([("join".to_owned(), late)]);
        for (setting, value, ran_on) in [
            ("model", "own", (Some("own"), None)),
            ("effort", "high", (Some("light"), Some("high"))),
        ] {
            let mut go_on = json!({ "how": "again" });
            go_on[setting] = json!(value);
            let ask = serde_json::from_value(json!({ "steps": { "join": go_on } })).unwrap();
            let resumed = prepare(&runs, "run-1", "boss-id", &ask).unwrap();
            let mut again = RunRecord::new("boss", "boss-id", text, &resumed.plan, &states, 0);
            again.id = "run-2".into();
            again.save(&runs).unwrap();
            let next = prepare(&runs, "run-2", "boss-id", &Ask::default()).unwrap();
            assert!(next.escalations(&profile).unwrap().is_none());
            let join = &next.plan.steps[2];
            assert_eq!((join.model.as_deref(), join.effort.as_deref()), ran_on);
        }
    }

    /// Issue #3830: a failed step runs again on the model and at the effort its resume gives,
    /// over the plan's own; the other steps keep theirs. A restart keeps them, and so does a
    /// later resume of its run, which may change one of the two. A name that is no model or
    /// effort, and a step that runs no model, are refused, naming the step.
    #[test]
    fn a_failed_step_runs_again_on_the_model_and_effort_its_resume_gives() {
        let runs = tempfile::tempdir().unwrap();
        let text = "model: gpt-5.5\neffort: low\nreview @w:app effort=medium Review it\n\
                    docs after review @w:app Write the docs\nok after docs approve @me Fine?";
        let failed = StepState::failed(Some("w".into()), "it gave up".into());
        let skipped = StepState::Skipped {
            reason: "step review did not succeed".into(),
        };
        let ended = [
            ("review", failed),
            ("docs", skipped.clone()),
            ("ok", skipped),
        ];
        saved(runs.path(), "boss-id", text, &ended);
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = crate::skills::Skills::new(dir.path().join("skills"));
        let settings = |plan: &Plan| -> Vec<String> {
            let ready = plan.prepare(&kb, &skills).unwrap();
            let of = |step: &Step| {
                let or_none = |given: &Option<String>| given.clone().unwrap_or("none".into());
                format!("{} {}", or_none(&step.model), or_none(&step.effort))
            };
            ready.steps.iter().map(of).collect()
        };
        let asked = |step: &str, given: &[(&str, &str)]| -> Ask {
            let mut go_on = json!({ "how": "again" });
            for (setting, value) in given {
                go_on[*setting] = json!(value);
            }
            serde_json::from_value(json!({ "steps": { step: go_on } })).unwrap()
        };

        let ask = asked(
            "review",
            &[("model", "claude-opus-5.5"), ("effort", "High")],
        );
        let resumed = prepare(runs.path(), "run-1", "boss-id", &ask).unwrap();
        let chosen = ["claude-opus-5.5 high", "gpt-5.5 low", "none none"];
        assert_eq!(settings(&resumed.plan), chosen);
        let kept = serde_json::to_value(resumed.resuming()).unwrap();
        let kept: Resuming = serde_json::from_value(kept).unwrap();
        let mut restarted = Plan::parse(text).unwrap();
        set_models(&mut restarted, &kept.models);
        assert_eq!(settings(&restarted), chosen);

        // Its own run, resumed in turn, keeps both, but for the one that resume changes.
        let states: BTreeMap<String, StepState> = ended
            .iter()
            .map(|(step, state)| ((*step).to_owned(), state.clone()))
            .collect();
        let mut again = RunRecord::new("boss", "boss-id", text, &resumed.plan, &states, 0);
        again.id = "run-2".into();
        again.save(runs.path()).unwrap();
        let next = prepare(runs.path(), "run-2", "boss-id", &Ask::default()).unwrap();
        assert_eq!(settings(&next.plan), chosen);
        assert_eq!(next.resuming().models, kept.models);
        // The Resume… dialog learns what it ran with: its own, or else the plan's.
        let ran_with = |id: &str| -> Value {
            let resumed = prepare(runs.path(), id, "boss-id", &Ask::default()).unwrap();
            let preview = resumed.preview_summary(None, &skills);
            let review = &preview["failed"][0];
            assert_eq!(review["takes_model"], true);
            json!([review["model"], review["effort"]])
        };
        assert_eq!(ran_with("run-1"), json!(["gpt-5.5", "medium"]));
        assert_eq!(ran_with("run-2"), json!(["claude-opus-5.5", "high"]));
        let ask = asked("review", &[("effort", "max")]);
        let next = prepare(runs.path(), "run-2", "boss-id", &ask).unwrap();
        assert_eq!(settings(&next.plan)[0], "claude-opus-5.5 max");

        for (step, setting, value, said) in [
            ("review", "model", "no model", "isn't a model name"),
            ("review", "model", "", "isn't a model name"),
            ("review", "effort", "huge", "isn't a reasoning effort"),
            ("ok", "model", "gpt-5.5", "takes no model="),
            ("ok", "effort", "low", "takes no effort="),
        ] {
            let ask = asked(step, &[(setting, value)]);
            let refused = prepare(runs.path(), "run-1", "boss-id", &ask).unwrap_err();
            let refused = format!("{refused:#}");
            assert!(
                refused.starts_with(&format!("step {step}: ")) && refused.contains(said),
                "{refused}"
            );
        }
    }

    /// Issue #3830: the Resume… dialog learns the model a failed step runs on when its resume
    /// names none, as [`Plan::prepare`] resolves it: its own, else the plan's, else that of the
    /// agent it acts as; null, its peer's default, when none names one or its agent is gone.
    /// A model its resume names, such as that default, runs instead of its agent's.
    #[test]
    fn a_resume_preview_names_the_model_of_the_agent_a_failed_step_acts_as() {
        let dir = tempfile::tempdir().unwrap();
        let runs = dir.path().join("runs");
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let agent = "---\ndescription: Checks work\nmodel: big\n---\nCheck it.";
        skills.add_agent("checker", agent).unwrap();
        let failed = StepState::failed(Some("w".into()), "it gave up".into());
        let ended = ["agents", "own", "none"].map(|step| (step, failed.clone()));
        let steps = "agents @w:app agent=checker Check it\n\
                     own @w:app agent=checker model=mine Check it\nnone @w:app Check it";
        for (plans, expected) in [
            ("", [json!("big"), json!("mine"), Value::Null]),
            (
                "model: plans\n",
                ["plans", "mine", "plans"].map(Value::from),
            ),
        ] {
            saved(&runs, "boss-id", &format!("{plans}{steps}"), &ended);
            let resumed = prepare(&runs, "run-1", "boss-id", &Ask::default()).unwrap();
            let preview = resumed.preview_summary(None, &skills);
            let shown = [0, 1, 2].map(|n| preview["failed"][n]["model"].clone());
            assert_eq!(shown, expected);
            let ready = resumed.plan.prepare(&kb, &skills).unwrap();
            let run_on: Vec<Value> = ready.steps.iter().map(|s| json!(s.model)).collect();
            assert_eq!(run_on, expected, "what it runs on");
        }

        saved(&runs, "boss-id", steps, &ended);
        let ask = json!({ "steps": { "agents": { "how": "again", "model": "light" } } });
        let ask: Ask = serde_json::from_value(ask).unwrap();
        let resumed = prepare(&runs, "run-1", "boss-id", &ask).unwrap();
        let ready = resumed.plan.prepare(&kb, &skills).unwrap();
        assert_eq!(ready.steps[0].model.as_deref(), Some("light"));

        let resumed = prepare(&runs, "run-1", "boss-id", &Ask::default()).unwrap();
        let preview = resumed.preview_summary(None, &no_skills());
        assert_eq!(preview["failed"][0]["model"], Value::Null);
    }

    /// Issue #2535: a step its owner cancelled, and one that failed for another reason than its
    /// timeout, each run again with the timeout their resume gives. The Resume… dialog learns
    /// each one's timeout as it ran, that it takes one, and what it took the last time it ran,
    /// from the run's ledger: its member, its time there, its model's and its checks' time and
    /// its attempts (of its latest placement, not an earlier one); none where it has none.
    #[test]
    fn a_cancelled_step_and_a_failed_step_run_again_with_the_timeout_their_resume_gives() {
        use crate::run_ledger::{Attempt, Execution, Split, StepLedger};
        let runs = tempfile::tempdir().unwrap();
        let text = "fix @w:app timeout=150m Fix it\ndocs @w:app timeout=30m Write the docs";
        let cancelled = StepState::Cancelled {
            peer: Some("w".into()),
            by: "you".into(),
            why: None,
        };
        let failed = StepState::failed(Some("w".into()), "the tests fail".into());
        saved(
            runs.path(),
            "boss-id",
            text,
            &[("fix", cancelled), ("docs", failed)],
        );
        let placed = |member: &str, split: Split, attempts: u32| Execution {
            member: member.into(),
            split,
            attempts: (1..=attempts)
                .map(|n| Attempt {
                    n,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let earlier = Split {
            wall_ms: 60_000,
            model_ms: 60_000,
            ..Default::default()
        };
        let latest = Split {
            wall_ms: 8_400_200,
            model_ms: 6_000_000,
            checks_ms: 2_399_600,
            other_ms: 600,
            ..Default::default()
        };
        let mut ledger = RunLedger::default();
        ledger.steps.insert(
            "fix".into(),
            StepLedger {
                executions: vec![placed("w0", earlier, 1), placed("w", latest, 2)],
                ..Default::default()
            },
        );
        let plain = prepare(runs.path(), "run-1", "boss-id", &Ask::default()).unwrap();
        let preview = plain.preview_summary(Some(&ledger), &no_skills());
        let (fix, docs) = (&preview["failed"][0], &preview["failed"][1]);
        assert_eq!(
            (&fix["step"], &fix["cancelled"], &fix["timeout_secs"]),
            (&json!("fix"), &json!(true), &json!(9000))
        );
        assert_eq!(fix["takes_timeout"], true);
        assert_eq!(fix["timed_out"], Value::Null);
        assert_eq!(
            fix["last_run"],
            json!({
                "member": "w", "took_secs": 8400, "model_secs": 6000, "checks_secs": 2400,
                "attempts": 2,
            })
        );
        assert_eq!(
            (&docs["step"], &docs["cancelled"], &docs["timeout_secs"]),
            (&json!("docs"), &json!(false), &json!(1800))
        );
        assert_eq!(docs["takes_timeout"], true);
        assert_eq!(docs["last_run"], Value::Null);

        let ask: Ask = serde_json::from_value(json!({
            "steps": {
                "fix": { "how": "again", "timeout": "4h" },
                "docs": { "how": "again", "timeout": "1h" },
            },
        }))
        .unwrap();
        let resumed = prepare(runs.path(), "run-1", "boss-id", &ask).unwrap();
        assert_eq!(resumed.runs, ["fix", "docs"]);
        let timeouts: Vec<Option<u64>> = resumed.plan.steps.iter().map(|s| s.timeout).collect();
        assert_eq!(timeouts, [Some(14_400), Some(3600)]);
        assert_eq!(
            resumed.resuming().timeouts,
            BTreeMap::from([("docs".to_owned(), 3600), ("fix".to_owned(), 14_400)])
        );
    }

    /// Issue #2176: a resumed pull request step whose branch a reused step committed, and whose
    /// run kept a patch of that work, ships from it on another member while the member holding
    /// the branch is away, as the run resuming it and its restarts know; without the patch, it
    /// ships only from that member.
    #[test]
    fn a_resumed_pull_request_step_ships_from_the_kept_work_of_the_step_that_made_its_branch() {
        let (worker, boss) = (
            iroh::SecretKey::generate(),
            iroh::SecretKey::generate().public(),
        );
        let text = "review @worker:app Review it\nship after review pr #devboxes:app";
        let patch = "diff --git a/parser.rs b/parser.rs\n";
        let reviewed = |patch: Option<&str>| {
            let mut evidence = crate::evidence::Evidence::new(
                EvidenceKind::Task,
                "worker",
                worker.public(),
                boss,
                1,
            );
            evidence.git = Some(GitCommit {
                branch: "p2p/boss/1-1".into(),
                base: "base".into(),
                commit: Some("c1".into()),
                files: vec!["parser.rs".into()],
                patch_sha256: patch.map(|patch| crate::evidence::sha256_hex(patch.as_bytes())),
                merged: None,
                left_out: Vec::new(),
            });
            StepState::Done {
                peer: "worker".into(),
                output: "reviewed".into(),
                evidence: Some(evidence.sign("reviewed", &worker)),
                verified: true,
                patch: patch.map(Into::into),
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            }
        };
        let failed = StepState::failed(None, "worker holds the branch from step review".into());
        let kept = |review: StepState| {
            let runs = tempfile::tempdir().unwrap();
            let ended = [("review", review), ("ship", failed.clone())];
            saved(runs.path(), &boss.to_string(), text, &ended);
            let resumed = prepare(runs.path(), "run-1", &boss.to_string(), &Ask::default());
            let resumed = resumed.unwrap();
            assert_eq!(resumed.runs, ["ship"]);
            assert_eq!(resumed.resuming().kept_branches, resumed.kept_branches);
            resumed.resume().kept_branches
        };
        assert_eq!(
            kept(reviewed(Some(patch))),
            BTreeSet::from(["ship".to_owned()])
        );
        assert!(kept(reviewed(None)).is_empty());
    }

    /// Issue #2480: a step a resumed run's failed step sends its work back to is done again
    /// from that work, and keeps what the work started from as the stopped run kept it, after
    /// the resuming run restarts too.
    #[test]
    fn a_step_sent_back_keeps_what_its_earlier_work_was_built_on() {
        let (worker, boss) = (
            iroh::SecretKey::generate(),
            iroh::SecretKey::generate().public(),
        );
        let text = "core @worker:app Write it\n\
                    docs after core @worker:app apply=core Document it\n\
                    check after docs @worker:app apply=docs Check it";
        let made = |id: &str, task: u64, patch: &str, from: BTreeMap<String, String>| {
            let mut evidence = crate::evidence::Evidence::new(
                EvidenceKind::Task,
                "worker",
                worker.public(),
                boss,
                task,
            );
            evidence.git = Some(GitCommit {
                branch: format!("p2p/boss/{task}-1"),
                base: "base".into(),
                commit: Some(format!("c{task}")),
                files: vec![format!("{id}.rs")],
                patch_sha256: Some(crate::evidence::sha256_hex(patch.as_bytes())),
                merged: None,
                left_out: Vec::new(),
            });
            StepState::Done {
                peer: "worker".into(),
                output: format!("did {id}"),
                evidence: Some(evidence.sign(&format!("did {id}"), &worker)),
                verified: true,
                patch: Some(patch.into()),
                model: None,
                note: None,
                pull: None,
                built_on: Some(from),
                repo: None,
                handed_on_by: Vec::new(),
            }
        };
        let core_from = BTreeMap::from([("core".to_owned(), crate::evidence::sha256_hex(b"C"))]);
        let runs = tempfile::tempdir().unwrap();
        let ended = [
            ("core", made("core", 1, "C", BTreeMap::new())),
            ("docs", made("docs", 2, "C+D", core_from.clone())),
            (
                "check",
                StepState::failed(Some("worker".into()), "it is wrong".into()),
            ),
        ];
        saved(runs.path(), &boss.to_string(), text, &ended);
        let ask = Ask::of_cli(&["check".into()], &[], &[], &[], Some("fix it".into())).unwrap();
        let resumed = prepare(runs.path(), "run-1", &boss.to_string(), &ask).unwrap();
        assert_eq!(resumed.runs, ["docs", "check"]);
        let redo = &resumed.resume().redo["docs"];
        assert_eq!(redo.patch.as_deref(), Some("C+D"));
        assert_eq!(redo.built_on.as_ref(), Some(&core_from));
        // Kept for a restart with the run that resumes it.
        let kept = serde_json::to_string(&resumed.resuming()).unwrap();
        let kept: Resuming = serde_json::from_str(&kept).unwrap();
        assert_eq!(kept.redo["docs"].built_on.as_ref(), Some(&core_from));
    }

    /// #4742: a run that resumes a protected release's bump, or resumes such a run, still opens
    /// its pull request only while the owner allows the release, and no model answers its
    /// sign-offs. Any other run isn't asked.
    #[tokio::test]
    async fn a_resumed_releases_bump_still_opens_only_while_its_owner_allows_it() {
        use crate::plan::testing::{
            BUMP_EMPTY, BUMP_REFUSED, BUMPER, boss_with, stopped_bump, why_not_shipped,
        };
        use crate::repo_lessons::release_flow::VIA;
        use crate::repo_lessons::release_flow::tests::{protected_bump, turn_off};

        let (_root, profile, repo) = protected_bump().await;
        let agent = boss_with(BUMPER).await;
        let (runs, boss) = (profile.runs_dir(), agent.id().to_string());
        for (via, off, expected) in [
            (Some(VIA), false, BUMP_EMPTY),
            (Some(VIA), true, BUMP_REFUSED),
            (None, true, BUMP_EMPTY),
        ] {
            if via.is_some() && off {
                turn_off(&profile, &repo);
            }
            stopped_bump(&runs, &boss, via);
            let mut id = "run-1".to_owned();
            for _ in 0..2 {
                let ready = start(&agent, &profile, &id, &Ask::default()).unwrap();
                assert_eq!(ready.ready.delegate_off, via.is_some());
                let protected = bumps_protected(&profile, &ready.resumed.earlier).unwrap();
                assert_eq!(protected, via.is_some(), "a model's shell can't resume it");
                let run = ready.run(&agent, |_, _| {}).await.unwrap();
                let why = why_not_shipped(&run);
                assert!(why.contains(expected), "{via:?} {off} {id}: {why}");
                id = run.id;
            }
        }
        agent.shutdown().await;
    }

    /// The most bytes [`ReadyResume::run`]'s future may take (#4474). Pull request #4446 measured
    /// 40,296 before it put the run on the heap; it takes 6,648 now, in a debug build on Windows.
    /// What is left is the [`ReadyResume`] it takes by value (6,624).
    const RESUMED_RUN_FUTURE_LIMIT: usize = 8192;

    /// The most bytes [`ReadyResume::run_cancellable`]'s future may take (#4474). It took 20,896
    /// while it held the run's state, and 6,656 now that that is on the heap, in a debug build
    /// on Windows. What is left is the [`ReadyResume`] it takes by value (6,624).
    const CANCELLABLE_RESUME_FUTURE_LIMIT: usize = 8192;

    /// A boss in `home` and a run of its own that is ready to be resumed. Its future is built
    /// and never polled: nothing starts.
    async fn a_run_ready_to_resume(home: &Path) -> (Agent, ReadyResume) {
        use crate::agent::AgentConfig;
        let profile = Profile::open_in(home, "boss").unwrap();
        let mut config = AgentConfig::new("boss", profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, _events) = Agent::bind(config).await.unwrap();
        let boss = agent.id().to_string();
        let stopped = StepState::failed(None, "away stopped".into());
        let text = "track: off\nnight offline @away";
        saved(&profile.runs_dir(), &boss, text, &[("night", stopped)]);
        let ready = start(&agent, &profile, "run-1", &Ask::default()).unwrap();
        (agent, ready)
    }

    /// #4674: a resume outside the web UI keeps no checkpoint, so the run it resumes is held, for
    /// other processes to see, from when the resume is ready until it ended.
    #[tokio::test]
    async fn a_resume_without_the_web_ui_holds_the_run_it_resumes_until_it_ends() {
        let home = tempfile::tempdir().unwrap();
        let (agent, ready) = a_run_ready_to_resume(home.path()).await;
        let runs = ready.profile.runs_dir();
        assert!(is_held(&runs, "run-1"));
        let cancellation = RunCancellation::default();
        cancellation.request("boss");
        let mut held = Vec::new();
        let run = ready.run_cancellable(&agent, cancellation, |_, _| {
            held.push(is_held(&runs, "run-1"));
        });
        let run = tokio::time::timeout(Duration::from_secs(60), run).await;
        assert_eq!(run.unwrap().unwrap().resumes.as_deref(), Some("run-1"));
        assert!(
            !held.is_empty() && held.iter().all(|held| *held),
            "{held:?}"
        );
        assert!(!is_held(&runs, "run-1"));
        agent.shutdown().await;
    }

    /// #4674: while the boss closes the issues a run left, a resume of it is refused and says why;
    /// it starts once that is done, and then keeps the boss from closing them.
    #[tokio::test]
    async fn a_run_whose_issues_are_being_closed_isnt_resumed_until_that_is_done() {
        let home = tempfile::tempdir().unwrap();
        let (agent, ready) = a_run_ready_to_resume(home.path()).await;
        let profile = ready.profile.clone();
        let runs = profile.runs_dir();
        assert!(ResumeHold::keep_out(&runs, "run-1").unwrap().is_none());
        drop(ready);

        let closing = ResumeHold::keep_out(&runs, "run-1").unwrap().unwrap();
        let refused = start(&agent, &profile, "run-1", &Ask::default());
        let why = format!("{:#}", refused.err().unwrap());
        assert!(why.contains("are being closed now"), "{why}");
        drop(closing);
        assert!(start(&agent, &profile, "run-1", &Ask::default()).is_ok());
        agent.shutdown().await;
    }

    /// Issue #4474: a resumed run's future stays near the size of what it takes by value, so
    /// polling it doesn't overflow a test thread's stack (2 MiB) in a debug build: what the run
    /// holds and awaits is on the heap (see `the_plan_runs_future_stays_under_its_size_limit`).
    #[tokio::test]
    async fn a_resumed_runs_future_stays_under_its_size_limit() {
        let home = tempfile::tempdir().unwrap();
        let (agent, ready) = a_run_ready_to_resume(home.path()).await;
        let run = ready.run(&agent, |_, _| {});
        let size = std::mem::size_of_val(&run);
        drop(run);
        agent.shutdown().await;
        assert!(
            size <= RESUMED_RUN_FUTURE_LIMIT,
            "ReadyResume::run's future takes {size} bytes, over its limit of \
             {RESUMED_RUN_FUTURE_LIMIT}: keep what the run holds across an await on the heap"
        );
    }

    /// Issue #4474: so does the future of a resumed run that can be cancelled, which tests and
    /// the command line drive without [`ReadyResume::run`].
    #[tokio::test]
    async fn a_cancellable_resumed_runs_future_stays_under_its_size_limit() {
        let home = tempfile::tempdir().unwrap();
        let (agent, ready) = a_run_ready_to_resume(home.path()).await;
        let run = ready.run_cancellable(&agent, RunCancellation::default(), |_, _| {});
        let size = std::mem::size_of_val(&run);
        drop(run);
        agent.shutdown().await;
        assert!(
            size <= CANCELLABLE_RESUME_FUTURE_LIMIT,
            "ReadyResume::run_cancellable's future takes {size} bytes, over its limit of \
             {CANCELLABLE_RESUME_FUTURE_LIMIT}: keep what the run holds across an await on the \
             heap"
        );
    }
}
