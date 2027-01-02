//! The work a step's timeout cut short, handed on as a patch (#4837). The member that ran it
//! commits that work on its task's branch and answers the stop with that commit's patch, which
//! the run keeps in its folder at once: that member may be offline by the time a run resumes
//! this one. The resumed step can then go on from it on another member (see
//! [`super::How::Patch`]), which applies it whole or starts over and says why.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::routing::edits_in_worktrees;
use super::step_clock::TimedOut;
use super::{CutWork, RunContext, RunRetries, Step, Target};
use crate::agent::{Agent, LEFT_WAIT, LeftWatch, LeftWork, PeerInfo};
use crate::llm::{LlmTask, TAKEN_UP_SINCE};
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

/// Why work with other work kept beside it isn't handed to another member.
pub(super) const MAY_LACK_EARLIER: &str = "its patch may lack what an attempt before it left";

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
        if has_conflicts(&patch) {
            return Err("that work has unresolved conflicts".into());
        }
        Ok(patch)
    }

    /// [`Self::patch_in`], for another member than the one that kept this work: it has no branch
    /// of the work kept beside this, which the patch may lack.
    pub(crate) fn patch_elsewhere(&self, runs_dir: Option<&Path>) -> Result<String, String> {
        let patch = self.patch_in(runs_dir)?;
        match self.beside.is_empty() {
            true => Ok(patch),
            false => Err(MAY_LACK_EARLIER.into()),
        }
    }
}

fn has_conflicts(patch: &str) -> bool {
    patch.lines().any(|line| line.starts_with("+<<<<<<< "))
}

/// What a patch changes.
#[derive(Debug)]
struct Changes {
    /// The hash of its lines and those next to them, but not of where they are.
    lines: String,
    /// Each file it changes, as git names what it was and what it is.
    files: Vec<(String, String)>,
}

impl Changes {
    fn of(patch: &str) -> Self {
        let mut files = Vec::new();
        let mut lines = Vec::new();
        for line in patch.lines() {
            if let Some(blobs) = line.strip_prefix("index ") {
                let blobs = blobs.split(' ').next().unwrap_or_default();
                let (was, is) = blobs.split_once("..").unwrap_or_default();
                files.push((was.to_owned(), is.to_owned()));
            } else if !line.starts_with("@@") {
                lines.push(line);
            }
        }
        Self {
            lines: crate::evidence::sha256_hex(lines.join("\n").as_bytes()),
            files,
        }
    }

    /// Whether `other` changes the same, wherever a newer base has it. A change moved within its
    /// file has other lines next to it, or makes another file of the same one.
    fn same(&self, other: &Self) -> bool {
        let mut files = self.files.iter().zip(&other.files);
        self.lines == other.lines && !files.any(|(a, b)| a.0 == b.0 && a.1 != b.1)
    }
}

/// The earlier work a step's task started from, which the patch of its unfinished work holds
/// too. By default it isn't known.
#[derive(Debug, Default)]
pub(super) struct Started(Option<Vec<Changes>>);

impl Started {
    pub(super) fn of(task: &LlmTask) -> Self {
        let taken_up = task.taken_up.as_ref().map(|taken| taken.patch.as_str());
        let from = std::iter::once(task.patch.as_deref().unwrap_or_default()).chain(taken_up);
        Self(Some(from.map(Changes::of).collect()))
    }

    /// Whether `patch`, of a task that started so, has work of its own: conflicts left of
    /// merging the earlier work are none.
    fn adds(&self, patch: &str) -> bool {
        let changes = Changes::of(patch);
        let new = |from: &Vec<Changes>| !from.iter().any(|from| from.same(&changes));
        self.0.as_ref().is_some_and(new) && !has_conflicts(patch)
    }

    /// Whether a patch over [`MAX_PATCH_BYTES`], of a task that started so, has work of its own:
    /// the earlier work was handed on within that limit, so there is more than that.
    fn adds_when_too_large(&self) -> bool {
        self.0.is_some()
    }
}

/// What came of taking a patch of the work a timeout cut short.
#[derive(Debug, Clone, Default)]
pub(super) struct Left {
    /// The task did work of its own, whatever its member reported of it.
    pub(super) made: bool,
    pub(super) patch: Option<KeptPatch>,
    /// Why there is none, when that is worth saying.
    pub(super) no_patch: Option<String>,
    /// Its member said it committed none of its work.
    pub(super) none_kept: bool,
    /// Its member said that, as it undid all of the unfinished work it was given.
    pub(super) undone: bool,
    /// Its member said this work may lack some of the unfinished work it was given.
    pub(super) may_lack: bool,
}

/// Takes the patch of a step's work from the member it was sent to, if its timeout cuts it
/// short, while that member is still connected.
pub(super) struct Taking {
    watch: LeftWatch,
    started: Started,
    retries: RunRetries,
    runs_dir: PathBuf,
    run: String,
    step: String,
}

