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

use super::{Ask, GoOn, parse_on, send_back_to, timeout_of};
use crate::plan::{Plan, StepState};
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
    check(&going, &ask).map_err(Refused::Bad)?;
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

/// Whether `ask` fits the run `going`: it names at least one step, each failed there, with
/// a place and timeout written as the Resume dialog writes them. The rest is checked when the
/// resume is made, against the run's record.
fn check(going: &Going, ask: &Ask) -> Result<()> {
    if ask.steps.is_empty() {
        bail!("say which failed step to try again");
    }
    ask.note()?;
    let plan = Plan::parse(&going.text).context("the run's plan doesn't parse now")?;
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
            GoOn::Again { on, timeout } => {
                if let Some(on) = on {
                    parse_on(on)?;
                }
                if let Some(timeout) = timeout {
                    timeout_of(step, timeout)?;
                }
            }
            // Refused now rather than once the run ends, when no one is there to choose again.
            GoOn::SendBack if send_back_to(&plan, step, &going.finished).is_empty() => {
                bail!(
                    "step {id} can't send its work back: no model step before it made any work (run it again instead)"
                );
            }
            GoOn::SendBack => {}
        }
    }
    Ok(())
}

/// Cancels the resume queued for run `id`; false if none was.
pub fn cancel(profile: &Profile, id: &str) -> Result<bool> {
    let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    remove(profile, id)
}

fn remove(profile: &Profile, id: &str) -> Result<bool> {
    match std::fs::remove_file(path(profile, id)) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}

/// Takes the resume queued for run `id` once it has ended (`run`, its saved record): the
/// resume to make, or none if none was queued or its owner cancelled the run, which drops
/// it. Either way it is queued no longer.
pub fn take(profile: &Profile, run: &RunRecord) -> Result<Option<Ask>> {
    let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let queued = queued(profile, &run.id);
    remove(profile, &run.id)?;
    Ok(queued?
        .filter(|_| !run.cancelled())
        .map(|queued| queued.ask))
}

/// The runs with a queued resume that ended while the boss wasn't there to make it (it
/// stopped between saving the run and making its resume): each has a saved record and no
/// checkpoint left.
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
