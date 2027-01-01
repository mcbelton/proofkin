//! Resumes queued while their run goes on (#2961): a step that failed can't run again until
//! its run stops, so its owner asks now, with the Resume dialog's choices, and the boss makes
//! that resume as soon as the run's last running step ends. One per run, kept in the run's
//! folder so it outlives a restart of the boss; it takes the place of the automatic resume.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::{
    Ask, ContinuedPull, GoOn, can_retarget, check_settings, committed, parse_on, send_back_to,
};
use crate::plan::{Plan, Step, StepState, Target};
use crate::profile::Profile;
use crate::runs::{RunRecord, unix_now};

/// Held while a queued resume is checked and saved, or taken: a run that ends meanwhile
/// either finds it or refuses it, never neither.
static LOCK: Mutex<()> = Mutex::new(());

/// A resume the owner queued for a run still going.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedResume {
    pub run: String,
    /// What the resume asks, as `POST /api/runs/{id}/resume` takes it.
    pub ask: Ask,
    pub queued_unix: u64,
}

/// Why a resume can't be queued for a run.
#[derive(Debug)]
pub enum Refused {
    /// There is no such run.
    Missing,
    /// The run isn't going (it stopped: resume it now), or doesn't let this.
    NotGoing(String),
    /// What it asks doesn't fit the run.
    Bad(anyhow::Error),
}

fn path(profile: &Profile, id: &str) -> PathBuf {
    profile.runs_dir().join(id).join("queued-resume.json")
}

/// The run going in `progress_dir` with id `id`, as its checkpoint keeps it.
#[derive(Deserialize)]
pub(super) struct Going {
    run_id: String,
    pub(super) text: String,
    #[serde(default)]
    pub(super) finished: BTreeMap<String, StepState>,
    /// For a run that resumes another: what it resumes, and how (an automatic resume's try).
    #[serde(default)]
    pub(super) resumes: Option<super::Resuming>,
    /// What its steps' timeouts cut short, and the steps tried again now (#2962).
    #[serde(default)]
    pub(super) retries: crate::plan::Retries,
}

pub(super) fn going(progress_dir: &Path, id: &str) -> Option<Going> {
    std::fs::read_dir(progress_dir)
        .ok()?
        .flatten()
        .filter_map(|entry| std::fs::read(entry.path()).ok())
        .filter_map(|bytes| serde_json::from_slice::<Going>(&bytes).ok())
        .find(|going| going.run_id == id)
}

