//! What a boss's runs still need of the branches their steps' tasks left at its workers
//! (#4182): the boss's word on each done step's task, and on each task a timeout cut short
//! whose unfinished work a resume may go on from (#4837). It works them out from its saved runs
//! and the runs going on now (see [`words`]) and tells the task's worker, which keeps the word
//! in its profile across restarts (see [`keep`] and [`Kept`]). The worker never asks GitHub: the
//! boss says what it already knows of its pull requests.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use crate::audit::AuditLog;
use crate::evidence::{Evidence, EvidenceKind};
use crate::plan::retry_now::CutWork;
use crate::plan::{Plan, Retries, StepState};
use crate::profile::Profile;
use crate::runs::RunRecord;
use crate::runs::index::IndexedRun;
use crate::ui::GoingPlan;

/// The most words in one message: a worker may have hundreds of tasks, told in several.
pub(crate) const PER_MESSAGE: usize = 100;
/// The longest run or step id a worker keeps from a peer, in bytes.
const MAX_ID: usize = 200;
/// The most pull requests a word names: the last to merge.
const MAX_PULLS: usize = 50;

/// A boss's word on the branch that one step's task left at the worker that ran it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchNeed {
    /// The step's task, by the id the boss gave it.
    pub task_id: u64,
    /// The run that decides: the task's, or the last of the runs that resumed it.
    pub run: String,
    pub step: String,
    /// When the task ended, in Unix seconds, as the worker signed it: it tells two tasks apart
    /// should the boss's ids ever start again. 0 for a task a timeout cut short, which the
    /// worker signs nothing of (see [`BranchNeed::of_cut_work`]).
    #[serde(default)]
    pub ended: u64,
    pub need: Need,
}

/// Whether a run still needs a step's branch, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Need {
    /// No longer: the run ended with every step done and each of its pull requests merged, and
    /// one of them shipped the step's work, if it committed any.
    Merged { pulls: Vec<MergedPull> },
    /// No longer: later plans did all the run's work. `run` finished the last of it, at `at`, in
    /// Unix seconds (0: not known): when the last of its issues was closed as completed, if that
    /// was after `run` ended. The run may still be resumed, so the word counts only once the boss
    /// has said it on its current connection (see [`crate::housekeeping::InUse::superseded`]).
    Superseded { run: String, at: u64 },
    /// Still: the run hasn't ended.
    Going,
    /// Still: the run failed or stopped, and may be resumed. Said of a superseded run too, for a
    /// step that is strict or whose patch it didn't keep.
    MayResume {
        /// It stopped, with no step failed.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        stopped: bool,
        /// The run didn't keep the step's patch (such as one over 4 MB): the branch has the
        /// only copy.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        patch_not_kept: bool,
        /// The step runs only on its worker (`pin=strict`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        strict: bool,
    },
    /// Still: the run ended without its pull requests all merged, or without one, or none of
    /// them shipped the step's work.
    NotMerged,
    /// No longer: the step whose task a timeout cut short passed since, in the word's run.
    StepPassed,
    /// No longer: a later attempt of the step was cut short too, and its worker kept that work.
    Replaced,
    /// No longer: the run the timeout ended can't be resumed any more.
    NotResumable,
    /// A reason only a newer release knows: still needed.
    #[serde(other)]
    Unknown,
}

/// A pull request a run merged, and when, in Unix seconds: when the step that merged it ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedPull {
    pub number: u64,
    pub at: u64,
}

impl BranchNeed {
    /// Whether the boss's runs still need the branch.
    pub fn needed(&self) -> bool {
        !matches!(
            self.need,
            Need::Merged { .. }
                | Need::Superseded { .. }
                | Need::StepPassed
                | Need::Replaced
                | Need::NotResumable
        )
    }

    /// Whether it is on a task a timeout cut short (#4837), whose end the boss doesn't know.
    pub(crate) fn of_cut_work(&self) -> bool {
        self.ended == 0
            && !matches!(
                self.need,
                Need::Merged { .. } | Need::Superseded { .. } | Need::NotMerged
            )
    }

    /// Whether a worker may keep it, as a peer sent it.
    pub(crate) fn is_sound(&self) -> bool {
        let id = |id: &str| !id.is_empty() && id.len() <= MAX_ID && !id.contains(char::is_control);
        let need = match &self.need {
            Need::Merged { pulls } => !pulls.is_empty() && pulls.len() <= MAX_PULLS,
            Need::Superseded { run, .. } => id(run),
            _ => true,
        };
        need && id(&self.run) && id(&self.step)
    }
}

/// The words of a message, without those this release can't read: one from a newer peer
/// mustn't end the connection.
pub(crate) fn readable<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Vec<BranchNeed>, D::Error> {
    let serde_json::Value::Array(words) = serde_json::Value::deserialize(d)? else {
        return Ok(Vec::new());
    };
    Ok(words
        .into_iter()
        .filter_map(|word| serde_json::from_value(word).ok())
        .collect())
}

/// What the words need of a saved run, which the runs index keeps (see [`IndexedRun`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunBranches {
    tasks: Vec<StepTask>,
    ended: Ended,
    /// The boss that ran it, by endpoint id: only that one may resume it.
    boss: String,
    /// Its steps, each with whether it is done.
    steps: BTreeMap<String, bool>,
    cut: Vec<CutTask>,
    /// Its plan no longer parses, so no resume of it can start.
    unreadable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Ended {
    /// Every step of it is done, and each of its pull requests merged; `shipped` are the steps
    /// whose work those have.
    Merged {
        pulls: Vec<MergedPull>,
        shipped: BTreeSet<String>,
    },
    /// A step of it failed.
    Failed,
    /// A step of it isn't done, and none failed.
    Stopped,
    /// Every step of it is done, without its pull requests all merged, or without one.
    Done,
}

/// A done step's task at a peer, by the record the peer signed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StepTask {
    step: String,
    worker: EndpointId,
    requester: String,
    task_id: u64,
    ended: u64,
    /// It committed work, whose patch the run keeps unless it is too large.
    committed: bool,
    strict: bool,
}

impl StepTask {
    fn of(step: &str, state: &StepState, strict: bool) -> Option<Self> {
        let evidence = signed(state)?;
        Some(Self {
            step: step.to_owned(),
            worker: evidence.signer_id.parse().ok()?,
            requester: evidence.requester_id.clone(),
            task_id: evidence.task_id,
            ended: evidence.finished_unix,
            committed: evidence.git.as_ref().is_some_and(|g| g.commit.is_some()),
            strict,
        })
    }
}

