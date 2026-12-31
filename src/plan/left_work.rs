//! The work a step's timeout cut short, handed on as a patch (#4837). The member that ran it
//! commits that work on its task's branch and answers the stop with that commit's patch, which
//! the run keeps in its folder at once: that member may be offline by the time a run resumes
//! this one. The resumed step can then go on from it on another member (see
//! [`super::How::Patch`]), which applies it whole or starts over and says why.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::routing::edits_in_worktrees;
use super::step_clock::{StepClock, TimedOut};
use super::{CutWork, RunContext, RunRetries, Step};
use crate::agent::{Agent, LEFT_WAIT, LeftWatch, LeftWork, PeerInfo};
use crate::llm::TAKEN_UP_SINCE;
use crate::worktree::MAX_PATCH_BYTES;

/// The folder in a run's own that keeps these patches: apart from `<step>.patch`, which is the
/// work of a step that finished.
const FOLDER: &str = "unfinished";

/// A patch of unfinished work a run keeps in its folder, by its content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptPatch {
    /// The run whose step's timeout cut that work short.
    pub run: String,
    pub sha256: String,
}

impl KeptPatch {
    /// Keeps `patch` in the folder of run `run` in `runs_dir`.
    pub(crate) fn save(runs_dir: &Path, run: &str, patch: &str) -> Result<Self> {
        let kept = Self {
            run: run.to_owned(),
            sha256: crate::evidence::sha256_hex(patch.as_bytes()),
        };
        let path = kept.path(runs_dir).context("the run has no valid id")?;
        std::fs::create_dir_all(path.parent().expect("it is in a folder"))?;
        crate::store::write_atomic(&path, patch.as_bytes())?;
        Ok(kept)
    }

    /// Where it is: a record names no file outside its run's folder.
    fn path(&self, runs_dir: &Path) -> Option<PathBuf> {
        crate::profile::validate_name(&self.run).ok()?;
        let hash = self.sha256.len() == 64 && self.sha256.bytes().all(|b| b.is_ascii_hexdigit());
        let file = format!("{}.patch", self.sha256);
        hash.then(|| runs_dir.join(&self.run).join(FOLDER).join(file))
    }

    /// The patch, while it is there as it was kept.
    fn read(&self, runs_dir: &Path) -> Option<String> {
        let patch = std::fs::read_to_string(self.path(runs_dir)?).ok()?;
        (crate::evidence::sha256_hex(patch.as_bytes()) == self.sha256).then_some(patch)
    }
}

impl CutWork {
    /// The patch of this work, kept in `runs_dir`, else why there is none to hand on.
    pub(crate) fn patch_in(&self, runs_dir: Option<&Path>) -> Result<String, String> {
        let Some(kept) = &self.patch else {
            let why = self.no_patch.as_deref();
            return Err(why.unwrap_or("there is no patch of that work").to_owned());
        };
        let patch = runs_dir
            .and_then(|dir| kept.read(dir))
            .ok_or("the patch of that work is gone")?;
        if patch.lines().any(|line| line.starts_with("+<<<<<<< ")) {
            return Err("that work has unresolved conflicts".into());
        }
        Ok(patch)
    }
}

/// What came of taking a patch of the work a timeout cut short.
#[derive(Debug, Clone, Default)]
pub(super) struct Left {
    pub(super) patch: Option<KeptPatch>,
    /// Why there is none, when that is worth saying.
    pub(super) no_patch: Option<String>,
}

/// Takes the patch of a step's work from the member it was sent to, if its timeout cuts it
/// short, while that member is still connected.
pub(super) struct Taking {
    watch: LeftWatch,
    clock: StepClock,
    retries: RunRetries,
    runs_dir: PathBuf,
    run: String,
    step: String,
}

impl Taking {
    /// For `step`, sent as task `task_id`, whose timeout is on `clock`. None for a step whose
    /// work can't go on elsewhere so: one that runs no model, a pull request's (its rounds move
    /// their own way, #1600), or one that joins several steps' work.
    pub(super) fn of(
        agent: &Agent,
        ctx: &RunContext,
        step: &Step,
        task_id: Option<u64>,
        clock: &StepClock,
    ) -> Option<Self> {
        if !step.runs_model() || step.pr || step.fans_in() {
            return None;
        }
        Some(Self {
            runs_dir: ctx.recipients.runs_dir.clone()?,
            run: ctx.run_id.clone()?,
            watch: agent.watch_left(task_id?),
            clock: clock.clone(),
            retries: ctx.retries.clone(),
            step: step.id.clone(),
        })
    }

    /// Keeps the patch for the step's run to find once the step ends ([`RunRetries::take_left`]).
    async fn take(self) {
        let mut left = Left::default();
        match self.watch.take(LEFT_WAIT).await {
            LeftWork::Patch(patch) => match KeptPatch::save(&self.runs_dir, &self.run, &patch) {
                Ok(kept) => left.patch = Some(kept),
                Err(error) => {
                    eprintln!(
                        "keeping the unfinished work of step {}: {error:#}",
                        self.step
                    );
                    left.no_patch = Some("the patch of that work couldn't be saved".into());
                }
            },
            LeftWork::TooLarge => {
                left.no_patch = Some(format!(
                    "the patch of that work is over the {} MB limit",
                    MAX_PATCH_BYTES / 1_000_000
                ));
            }
            LeftWork::None => {}
        }
        self.retries.keep_left(&self.step, left);
    }
}

/// `work`, a step's within its timeout: when that cuts it short after it made progress, it ends
/// once `taking` has the patch of that progress.
pub(super) async fn taking_left<T>(
    taking: Option<Taking>,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    let result = work.await;
    if let Some(taking) = taking
        && result.as_ref().is_err_and(|error| error.is::<TimedOut>())
        && taking.clock.progressed()
    {
        taking.take().await;
    }
    result
}

/// Why `peer` can't go on with `step` from a patch of another member's unfinished work: a member
/// that doesn't know of it would start over and not say so.
pub(crate) fn refusal(peer: &PeerInfo, step: &Step) -> Option<String> {
    if peer.version.is_none() || peer.older_than(TAKEN_UP_SINCE) {
        return Some(format!(
            "{} needs Proofkin {TAKEN_UP_SINCE} to go on from it",
            peer.name
        ));
    }
    let folder = step.share.as_deref().unwrap_or(crate::shares::DATA_SHARE);
    (!edits_in_worktrees(peer, folder)).then(|| {
        format!(
            "going on from it needs edit access in a folder shared with --worktrees; '{folder}' \
             on {} isn't",
            peer.name
        )
    })
}