/// The resume queued for run `id`, if one is.
pub fn queued(profile: &Profile, id: &str) -> Result<Option<QueuedResume>> {
    match std::fs::read(path(profile, id)) {
        Ok(bytes) => {
            Ok(Some(serde_json::from_slice(&bytes).with_context(|| {
                format!("reading the queued resume of run {id}")
            })?))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

/// The steps run `id` still waits for before its queued resume is made: those of its plan
/// that haven't ended. None once it isn't going.
pub fn waits_for(profile: &Profile, id: &str) -> Option<Vec<String>> {
    let going = going(&profile.runs_in_progress_dir(), id)?;
    let plan = Plan::parse(&going.text).ok()?;
    Some(
        plan.steps
            .into_iter()
            .map(|step| step.id)
            .filter(|step| !going.finished.contains_key(step))
            .collect(),
    )
}

/// Queues `ask` for run `id`, which must be going with each step `ask` names failed, in place
/// of any resume queued for it before.
pub fn queue(profile: &Profile, id: &str, ask: Ask) -> Result<QueuedResume, Refused> {
    let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(going) = going(&profile.runs_in_progress_dir(), id) else {
        return Err(if profile.runs_dir().join(id).join("run.json").is_file() {
            Refused::NotGoing(format!(
                "run {id} has stopped: resume it now instead of queueing a resume"
            ))
        } else {
            Refused::Missing
        });
    };
    check(profile, &going, &ask).map_err(Refused::Bad)?;
    let queued = QueuedResume {
        run: id.to_owned(),
        ask,
        queued_unix: unix_now(),
    };
    let save = || -> Result<()> {
        let file = path(profile, id);
        std::fs::create_dir_all(file.parent().context("a run folder")?)?;
        crate::store::write_atomic(&file, &serde_json::to_vec(&queued)?)
    };
    save()
        .context("saving the queued resume")
        .map_err(Refused::Bad)?;
    Ok(queued)
}

/// Whether `ask` fits the run `going` of `profile`: it names at least one step, each failed
/// there, with a place, timeout, model and effort written as the resume takes them, and each
/// moves or sends its work back only as the resume lets it (see [`super::prepare`]). Refused now
/// rather than once the run ends, when no one is there to choose again. The rest is checked when
/// the resume is made, against the run's record.
fn check(profile: &Profile, going: &Going, ask: &Ask) -> Result<()> {
    if ask.steps.is_empty() {
        bail!("say which failed step to try again");
    }
    ask.note()?;
    let plan = Plan::parse(&going.text).context("the run's plan doesn't parse now")?;
    for id in &ask.start_over {
        if !plan.steps.iter().any(|step| &step.id == id) {
            bail!("run {} has no step {id} to start over", going.run_id);
        }
    }
    let mut receipts = crate::pulls::retry::for_run(profile, &going.run_id)?;
    for (id, go_on) in &ask.steps {
        let step = plan
            .steps
            .iter()
            .find(|step| &step.id == id)
            .with_context(|| format!("run {} has no step {id}", going.run_id))?;
        if !matches!(going.finished.get(id), Some(StepState::Failed { .. })) {
            bail!("step {id} hasn't failed: only a failed step can be tried again");
        }
        match go_on {
            GoOn::Again { on, .. } => {
                if let Some(on) = on {
                    // It follows the pull request it opened.
                    let pull = receipts.remove(id).is_some_and(|receipt| {
                        ContinuedPull::from_receipt(&plan, step, &going.finished, receipt).is_some()
                    });
                    if !pull && !can_retarget(step, going.finished.get(id)) {
                        bail!(
                            "step {id} runs where the plan puts it: only a model, team, unsent pull request step, or step with a recorded open pull request runs on another peer or folder"
                        );
                    }
                    let (target, _) = parse_on(on)?;
                    if pull && !matches!(target, Target::Peer(_)) {
                        bail!("step {id} needs a peer with the same repository, not a squad");
                    }
                }
                check_settings(step, go_on)?;
            }
            GoOn::SendBack => {
                send_back(&plan, step, &going.finished)?;
            }
        }
    }
    Ok(())
}

/// The steps failed step `step` of `plan` sends its work back to, its run's steps having ended
/// as `finished` says; refused as the resume refuses it: when no model step before it made
/// work, or when it never reached a peer though that work was committed (it found nothing in
/// it).
pub(super) fn send_back(
    plan: &Plan,
    step: &Step,
    finished: &BTreeMap<String, StepState>,
) -> Result<Vec<String>> {
    let id = &step.id;
    let targets = send_back_to(plan, step, finished);
    if targets.is_empty() {
        bail!(
            "step {id} can't send its work back: no model step before it made any work (run it again instead)"
        );
    }
    let unreached = matches!(finished.get(id), Some(StepState::Failed { peer: None, .. }));
    if unreached && targets.iter().any(|target| committed(finished.get(target))) {
        bail!(
            "step {id} never reached a peer, so it found nothing in the work before it (run it again instead)"
        );
    }
    Ok(targets)
}

/// Cancels the resume queued for run `id`; false if none was.
pub fn cancel(profile: &Profile, id: &str) -> Result<bool> {
    let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    remove(profile, id)
}

/// Takes steps `steps` of run `id`, tried again now in the run (#2962), out of the resume
/// queued for it: it is cancelled once it names no other step. True if it changed.
pub fn without(profile: &Profile, id: &str, steps: &[String]) -> Result<bool> {
    let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut queued) = queued(profile, id)? else {
        return Ok(false);
    };
    let before = queued.ask.steps.len();
    queued.ask.steps.retain(|step, _| !steps.contains(step));
    if queued.ask.steps.len() == before {
        return Ok(false);
    }
    queued.ask.start_over.retain(|step| !steps.contains(step));
    if queued.ask.steps.is_empty() {
        return remove(profile, id);
    }
    crate::store::write_atomic(&path(profile, id), &serde_json::to_vec(&queued)?)?;
    Ok(true)
}

fn remove(profile: &Profile, id: &str) -> Result<bool> {
    match std::fs::remove_file(path(profile, id)) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}

/// The resume queued for run `id` to make once it has ended (`run`, its saved record), or none
/// if none was queued or its owner cancelled the run, which drops it. One to make stays queued,
/// across a restart of the boss, until the run that resumes it is kept (see
/// `ui::plan_runs::start_resumed`), or it is given up ([`cancel`]).
pub fn to_make(profile: &Profile, run: &RunRecord) -> Result<Option<Ask>> {
    let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if run.cancelled() {
        remove(profile, &run.id)?;
        return Ok(None);
    }
    let mut ask = queued(profile, &run.id)?.map(|queued| queued.ask);
    if let Some(ask) = &mut ask {
        // One that finished since it was queued has nothing left to start over (#4837).
        let done = |id: &String| {
            let mut steps = run.steps.iter();
            steps.any(|s| &s.step.id == id && matches!(s.state, StepState::Done { .. }))
        };
        ask.start_over.retain(|id| !done(id));
    }
    Ok(ask)
}

/// The runs with a queued resume that ended while the boss wasn't there to make it (it
/// stopped before the run that resumes it was kept): each has a saved record and no
/// checkpoint of its own left.
pub fn left_over(profile: &Profile) -> Vec<RunRecord> {
    let dir = profile.runs_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let progress = profile.runs_in_progress_dir();
    entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|id| path(profile, id).is_file() && going(&progress, id).is_none())
        .filter_map(|id| RunRecord::load(&dir, &id).ok().filter(|run| run.id == id))
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::evidence::{Evidence, EvidenceKind, GitCommit};

    /// Issue #2961: a resume queued while its run goes on is refused at once when the resume
    /// made once the run ends would refuse it, while its owner can still choose again: a failed
    /// sign-off moved to another peer, or the work before a step sent back though the step
    /// never reached a peer to find anything in it, that work being committed.
    #[test]
    fn queue_refuses_what_the_resume_would_refuse() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let dir = profile.runs_in_progress_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let key = iroh::SecretKey::generate().public();
        let mut evidence = Evidence::new(EvidenceKind::Task, "w", key, key, 1);
        evidence.git = Some(GitCommit {
            branch: "p2p/boss/work".into(),
            base: "base".into(),
            commit: Some("c-work".into()),
            files: vec!["work.rs".into()],
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        });
        let made = StepState::Done {
            peer: "w".into(),
            output: "made it".into(),
            evidence: Some(evidence),
            verified: true,
            patch: Some("the work".into()),
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let refused = |check: Option<&str>, ask: serde_json::Value| {
            let kept = json!({
                "run_id": "r1",
                "text": "work @w:app Do it\n\
                         check after work @w:app apply=work Check it\n\
                         ok approve @me Sign it",
                "finished": {
                    "work": made,
                    "check": StepState::failed(check.map(str::to_owned), "it broke".into()),
                    "ok": StepState::failed(None, "not approved".into()),
                },
            });
            std::fs::write(dir.join("1.json"), kept.to_string()).unwrap();
            let ask = serde_json::from_value(ask).unwrap();
            match queue(&profile, "r1", ask) {
                Err(Refused::Bad(e)) => Some(format!("{e:#}")),
                Err(other) => panic!("{other:?}"),
                Ok(_) => None,
            }
        };
        let moved = json!({ "steps": { "ok": { "how": "again", "on": "@w" } } });
        assert!(
            refused(Some("w"), moved)
                .unwrap()
                .starts_with("step ok runs where the plan puts it")
        );
        let back = json!({ "steps": { "check": { "how": "send_back" } } });
        assert_eq!(
            refused(None, back.clone()).unwrap(),
            "step check never reached a peer, so it found nothing in the work before it (run it again instead)"
        );
        assert_eq!(refused(Some("w"), back), None);
        let again = json!({ "steps": { "check": { "how": "again", "on": "@v" } } });
        assert_eq!(refused(Some("w"), again), None);
        // Issue #4837: a step to start over that the plan doesn't have.
        let over =
            |step: &str| json!({ "steps": { "check": { "how": "again" } }, "start_over": [step] });
        assert_eq!(
            refused(Some("w"), over("chekc")).unwrap(),
            "run r1 has no step chekc to start over"
        );
        assert_eq!(refused(Some("w"), over("check")), None);
    }

    /// Issue #2961: a queued resume stays queued after its run ends, until the run that
    /// resumes it is kept, so a restart of the boss or a resume refused for now loses nothing;
    /// a run its owner cancelled drops it.
    #[test]
    fn queued_resume_stays_until_its_resume_is_kept() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let text = "work @w:app Do it";
        let plan = Plan::parse(text).unwrap();
        let ended = |state: StepState| {
            let states = BTreeMap::from([("work".to_owned(), state)]);
            let mut run = RunRecord::new("boss", "b", text, &plan, &states, 1);
            run.id = "r1".into();
            run
        };
        let ask: Ask =
            serde_json::from_value(json!({ "steps": { "work": { "how": "again" } } })).unwrap();
        let queued = QueuedResume {
            run: "r1".into(),
            ask: ask.clone(),
            queued_unix: 1,
        };
        let file = path(&profile, "r1");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, serde_json::to_vec(&queued).unwrap()).unwrap();

        let failed = ended(StepState::failed(Some("w".into()), "it broke".into()));
        assert_eq!(to_make(&profile, &failed).unwrap(), Some(ask.clone()));
        assert_eq!(to_make(&profile, &failed).unwrap(), Some(ask));
        assert!(file.is_file());

        let cancelled = ended(StepState::Cancelled {
            peer: None,
            by: "me".into(),
            why: None,
        });
        assert_eq!(to_make(&profile, &cancelled).unwrap(), None);
        assert!(!file.exists());
    }

    /// Issue #4837: a step a queued resume has start over, which finished before its run ended,
    /// isn't asked of the resume, which would refuse it; one that didn't finish still is.
    #[test]
    fn a_queued_resume_starts_over_no_step_that_finished_since() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let text = "a @w:app Build it\nb @w:app Test it\nc @w:app Check it";
        let states = json!({
            "a": { "status": "failed", "peer": "w", "error": "it broke" },
            "b": { "status": "done", "peer": "w", "output": "tested", "verified": false },
        });
        let states: BTreeMap<String, StepState> = serde_json::from_value(states).unwrap();
        let plan = Plan::parse(text).unwrap();
        let mut run = RunRecord::new("boss", "b", text, &plan, &states, 1);
        run.id = "r1".into();
        let ask = json!({
            "steps": { "a": { "how": "again" } },
            "start_over": ["a", "b", "c"],
        });
        let queued = QueuedResume {
            run: "r1".into(),
            ask: serde_json::from_value(ask).unwrap(),
            queued_unix: 1,
        };
        let file = path(&profile, "r1");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, serde_json::to_vec(&queued).unwrap()).unwrap();
        let ask = to_make(&profile, &run).unwrap().unwrap();
        assert_eq!(ask.start_over, ["a", "c"]);
    }

    /// Issue #2962: a step tried again now in its run leaves the resume queued for that run,
    /// which still resumes the run's other steps it names, and is cancelled once it names none.
    #[test]
    fn a_step_tried_again_now_leaves_the_resume_queued_for_its_run() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let ask: Ask = serde_json::from_value(json!({
            "steps": { "a": { "how": "again" }, "b": { "how": "again" } },
            "note": "go on",
        }))
        .unwrap();
        let queued = QueuedResume {
            run: "r1".into(),
            ask,
            queued_unix: 1,
        };
        let file = path(&profile, "r1");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, serde_json::to_vec(&queued).unwrap()).unwrap();

        assert!(!without(&profile, "r1", &["c".into()]).unwrap());
        assert!(!without(&profile, "r0", &["a".into()]).unwrap());
        assert!(without(&profile, "r1", &["a".into(), "c".into()]).unwrap());
        let left = super::queued(&profile, "r1").unwrap().unwrap().ask;
        assert_eq!(left.steps.keys().collect::<Vec<_>>(), ["b"]);
        assert_eq!(left.note.as_deref(), Some("go on"));

        assert!(without(&profile, "r1", &["b".into()]).unwrap());
        assert!(!file.exists(), "it names no step left: cancelled");
    }
}