/// A step's task that a timeout cut short, as the run keeps it in [`Retries`] (#4837).
#[derive(Debug, Clone, PartialEq, Eq)]
struct CutTask {
    step: String,
    /// The worker that ran it, if the boss knows whom its name means.
    worker: Option<EndpointId>,
    task_id: u64,
    /// It made progress, so its branch has work that replaces an earlier attempt's.
    progressed: bool,
    /// The tasks whose work its own may lack, by the peer that kept each: it replaces none.
    beside: Vec<(Option<EndpointId>, u64)>,
}

impl CutTask {
    /// The tasks of `retries`, a step's oldest first, at the peers whose endpoint ids by name
    /// are `ids`. One whose task isn't known names no branch.
    fn all(retries: &Retries, ids: &BTreeMap<String, String>) -> Vec<Self> {
        let worker = |work: &CutWork| ids.get(&work.peer).and_then(|id| id.parse().ok());
        retries
            .cuts()
            .filter_map(|(step, work)| {
                let beside = work.beside.iter();
                Some(Self {
                    step: step.to_owned(),
                    worker: worker(work),
                    task_id: work.task_id?,
                    progressed: work.progressed(),
                    beside: beside
                        .filter_map(|b| Some((worker(b), b.task_id?)))
                        .collect(),
                })
            })
            .collect()
    }
}

/// The record of a done step's task whose signature the boss checked. Sign-offs aren't tasks.
fn signed(state: &StepState) -> Option<&Evidence> {
    match state {
        StepState::Done {
            evidence: Some(evidence),
            verified: true,
            ..
        } if evidence.kind == EvidenceKind::Task => Some(evidence),
        _ => None,
    }
}

impl RunBranches {
    pub(crate) fn of(run: &RunRecord) -> Self {
        let tasks = run
            .steps
            .iter()
            .filter_map(|s| {
                let strict = s.step.pin.strict || s.step.pin.own;
                StepTask::of(&s.step.id, &s.state, strict)
            })
            .collect();
        let merged_at = |step: &str| {
            run.steps
                .iter()
                .find(|s| s.step.id == step)
                .and_then(|s| signed(&s.state))
                .map_or(run.finished_unix, |evidence| evidence.finished_unix)
        };
        let done = |s: &crate::runs::StepRecord| matches!(s.state, StepState::Done { .. });
        let failed = |s: &crate::runs::StepRecord| matches!(s.state, StepState::Failed { .. });
        // A run may be resumed until every step is done, even after its pull requests merged.
        let ended = if run.steps.iter().any(failed) {
            Ended::Failed
        } else if !run.steps.iter().all(done) {
            Ended::Stopped
        } else if let Some(pulls) = crate::tracker::all_pulls_merged(run) {
            let prs = pulls.iter().map(|(step, _)| step.as_str()).collect();
            let shipped = crate::plan::shipped_by(run, &prs);
            let mut pulls: Vec<MergedPull> = pulls
                .into_iter()
                .map(|(step, number)| MergedPull {
                    number,
                    at: merged_at(&step),
                })
                .collect();
            // The branch's retention counts from the last merge, so the latest ones are named.
            if pulls.len() > MAX_PULLS {
                pulls.sort_by_key(|pull| pull.at);
                pulls.drain(..pulls.len() - MAX_PULLS);
            }
            Ended::Merged { pulls, shipped }
        } else {
            Ended::Done
        };
        Self {
            tasks,
            // With every step done, nothing is left to resume, whatever its plan.
            unreadable: !run.steps.iter().all(done) && Plan::parse(&run.plan_text).is_err(),
            ended,
            boss: run.boss_id.clone(),
            steps: run
                .steps
                .iter()
                .map(|s| (s.step.id.clone(), done(s)))
                .collect(),
            cut: CutTask::all(&run.retries, &run.peer_ids),
        }
    }
}

/// The words for each worker, by task.
pub(crate) type Words = BTreeMap<EndpointId, BTreeMap<u64, BranchNeed>>;