impl Taking {
    /// For `step`, sent as task `task_id`, which started from `started`. None for a step whose
    /// work can't go on elsewhere so: one that runs no model, a pull request's (its rounds move
    /// their own way, #1600), or one that joins several steps' work.
    pub(super) fn of(
        agent: &Agent,
        ctx: &RunContext,
        step: &Step,
        task_id: Option<u64>,
        started: Started,
    ) -> Option<Self> {
        if !step.runs_model() || step.pr || step.fans_in() {
            return None;
        }
        Some(Self {
            runs_dir: ctx.recipients.runs_dir.clone()?,
            run: ctx.run_id.clone()?,
            watch: agent.watch_left(task_id?),
            started,
            retries: ctx.retries.clone(),
            step: step.id.clone(),
        })
    }

    /// Keeps the patch for the step's run to find once the step ends ([`RunRetries::take_left`]).
    async fn take(self) {
        let (work, may_lack) = self.watch.take(LEFT_WAIT).await.whole();
        let mut left = Left {
            may_lack,
            ..Left::default()
        };
        match work {
            LeftWork::Patch(patch) => {
                left.made = self.started.adds(&patch);
                match KeptPatch::save(&self.runs_dir, &self.run, &patch) {
                    Ok(kept) => left.patch = Some(kept),
                    Err(error) => {
                        eprintln!(
                            "keeping the unfinished work of step {}: {error:#}",
                            self.step
                        );
                        left.no_patch = Some("the patch of that work couldn't be saved".into());
                    }
                }
            }
            LeftWork::TooLarge => {
                left.made = self.started.adds_when_too_large();
                left.no_patch = Some(format!(
                    "the patch of that work is over the {} MB limit",
                    MAX_PATCH_BYTES / 1_000_000
                ));
            }
            LeftWork::Nothing => left.none_kept = true,
            LeftWork::Undone => (left.none_kept, left.undone) = (true, true),
            LeftWork::None | LeftWork::MayLack(_) => {}
        }
        self.retries.keep_left(&self.step, left);
    }
}

/// `work`, a step's within its timeout: when that cuts it short, it ends once `taking` has the
/// patch of what it made, if any. Its member's last report may say less than it did.
pub(super) async fn taking_left<T>(
    taking: Option<Taking>,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    let result = work.await;
    if let Some(taking) = taking
        && result.as_ref().is_err_and(|error| error.is::<TimedOut>())
    {
        taking.take().await;
    }
    result
}

/// The folder `step` works in, also when it names none.
pub(crate) fn folder_of(step: &Step) -> &str {
    step.share.as_deref().unwrap_or(crate::shares::DATA_SHARE)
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
    let folder = folder_of(step);
    (!edits_in_worktrees(peer, folder)).then(|| {
        format!(
            "going on from it needs edit access in a folder shared with --worktrees; '{folder}' \
             on {} isn't",
            peer.name
        )
    })
}

/// The unfinished work squad `step` goes on from, if another member than the one that kept it
/// can be given its patch: one that can't take that would start over.
pub(super) fn handed_on(ctx: &RunContext, step: &Step) -> Option<CutWork> {
    if !matches!(step.target, Target::Squad(_)) {
        return None;
    }
    let work = ctx.retries.of(&step.id)?.work;
    let runs_dir = ctx.recipients.runs_dir.as_deref();
    work.patch_elsewhere(runs_dir).is_ok().then_some(work)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{Provider, TakenUp};

    /// A patch adding `line` after `after`, line `at` of version `base` of a file.
    fn adding_after(line: &str, after: &str, at: usize, base: usize) -> String {
        format!(
            "diff --git a/a.txt b/a.txt\nindex {base}..{base}{at} 100644\n--- a/a.txt\n\
             +++ b/a.txt\n@@ -{at},1 +{at},2 @@\n {after}\n+{line}\n"
        )
    }

    /// One whose base has the line it follows as line `at`.
    fn adding(line: &str, at: usize) -> String {
        adding_after(line, "a", at, at)
    }

    /// Issue #4837: a task's unfinished work is its own only where it differs from the earlier
    /// work the task started from, wherever its base moved that. To move that work within its
    /// file is work of its own.
    #[test]
    fn unfinished_work_that_is_only_what_the_task_started_from_is_none() {
        let mut task = LlmTask::new(Provider::Copilot, "Build it");
        let nothing = Started::of(&task);
        assert!(nothing.adds(&adding("new", 1)) && nothing.adds_when_too_large());
        assert!(!nothing.adds(""));

        task.patch = Some(adding("earlier", 1));
        task.taken_up = Some(Box::new(TakenUp {
            member: "m1".into(),
            patch: adding("cut short", 1),
            changes: Vec::new(),
        }));
        let started = Started::of(&task);
        for inherited in ["earlier", "cut short"] {
            assert!(!started.adds(&adding(inherited, 9)), "{inherited}");
        }
        assert!(started.adds(&adding("new", 1)) && started.adds_when_too_large());
        assert!(!started.adds(&adding("<<<<<<< ours", 1)));
        for (after, at, base) in [("c", 3, 1), ("c", 3, 9), ("a", 5, 1)] {
            let moved = adding_after("earlier", after, at, base);
            assert!(started.adds(&moved), "moved to line {at}, after {after}");
        }

        let unknown = Started::default();
        assert!(!unknown.adds(&adding("new", 1)) && !unknown.adds_when_too_large());
    }
}