/// What the runs of boss `boss` still need of the branch of each done step's task, by the
/// worker that ran it: from its saved runs `saved`, each by its folder's name, and the runs
/// `going` now. A run that others resumed, one after another, needs what the last of them does,
/// and superseding counts only when that last one is superseded whole. A superseded run may still
/// be resumed, so it needs the branches of its strict steps and of those whose patch wasn't kept.
/// `patch_kept` says whether a run kept a step's patch.
///
/// A task a timeout cut short left its unfinished work on its branch: a run needs it until its
/// step passed, a later attempt's kept work replaced it, or no resume can take it up (#4837).
/// `peers` are the endpoint ids of the boss's peers now, by name, for the runs `going`.
pub(crate) fn words(
    boss: &str,
    saved: &[(String, Arc<IndexedRun>)],
    going: &[GoingPlan],
    peers: &BTreeMap<String, String>,
    patch_kept: impl Fn(&str, &str) -> bool,
) -> Words {
    let mut saved: Vec<(&str, &IndexedRun)> = saved
        .iter()
        .map(|(id, run)| (id.as_str(), run.as_ref()))
        .collect();
    saved.sort_by_key(|(id, run)| (run.superseding.finished_unix(), *id));
    let superseded = crate::tracker::superseded_in(saved.iter().map(|(_, run)| &run.superseding));
    let by_id: HashMap<&str, &IndexedRun> = saved.iter().copied().collect();
    let going_ids: BTreeSet<&str> = going.iter().map(|run| run.run_id.as_str()).collect();
    let mut resumed_by: HashMap<&str, &str> = HashMap::new();
    for (id, run) in &saved {
        if let Some(earlier) = run.summary.resumes.as_deref() {
            resumed_by.insert(earlier, id);
        }
    }
    for run in going {
        if let Some(earlier) = run.resumes.as_deref() {
            resumed_by.insert(earlier, &run.run_id);
        }
    }
    // A run and those that resumed it, one after another.
    let chain = |id: &str| -> Vec<String> {
        let (mut last, mut seen) = (id, BTreeSet::from([id]));
        let mut runs = vec![id.to_owned()];
        while let Some(next) = resumed_by.get(last).copied().filter(|n| seen.insert(n)) {
            last = next;
            runs.push(next.to_owned());
        }
        runs
    };
    let last_of = |id: &str| -> String { chain(id).pop().unwrap_or_default() };
    let need = |last: &str, holder: &str, task: &StepTask| -> Need {
        let Some(run) = by_id.get(last).filter(|_| !going_ids.contains(last)) else {
            return Need::Going;
        };
        let ended = &run.branches.ended;
        if let Ended::Merged { pulls, shipped } = ended
            && (!task.committed || shipped.contains(&task.step))
        {
            return Need::Merged {
                pulls: pulls.clone(),
            };
        }
        let resumable = matches!(ended, Ended::Failed | Ended::Stopped);
        let patch_not_kept = task.committed && !patch_kept(holder, &task.step);
        let only_here = resumable && (task.strict || patch_not_kept);
        if let Some(later) = superseded.get(last).filter(|s| s.left.is_empty())
            && !only_here
        {
            return Need::Superseded {
                run: later.by.run.clone(),
                at: later.at.unwrap_or_default(),
            };
        }
        if !resumable {
            return Need::NotMerged;
        }
        Need::MayResume {
            stopped: *ended == Ended::Stopped,
            patch_not_kept,
            strict: task.strict,
        }
    };

    let mut words = Words::new();
    let mut say = |last: &str, task: &StepTask, need: Need| {
        if task.requester != boss {
            return;
        }
        let word = BranchNeed {
            task_id: task.task_id,
            run: last.to_owned(),
            step: task.step.clone(),
            ended: task.ended,
            need,
        };
        let of_worker = words.entry(task.worker).or_default();
        // The last of a chain of resumed runs that has the task speaks for it. Unrelated runs
        // share an id only if the boss's ids started again: a branch one of them needs stays.
        match of_worker.get(&task.task_id) {
            Some(known) if known.run != word.run && known.needed() && !word.needed() => {}
            _ => {
                of_worker.insert(task.task_id, word);
            }
        }
    };
    for (id, run) in &saved {
        let last = last_of(id);
        for task in &run.branches.tasks {
            say(&last, task, need(&last, id, task));
        }
    }
    for run in going {
        let last = last_of(&run.run_id);
        for (step, state) in &run.finished {
            if let Some(task) = StepTask::of(step, state, false) {
                say(&last, &task, Need::Going);
            }
        }
    }

    let going_by_id: HashMap<&str, &GoingPlan> =
        going.iter().map(|run| (run.run_id.as_str(), run)).collect();
    let own = saved.iter().filter(|(_, run)| run.branches.boss == boss);
    let mut cut: BTreeMap<&str, Vec<CutTask>> = own
        .map(|(id, run)| (*id, run.branches.cut.clone()))
        .collect();
    for run in going {
        cut.insert(&run.run_id, CutTask::all(&run.retries, peers));
    }
    let passed_in = |id: &str, step: &str| {
        let in_saved = by_id.get(id).and_then(|run| run.branches.steps.get(step));
        let in_going = going_by_id.get(id).and_then(|run| run.finished.get(step));
        in_saved == Some(&true) || matches!(in_going, Some(StepState::Done { .. }))
    };
    for (id, tasks) in &cut {
        let chain = chain(id);
        let last = chain.last().map_or(*id, String::as_str);
        for (at, task) in tasks.iter().enumerate() {
            let Some(worker) = task.worker else {
                continue;
            };
            let of_later_runs = chain[1..].iter().filter_map(|id| cut.get(id.as_str()));
            let mut later = tasks[at + 1..].iter().chain(of_later_runs.flatten());
            // The newest work says what it may lack: what is kept beside it doesn't.
            let newest = later.rfind(|later| later.step == task.step && later.progressed);
            let replaced =
                newest.is_some_and(|it| !it.beside.contains(&(task.worker, task.task_id)));
            let passed = chain.iter().find(|id| passed_in(id, &task.step));
            let ended = by_id.get(last).filter(|_| !going_ids.contains(last));
            let need = match ended.map(|run| &run.branches) {
                _ if passed.is_some() => Need::StepPassed,
                _ if replaced => Need::Replaced,
                None => Need::Going,
                Some(run) if run.unreadable || !run.steps.contains_key(&task.step) => {
                    Need::NotResumable
                }
                Some(run) => Need::MayResume {
                    stopped: run.ended != Ended::Failed,
                    patch_not_kept: true,
                    strict: false,
                },
            };
            let word = BranchNeed {
                task_id: task.task_id,
                run: passed.map_or(last, String::as_str).to_owned(),
                step: task.step.clone(),
                ended: 0,
                need,
            };
            // Should the boss's ids have started again, a needed branch's word counts first.
            let of_worker = words.entry(worker).or_default();
            match of_worker.get(&word.task_id) {
                Some(known) if known.needed() || !word.needed() => {}
                _ => {
                    of_worker.insert(word.task_id, word);
                }
            }
        }
    }
    words
}

/// The bosses' words a worker keeps, in its profile's
/// [`branch_needs_path`](Profile::branch_needs_path): the last one on each task, by the boss's
/// endpoint id and the task's id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    #[serde(default)]
    bosses: BTreeMap<String, BTreeMap<u64, BranchNeed>>,
}

impl Kept {
    /// The words kept at `path`; none before the first.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("parsing {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// The word of the boss with endpoint id `boss` on its task `task_id`, if it gave one.
    pub fn of(&self, boss: &str, task_id: u64) -> Option<&BranchNeed> {
        self.bosses.get(boss)?.get(&task_id)
    }

    /// Takes `word` as the last one of boss `boss` on its task, here only: see [`keep`].
    pub(crate) fn hear(&mut self, boss: &str, word: BranchNeed) {
        let of_boss = self.bosses.entry(boss.to_owned()).or_default();
        of_boss.insert(word.task_id, word);
    }
}

/// Keeps in `profile` what boss `boss` (an endpoint id) said, each word replacing its last one
/// on the task, and returns how many changed. Only its own tasks count, those `profile`'s audit
/// log has from it: words on others are dropped, as are kept words on tasks the log no longer
/// has. It blocks.
pub(crate) fn keep(profile: &Profile, boss: &str, said: Vec<BranchNeed>) -> Result<usize> {
    let path = profile.branch_needs_path();
    let _lock = crate::store::FileLock::acquire(&path)?;
    let mut kept = Kept::load(&path).unwrap_or_else(|e| {
        eprintln!("the branches this agent's bosses need are kept anew: {e:#}");
        Kept::default()
    });
    let mut new: Vec<BranchNeed> = said
        .into_iter()
        .filter(|word| word.is_sound() && kept.of(boss, word.task_id) != Some(word))
        .collect();
    if new.is_empty() {
        return Ok(0);
    }
    let ran: BTreeSet<(String, u64)> = AuditLog::read(&profile.audit_path(), usize::MAX)
        .context("reading the audit log")?
        .into_iter()
        .filter(|entry| entry.access.is_some())
        .map(|entry| (entry.peer_id, entry.task_id))
        .collect();
    new.retain(|word| ran.contains(&(boss.to_owned(), word.task_id)));
    if new.is_empty() {
        return Ok(0);
    }
    let changed = new.len();
    let of_boss = kept.bosses.entry(boss.to_owned()).or_default();
    of_boss.extend(new.into_iter().map(|word| (word.task_id, word)));
    kept.bosses.retain(|boss, words| {
        words.retain(|task_id, _| ran.contains(&(boss.clone(), *task_id)));
        !words.is_empty()
    });
    crate::store::write_atomic_private(&path, &serde_json::to_vec(&kept)?)?;
    Ok(changed)
}

#[cfg(test)]
pub(crate) mod tests {
    use iroh::SecretKey;

    use super::*;
    use crate::audit::AuditEntry;
    use crate::evidence::GitCommit;
    use crate::llm::{Access, LlmTask, Provider};
    use crate::plan::retry_now::Retried;
    use crate::runs::index::RunIndex;
    use crate::tracker::{IssueRef, TrackedRun};

    /// A step on issue #10, then its pull request.
    const FIX: &str = "fix @worker:app issue=#10 Fix it\nship after fix pr @worker:app";
    const STRICT: &str =
        "fix @worker:app pin=strict issue=#10 Fix it\nship after fix pr @worker:app";

    /// A step done as task `task_id` that `boss` gave `worker`, which committed work the run
    /// keeps as `patch`.
    pub(crate) fn done(
        worker: EndpointId,
        boss: EndpointId,
        task_id: u64,
        patch: Option<&str>,
    ) -> StepState {
        let mut evidence = Evidence::new(EvidenceKind::Task, "worker", worker, boss, task_id);
        evidence.finished_unix = 1_000 + task_id;
        evidence.git = Some(GitCommit {
            branch: format!("proofkin/boss/{task_id}"),
            base: "a".repeat(40),
            commit: Some("b".repeat(40)),
            files: vec!["src/fix.rs".into()],
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        });
        StepState::Done {
            peer: "worker".into(),
            output: "Did it.".into(),
            evidence: Some(evidence),
            verified: true,
            patch: patch.map(Into::into),
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        }
    }

    /// A pull request step, done as task `task_id`, whose pull request `number` merged.
    pub(crate) fn merged(
        worker: EndpointId,
        boss: EndpointId,
        task_id: u64,
        number: u64,
    ) -> StepState {
        let mut state = done(worker, boss, task_id, None);
        if let StepState::Done {
            output, evidence, ..
        } = &mut state
        {
            let url = format!("https://github.com/acme/app/pull/{number}");
            *output = format!("Pull request #{number} was merged: {url}");
            evidence.as_mut().unwrap().git = None;
        }
        state
    }

    pub(crate) fn failed() -> StepState {
        StepState::Failed {
            peer: Some("worker".into()),
            error: "The fix doesn't build.".into(),
            evidence: None,
            verified: false,
            model: None,
            note: None,
            machine_stop: None,
            judged: None,
        }
    }

    /// The record of run `id` of `text`, which ended at `finished` with its steps in `states`.
    pub(crate) fn run(
        id: &str,
        text: &str,
        states: &[(&str, StepState)],
        finished: u64,
    ) -> RunRecord {
        let plan = Plan::parse(text).unwrap();
        let states = states
            .iter()
            .map(|(step, state)| ((*step).to_owned(), state.clone()))
            .collect();
        let mut run = RunRecord::new("boss", "id", text, &plan, &states, 0);
        run.id = id.into();
        run.finished_unix = finished;
        run
    }

    /// `run` tracked on issue `own`, its `fix` step on issue #10, which it finished if `did`.
    pub(crate) fn on_issue_10(mut run: RunRecord, own: u64, did: bool) -> RunRecord {
        let issue = |number: u64| IssueRef {
            number,
            url: format!("https://github.com/acme/app/issues/{number}"),
        };
        run.tracked = Some(TrackedRun {
            repo: Some("acme/app".into()),
            issue: Some(issue(own)),
            steps: BTreeMap::from([("fix".to_owned(), issue(10))]),
            completed: did.then(|| vec![issue(10)]),
            ..TrackedRun::default()
        });
        run
    }

    /// The word on task `task_id` of `worker`, from the runs saved in `runs` and those `going`.
    fn word(
        runs: &Path,
        going: &[GoingPlan],
        boss: EndpointId,
        worker: EndpointId,
        task_id: u64,
    ) -> BranchNeed {
        let (_, saved) = RunIndex::open(runs).kept();
        let kept = |run: &str, step: &str| runs.join(run).join(format!("{step}.patch")).is_file();
        let peers = BTreeMap::from([("worker".to_owned(), worker.to_string())]);
        words(&boss.to_string(), &saved, going, &peers, kept)[&worker][&task_id].clone()
    }

    fn going(id: &str, resumes: Option<&str>, finished: &[(&str, StepState)]) -> GoingPlan {
        GoingPlan {
            run_id: id.into(),
            resumes: resumes.map(Into::into),
            plan: 1,
            text: FIX.into(),
            started: 0,
            tracked: None,
            finished: finished
                .iter()
                .map(|(step, state)| ((*step).to_owned(), state.clone()))
                .collect(),
            running: BTreeMap::new(),
            retries: Retries::default(),
        }
    }

    fn ids() -> (EndpointId, EndpointId) {
        let id = || SecretKey::generate().public();
        (id(), id())
    }

    fn may_resume(patch_not_kept: bool, strict: bool) -> Need {
        Need::MayResume {
            stopped: false,
            patch_not_kept,
            strict,
        }
    }

    /// Issue #4182: each reason to keep a branch is said with its run: the run goes on, it
    /// failed, it was stopped, it ended without a pull request, or its pull request closed
    /// without merging.
    #[test]
    fn a_branch_is_said_needed_with_each_reason_a_run_may_have() {
        let dir = tempfile::tempdir().unwrap();
        let (runs, (boss, worker)) = (dir.path(), ids());
        let fix = |task_id| ("fix", done(worker, boss, task_id, Some("patch")));
        let mut closed = merged(worker, boss, 50, 9);
        if let StepState::Done { output, .. } = &mut closed {
            *output = output.replace("was merged", "was closed without being merged");
        }
        for run in [
            run("failed", FIX, &[fix(1), ("ship", failed())], 10),
            run("stopped", FIX, &[fix(2)], 20),
            run("no-pull", "fix @worker:app Fix it", &[fix(3)], 30),
            run("closed", FIX, &[fix(4), ("ship", closed)], 40),
        ] {
            run.save(runs).unwrap();
        }
        let now = [going("going", None, &[fix(5)])];
        let stopped = Need::MayResume {
            stopped: true,
            patch_not_kept: false,
            strict: false,
        };
        for (task_id, run, need) in [
            (1, "failed", may_resume(false, false)),
            (2, "stopped", stopped),
            (3, "no-pull", Need::NotMerged),
            (4, "closed", Need::NotMerged),
            (5, "going", Need::Going),
        ] {
            let word = word(runs, &now, boss, worker, task_id);
            assert_eq!((word.run.as_str(), &word.need), (run, &need));
            assert_eq!((word.step.as_str(), word.ended), ("fix", 1_000 + task_id));
            assert!(word.needed(), "{word:?}");
        }
    }

    /// Issue #4182: a run whose pull request merged may still be resumed while a later step
    /// failed or never ran, so it needs its branches until every step is done.
    #[test]
    fn a_run_whose_pull_request_merged_needs_its_branches_while_a_later_step_may_be_resumed() {
        let dir = tempfile::tempdir().unwrap();
        let (runs, (boss, worker)) = (dir.path(), ids());
        let text = format!("{FIX}\ncheck after ship @worker:app Check it");
        let mut states = vec![
            ("fix", done(worker, boss, 1, Some("patch"))),
            ("ship", merged(worker, boss, 2, 9)),
        ];
        let need = |states: &[(&str, StepState)]| {
            run("r1", &text, states, 10).save(runs).unwrap();
            word(runs, &[], boss, worker, 1).need
        };
        let stopped = Need::MayResume {
            stopped: true,
            patch_not_kept: false,
            strict: false,
        };
        assert_eq!(need(&states), stopped);
        states.push(("check", failed()));
        assert_eq!(need(&states), may_resume(false, false));
        states[2].1 = done(worker, boss, 3, Some("patch"));
        let pulls = vec![MergedPull {
            number: 9,
            at: 1_002,
        }];
        assert_eq!(need(&states), Need::Merged { pulls });
    }

    /// Issue #4182: once every step is done and each pull request merged, a run still needs the
    /// branch of a step that committed work none of them shipped: one after the pull request
    /// step, or in a folder without one. It needs neither that of a step whose work a shipped
    /// one applies, from another peer too, nor that of one that committed nothing.
    #[test]
    fn a_merged_run_needs_the_branches_of_the_work_its_pull_requests_didnt_ship() {
        let dir = tempfile::tempdir().unwrap();
        let (runs, (boss, worker)) = (dir.path(), ids());
        let text = "pin @other:app Pin it\nfix after pin @worker:app apply=pin Fix it\n\
            ship after fix pr @worker:app\ndocs @worker:site Update the docs\n\
            check after ship @worker:app Check it\nlook after ship @worker:app Look at it";
        let committed = |task_id| done(worker, boss, task_id, Some("patch"));
        let mut look = committed(6);
        if let StepState::Done { evidence, .. } = &mut look {
            evidence.as_mut().unwrap().git = None;
        }
        let states = [
            ("pin", committed(1)),
            ("fix", committed(2)),
            ("ship", merged(worker, boss, 3, 9)),
            ("docs", committed(4)),
            ("check", committed(5)),
            ("look", look),
        ];
        run("r1", text, &states, 10).save(runs).unwrap();
        let landed = Need::Merged {
            pulls: vec![MergedPull {
                number: 9,
                at: 1_003,
            }],
        };
        for (task_id, need) in [
            (1, &landed),
            (2, &landed),
            (3, &landed),
            (4, &Need::NotMerged),
            (5, &Need::NotMerged),
            (6, &landed),
        ] {
            let word = word(runs, &[], boss, worker, task_id);
            assert_eq!(&word.need, need, "{}", word.step);
        }
    }

    /// Issue #4182: a `pin=strict` step and one whose patch the run didn't keep are said
    /// needed, and why, while the run failed, even once a later plan did all its work, as it
    /// may still be resumed; any other step's branch goes by the later plan. None holds the
    /// branch once the run's pull request merged.
    #[test]
    fn a_strict_step_and_an_unkept_patch_hold_a_branch_while_their_run_may_be_resumed() {
        let (boss, worker) = ids();
        for (text, patch, why) in [
            (STRICT, Some("patch"), may_resume(false, true)),
            (FIX, None, may_resume(true, false)),
            (STRICT, None, may_resume(true, true)),
            (FIX, Some("patch"), may_resume(false, false)),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let runs = dir.path();
            let fix = |task_id| ("fix", done(worker, boss, task_id, patch));
            let broke = run("r1", text, &[fix(1), ("ship", failed())], 10);
            on_issue_10(broke, 11, false).save(runs).unwrap();
            assert_eq!(word(runs, &[], boss, worker, 1).need, why);

            let ship = ("ship", merged(worker, boss, 3, 9));
            let landed = run("r2", text, &[fix(2), ship], 2_000);
            on_issue_10(landed, 12, true).save(runs).unwrap();
            let pulls = vec![MergedPull {
                number: 9,
                at: 1_003,
            }];
            let landed = word(runs, &[], boss, worker, 2);
            assert_eq!(landed.need, Need::Merged { pulls });
            let superseded = word(runs, &[], boss, worker, 1);
            assert_eq!(superseded.run, "r1");
            if why == may_resume(false, false) {
                let (run, at) = ("r2".to_owned(), 2_000);
                assert_eq!(superseded.need, Need::Superseded { run, at });
            } else {
                assert_eq!(superseded.need, why);
            }
        }
    }

    /// Issue #4182: a run is superseded from when the last issue of its work was completed, not
    /// from when the later run ended: that close may have been retried for days.
    #[test]
    fn a_run_is_superseded_from_when_its_last_issue_was_completed() {
        let dir = tempfile::tempdir().unwrap();
        let (runs, (boss, worker)) = (dir.path(), ids());
        let fix = |task_id| ("fix", done(worker, boss, task_id, Some("patch")));
        let broke = run("r1", FIX, &[fix(1), ("ship", failed())], 10);
        on_issue_10(broke, 11, false).save(runs).unwrap();
        for (late, at) in [(None, 2_000), (Some(900_000), 900_000)] {
            let ship = ("ship", merged(worker, boss, 3, 9));
            let mut landed = on_issue_10(run("r2", FIX, &[fix(2), ship], 2_000), 12, true);
            let tracked = landed.tracked.as_mut().unwrap();
            let url = tracked.steps["fix"].url.clone();
            tracked.completed_late = late.map(|at| (url, at)).into_iter().collect();
            landed.save(runs).unwrap();
            let run = "r2".to_owned();
            let word = word(runs, &[], boss, worker, 1);
            assert_eq!(word.need, Need::Superseded { run, at });
        }
    }

    /// Issue #4182: a run with several pull requests needs its branches until each merged, and
    /// the word then names them all.
    #[test]
    fn a_run_with_several_pull_requests_needs_its_branches_until_each_merged() {
        let dir = tempfile::tempdir().unwrap();
        let (runs, (boss, worker)) = (dir.path(), ids());
        let text = "fix @worker:app Fix it\nship after fix pr @worker:app\n\
            docs after ship @worker:app Say so\nlast after docs pr @worker:app";
        let mut states = vec![
            ("fix", done(worker, boss, 1, Some("patch"))),
            ("ship", merged(worker, boss, 2, 9)),
            ("docs", done(worker, boss, 3, Some("patch"))),
            ("last", failed()),
        ];
        run("r1", text, &states, 10).save(runs).unwrap();
        for task_id in [1, 3] {
            let word = word(runs, &[], boss, worker, task_id);
            assert_eq!(word.need, may_resume(false, false));
        }
        states[3].1 = merged(worker, boss, 4, 12);
        run("r1", text, &states, 10).save(runs).unwrap();
        for task_id in [1, 3] {
            let pulls = [(9, 1_002), (12, 1_004)].map(|(number, at)| MergedPull { number, at });
            let pulls = pulls.to_vec();
            let word = word(runs, &[], boss, worker, task_id);
            assert_eq!(word.need, Need::Merged { pulls });
        }
    }

    /// Issue #4182: the word on a run with more pull requests than one names has the last to
    /// merge, wherever the plan lists it, as its branches' retention counts from that merge.
    #[test]
    fn a_word_on_a_run_with_too_many_pull_requests_to_name_has_the_last_to_merge() {
        let dir = tempfile::tempdir().unwrap();
        let (runs, (boss, worker)) = (dir.path(), ids());
        let count = MAX_PULLS as u64 + 1;
        // The first listed merged first, but for the last two, which swapped.
        let task_of = |n: u64| match n {
            n if n == count => count - 1,
            n if n == count - 1 => count,
            n => n,
        };
        let steps: Vec<String> = (1..=count).map(|n| format!("ship{n}")).collect();
        let text = steps
            .iter()
            .map(|step| format!("{step} after fix pr @worker:app"))
            .fold("fix @worker:app Fix it".to_owned(), |text, step| {
                format!("{text}\n{step}")
            });
        let mut states = vec![("fix", done(worker, boss, 100, Some("patch")))];
        for (n, step) in (1..=count).zip(&steps) {
            states.push((step.as_str(), merged(worker, boss, task_of(n), n)));
        }
        run("r1", &text, &states, 10).save(runs).unwrap();
        let word = word(runs, &[], boss, worker, 100);
        assert!(word.is_sound());
        let Need::Merged { pulls } = word.need else {
            panic!("{word:?}");
        };
        assert_eq!(pulls.len(), MAX_PULLS);
        assert!(pulls.iter().all(|pull| pull.number != 1), "{pulls:?}");
        let last = pulls.iter().max_by_key(|pull| pull.at).unwrap();
        assert_eq!((last.number, last.at), (count - 1, 1_000 + count));
    }

    /// Issue #4182: once a run is resumed, the run that resumes it speaks for its branches:
    /// needed again as it goes on, even after a word that they weren't, and no longer once
    /// its pull request merged.
    #[test]
    fn a_resumed_run_needs_its_branches_again_until_its_last_run_merged() {
        let dir = tempfile::tempdir().unwrap();
        let (runs, (boss, worker)) = (dir.path(), ids());
        let fix = ("fix", done(worker, boss, 1, Some("patch")));
        let broke = run("r1", FIX, &[fix.clone(), ("ship", failed())], 10);
        on_issue_10(broke, 11, false).save(runs).unwrap();
        let other = [
            ("fix", done(worker, boss, 2, Some("patch"))),
            ("ship", merged(worker, boss, 3, 9)),
        ];
        let landed = on_issue_10(run("r2", FIX, &other, 20), 12, true);
        landed.save(runs).unwrap();
        assert!(!word(runs, &[], boss, worker, 1).needed());

        let resumed = [going("r3", Some("r1"), &[])];
        let again = word(runs, &resumed, boss, worker, 1);
        assert_eq!((again.run.as_str(), &again.need), ("r3", &Need::Going));

        let ship = ("ship", merged(worker, boss, 4, 15));
        let mut ended = run("r3", FIX, &[fix, ship], 30);
        ended.resumes = Some("r1".into());
        ended.save(runs).unwrap();
        let last = word(runs, &[], boss, worker, 1);
        let pulls = vec![MergedPull {
            number: 15,
            at: 1_004,
        }];
        assert_eq!(last.run, "r3");
        assert_eq!(last.need, Need::Merged { pulls });
    }

    /// What a run keeps as each of `tasks`, its `fix` step's attempts at `worker`, was cut short
    /// after so many edits, and the step tried again from it but for the last.
    pub(crate) fn cut_short(tasks: &[(u64, u64)]) -> Retries {
        let retries = crate::plan::RunRetries::default();
        for (at, (task_id, edits)) in tasks.iter().enumerate() {
            let work = CutWork {
                peer: "worker".into(),
                task_id: Some(*task_id),
                edits: *edits,
                files: Vec::new(),
                ..Default::default()
            };
            retries.cut("fix", work.clone());
            if at + 1 < tasks.len() {
                let again = Retried {
                    cut_at: 60,
                    timeout: 120,
                    work,
                    as_patch: false,
                    given: true,
                    not_given: None,
                    taken_back: Vec::new(),
                };
                retries.retried("fix", again);
            }
        }
        retries.now()
    }

    /// The record of run `id`, which `boss` ended as [`run`] says, with its `fix` step's
    /// attempts at `worker` cut short as `retries` has them.
    pub(crate) fn timed_out(
        id: &str,
        (boss, worker): (EndpointId, EndpointId),
        states: &[(&str, StepState)],
        retries: Retries,
    ) -> RunRecord {
        let mut run = run(id, FIX, states, 10);
        run.boss_id = boss.to_string();
        run.peer_ids = BTreeMap::from([("worker".to_owned(), worker.to_string())]);
        run.retries = retries;
        run
    }

    /// Why a run that ended on a step's timeout needs the unfinished work that step left.
    pub(crate) const UNFINISHED: Need = Need::MayResume {
        stopped: false,
        patch_not_kept: true,
        strict: false,
    };

    /// Issue #4837: the branch of a step its timeout cut short is needed while its run goes on,
    /// once it ended, as it may be resumed, even once a later plan did its work, and while a
    /// resume of it goes on. One at a peer the boss no longer knows gets no word.
    #[test]
    fn unfinished_work_a_timeout_cut_short_is_needed_while_a_resume_may_go_on_from_it() {
        let dir = tempfile::tempdir().unwrap();
        let (runs, (boss, worker)) = (dir.path(), ids());
        let live = GoingPlan {
            retries: cut_short(&[(1, 3)]),
            ..going("r1", None, &[("fix", failed())])
        };
        let said = |going: &[GoingPlan]| {
            let word = word(runs, going, boss, worker, 1);
            assert_eq!((word.step.as_str(), word.ended), ("fix", 0));
            assert!(word.needed() && word.of_cut_work() && word.is_sound());
            (word.run, word.need)
        };
        assert_eq!(said(&[live]), ("r1".into(), Need::Going));

        let broke = timed_out(
            "r1",
            (boss, worker),
            &[("fix", failed())],
            cut_short(&[(1, 3)]),
        );
        on_issue_10(broke.clone(), 11, false).save(runs).unwrap();
        assert_eq!(said(&[]), ("r1".into(), UNFINISHED));
        let landed = [
            ("fix", done(worker, boss, 2, Some("patch"))),
            ("ship", merged(worker, boss, 3, 9)),
        ];
        let landed = on_issue_10(run("other", FIX, &landed, 2_000), 12, true);
        landed.save(runs).unwrap();
        assert_eq!(said(&[]), ("r1".into(), UNFINISHED));
        let resumed = going("r2", Some("r1"), &[]);
        assert_eq!(said(&[resumed]), ("r2".into(), Need::Going));

        let gone = tempfile::tempdir().unwrap();
        let mut unknown = broke;
        unknown.peer_ids.clear();
        unknown.save(gone.path()).unwrap();
        let (_, saved) = RunIndex::open(gone.path()).kept();
        let none = BTreeMap::new();
        assert!(words(&boss.to_string(), &saved, &[], &none, |_, _| false).is_empty());
    }

    /// Issue #4837: once the step a timeout cut short passed, its unfinished work is no longer
    /// needed: whether it passed when tried again in its run or in a run that resumed it, and
    /// though that run goes on or failed later.
    #[test]
    fn unfinished_work_is_no_longer_needed_once_its_step_passed() {
        let (boss, worker) = ids();
        let passed = [
            ("fix", done(worker, boss, 2, Some("patch"))),
            ("ship", failed()),
        ];
        let mut tried_again = cut_short(&[(1, 3), (9, 0)]);
        tried_again.cut.clear();
        let released = |runs: &Path, going: &[GoingPlan], run: &str| {
            let word = word(runs, going, boss, worker, 1);
            assert_eq!((word.run.as_str(), &word.need), (run, &Need::StepPassed));
            assert!(!word.needed() && word.of_cut_work());
        };

        let dir = tempfile::tempdir().unwrap();
        let live = GoingPlan {
            retries: tried_again.clone(),
            ..going("r1", None, &passed)
        };
        released(dir.path(), &[live], "r1");
        let ended = timed_out("r1", (boss, worker), &passed, tried_again);
        ended.save(dir.path()).unwrap();
        released(dir.path(), &[], "r1");

        let dir = tempfile::tempdir().unwrap();
        let broke = [("fix", failed())];
        let broke = timed_out("r1", (boss, worker), &broke, cut_short(&[(1, 3)]));
        broke.save(dir.path()).unwrap();
        let mut resumed = timed_out("r2", (boss, worker), &passed, Retries::default());
        resumed.resumes = Some("r1".into());
        resumed.save(dir.path()).unwrap();
        released(dir.path(), &[], "r2");
        released(dir.path(), &[going("r3", Some("r2"), &[])], "r2");
    }

    /// Issue #4837: the unfinished work a later attempt's worker kept replaces an earlier one's,
    /// in the same run or in one that resumed it. An attempt cut short before it made progress
    /// replaces nothing.
    #[test]
    fn unfinished_work_is_no_longer_needed_once_newer_kept_work_replaced_it() {
        let dir = tempfile::tempdir().unwrap();
        let (runs, (boss, worker)) = (dir.path(), ids());
        let broke = [("fix", failed())];
        let need = |task_id| word(runs, &[], boss, worker, task_id).need;
        let tasks = cut_short(&[(1, 3), (2, 4), (3, 0)]);
        let first = timed_out("r1", (boss, worker), &broke, tasks);
        first.save(runs).unwrap();
        assert_eq!(need(1), Need::Replaced);
        assert_eq!(need(2), UNFINISHED);
        assert_eq!(
            need(3),
            Need::Replaced,
            "it has nothing the kept work lacks"
        );

        for (id, earlier, tasks, wanted) in [
            ("r2", "r1", [(4, 0)], UNFINISHED),
            ("r3", "r2", [(5, 2)], Need::Replaced),
        ] {
            let mut resumed = timed_out(id, (boss, worker), &broke, cut_short(&tasks));
            resumed.resumes = Some(earlier.into());
            resumed.save(runs).unwrap();
            assert_eq!(need(2), wanted);
        }
        assert_eq!(need(1), Need::Replaced);
        assert_eq!(need(5), UNFINISHED);
    }

    /// Issue #4837: newer kept work that may not hold the work kept before it, as its attempt was
    /// only told that branch, doesn't replace it: a resume may go on from either. Nor does work
    /// between the two, which is only kept beside the newest.
    #[test]
    fn unfinished_work_newer_work_may_lack_is_still_needed() {
        let dir = tempfile::tempdir().unwrap();
        let (runs, (boss, worker)) = (dir.path(), ids());
        let work = |task_id| CutWork {
            peer: "worker".into(),
            task_id: Some(task_id),
            edits: 1,
            ..CutWork::default()
        };
        let retries = crate::plan::RunRetries::default();
        let again = |work| Retried {
            cut_at: 60,
            timeout: 120,
            work,
            as_patch: false,
            given: false,
            not_given: None,
            taken_back: Vec::new(),
        };
        retries.retried("fix", again(work(1)));
        let broke = [("fix", failed())];
        for newest in [2, 3] {
            retries.cut("fix", work(newest));
            let kept = retries.now();
            let run = timed_out("r1", (boss, worker), &broke, kept.clone());
            run.save(runs).unwrap();
            for task_id in 1..=newest {
                let need = word(runs, &[], boss, worker, task_id).need;
                assert_eq!(need, UNFINISHED, "{task_id} of {newest}");
            }
            retries.retried("fix", again(kept.kept("fix").unwrap().clone()));
        }
    }

    /// Issue #4837: a run whose plan no longer parses can't be resumed, nor can one resumed
    /// before that ended so, so it needs no unfinished work. The boss says nothing for a run
    /// another agent ran, which only that one may resume.
    #[test]
    fn unfinished_work_is_no_longer_needed_once_its_run_cant_be_resumed() {
        let dir = tempfile::tempdir().unwrap();
        let (runs, (boss, worker)) = (dir.path(), ids());
        let broke = [("fix", failed())];
        let mut ended = timed_out("r1", (boss, worker), &broke, cut_short(&[(1, 3)]));
        ended.save(runs).unwrap();
        assert_eq!(word(runs, &[], boss, worker, 1).need, UNFINISHED);
        let unreadable = "fix @worker:app no-longer-an-option=1 colour\nfix twice";
        assert!(Plan::parse(unreadable).is_err());
        let mut resumed = timed_out("r2", (boss, worker), &broke, Retries::default());
        resumed.resumes = Some("r1".into());
        resumed.plan_text = unreadable.into();
        resumed.save(runs).unwrap();
        let said = word(runs, &[], boss, worker, 1);
        assert_eq!((said.run.as_str(), &said.need), ("r2", &Need::NotResumable));
        assert!(!said.needed() && said.is_sound());

        ended.id = "others".into();
        ended.boss_id = worker.to_string();
        ended.retries = cut_short(&[(7, 3)]);
        ended.save(runs).unwrap();
        let (_, saved) = RunIndex::open(runs).kept();
        let said = words(&boss.to_string(), &saved, &[], &BTreeMap::new(), |_, _| {
            false
        });
        assert!(!said[&worker].contains_key(&7), "{said:?}");
    }

    /// Writes to `profile`'s audit log that it ran each of `task_ids` for `boss`.
    pub(crate) fn ran(profile: &Profile, boss: EndpointId, task_ids: &[u64]) {
        let log = AuditLog::new(profile.audit_path());
        let task = LlmTask::new(Provider::Copilot, "Fix it");
        let now = std::time::SystemTime::now();
        let (access, result) = (Some(Access::Full), Ok("Did it.".to_owned()));
        for id in task_ids {
            let entry = AuditEntry::new("boss", &boss, *id, &task, access, &result, now);
            log.record(&entry);
        }
    }

    fn said(task_id: u64, run: &str, need: Need) -> BranchNeed {
        BranchNeed {
            task_id,
            run: run.into(),
            step: "fix".into(),
            ended: 5,
            need,
        }
    }

    /// Issue #4182: a worker keeps the last word on each task its boss gave it, across
    /// restarts. The same word again changes nothing, a newer one replaces it, and words on
    /// tasks it doesn't know, or that another boss gave it, are dropped.
    #[test]
    fn a_worker_keeps_the_last_word_on_each_task_its_boss_gave_it() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "worker").unwrap();
        let (boss, other) = ids();
        ran(&profile, boss, &[1, 2]);
        ran(&profile, other, &[7]);
        let path = profile.branch_needs_path();
        let (boss, other) = (boss.to_string(), other.to_string());
        let landed = || Need::Merged {
            pulls: vec![MergedPull { number: 9, at: 60 }],
        };

        let first = vec![
            said(1, "r1", may_resume(true, false)),
            said(2, "r2", landed()),
            said(7, "r2", landed()),
            said(99, "r2", landed()),
        ];
        assert_eq!(keep(&profile, &boss, first.clone()).unwrap(), 2);
        let kept = Kept::load(&path).unwrap();
        assert_eq!(kept.of(&boss, 1), Some(&first[0]));
        assert_eq!(kept.of(&boss, 2), Some(&first[1]));
        assert_eq!((kept.of(&boss, 7), kept.of(&boss, 99)), (None, None));

        assert_eq!(keep(&profile, &boss, first.clone()).unwrap(), 0);
        assert_eq!(Kept::load(&path).unwrap(), kept);

        // The other boss says nothing of the first one's tasks.
        let others = vec![said(1, "r9", landed())];
        assert_eq!(keep(&profile, &other, others).unwrap(), 0);
        assert_eq!(Kept::load(&path).unwrap(), kept);

        // Run r2 was resumed.
        let newer = said(2, "r3", Need::Going);
        assert_eq!(keep(&profile, &boss, vec![newer.clone()]).unwrap(), 1);
        let kept = Kept::load(&path).unwrap();
        assert_eq!(kept.of(&boss, 2), Some(&newer));
        assert_eq!(kept.of(&boss, 1), Some(&first[0]));
    }
}
