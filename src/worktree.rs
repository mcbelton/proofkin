//! Per-task git worktrees. In a folder shared with `--worktrees`, each task that may
//! edit files runs in its own worktree on a new branch (`p2p/<peer>/<task>-<time>`)
//! from the folder's current commit. Its work is committed there and returned as
//! a patch, so concurrent tasks never collide, the owner reviews and merges
//! branches, and another peer can apply the patch to check the work independently.
//! Numbered paths keep their build caches between tasks for the same folder and peer.
//! Git hooks never run (an empty hooks folder is used).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File, Metadata, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::process::Command;
use tokio::sync::Mutex;

use crate::authorship::{CommitIdentity, OwnerAccount, git_settings, git_settings_blocking};
use crate::evidence::{GitCommit, sha256_hex};
use crate::llm::policy::{TEMP_DIR, Workspace};
use crate::profile::INHERITED_CREDENTIAL_VARS;
use crate::pulls::claims;

/// Largest patch sent back with a result (its hash is always signed).
pub const MAX_PATCH_BYTES: usize = 4_000_000;

/// The git notes ref (`refs/notes/proofkin`) where an agent keeps, on each commit its
/// tasks made, the evidence it signed for it, so a pull request from the branch can
/// carry it (see [`crate::github::branch_proof`]).
pub const NOTES_REF: &str = "proofkin";

// Local bookkeeping for resuming a PR step. Not part of its signed proof or pushed notes.
pub(crate) const PR_UPDATES_REF: &str = "proofkin-pr-updates";

// Local bookkeeping too: how many times in a row a PR step queued its host's CI again on a
// head (#2898), which leaves no commit to read back after a restart.
pub(crate) const CI_QUEUED_REF: &str = "proofkin-ci-queued";

// Local bookkeeping too: what a PR step's record says of the description its pull request was
// opened with (#4643), on the step's signed commit, for a try that finds it open already.
pub(crate) const PR_DESCRIPTIONS_REF: &str = "proofkin-pr-descriptions";

/// Lists the repository's stashes, which all its worktrees share: each one's commit, that
/// commit's parents and its subject, which names the branch it was made on.
const STASHES: &[&str] = &["stash", "list", "--format=%H%x09%P%x09%s"];

type GitLock = Mutex<()>;

/// Worktree creation and notes share a lock only when they use the same Git directory.
fn repo_lock(common: PathBuf) -> Arc<GitLock> {
    static LOCKS: StdMutex<BTreeMap<PathBuf, Weak<GitLock>>> = StdMutex::new(BTreeMap::new());
    let mut locks = LOCKS.lock().unwrap();
    if let Some(lock) = locks.get(&common).and_then(Weak::upgrade) {
        return lock;
    }
    locks.retain(|_, lock| lock.strong_count() > 0);
    let lock = Arc::new(GitLock::new(()));
    locks.insert(common, Arc::downgrade(&lock));
    lock
}

/// The lock of `repo`'s Git directory, from `common` as `git rev-parse --git-common-dir`
/// printed it in `repo`.
fn lock_of(repo: &Path, common: &str) -> Result<Arc<GitLock>> {
    let common = repo.join(common);
    Ok(repo_lock(common.canonicalize().with_context(|| {
        format!("resolving {}", common.display())
    })?))
}

pub struct Worktree {
    repo: PathBuf,
    git_lock: Arc<GitLock>,
    pub path: PathBuf,
    pub branch: String,
    /// It was made on no branch ([`Worktree::detached`]), and commits on none: `branch` only
    /// names it, or the branch its commits are pushed to.
    detached: bool,
    pub base: String,
    hooks: PathBuf,
    slot: Slot,
    keep_caches: bool,
    cache_warnings: Vec<String>,
    /// What to commit what is left with if the worktree goes before its work was committed
    /// (see [`Worktree::keep_unfinished`]).
    unfinished: Option<String>,
    /// Where it hands on what is left, as a patch, if asked before it goes (see
    /// [`Worktree::hand_on`]).
    handover: Option<Arc<Handover>>,
    /// Who its commits are by (see [`Worktree::commit_as_owner`]); None: the owner's git
    /// identity, read when it commits.
    identity: Option<CommitIdentity>,
    /// The commit the runtime left `HEAD` on last: the base, or a commit it made. `HEAD`
    /// anywhere else means the task's model moved it, running git commit by itself (#2134).
    head: StdMutex<String>,
    /// How many commits the model made by itself the last [`Worktree::commit`] folded into
    /// its own.
    folded: AtomicUsize,
    /// How many [`Worktree::recover_work`] folded since, for the next commit to count.
    recovered: AtomicUsize,
    /// Held while a blocking job works in the worktree; true once the worktree goes, and no job
    /// may start ([`Worktree::blocking`]).
    going: Arc<StdMutex<bool>>,
    /// The files its task's step names as files it changes, when it holds a model step's work
    /// ([`Worktree::limit_to_step`]): what it commits is checked against them first.
    step_changes: Option<Vec<String>>,
    /// The files in `.proofkin/` that earlier work applied here changed, as the steps that made
    /// it were allowed to ([`Worktree::apply_for_step`]), each as that work left it: those its
    /// own step doesn't name may be committed only as they are (#2795).
    inherited: StdMutex<Inherited>,
}

/// Files earlier work applied to a worktree changed, by path, each as it left it: its mode
/// and blob as `git add` stages it, or None when it deleted it.
type Inherited = BTreeMap<String, Option<(String, String)>>;

/// What a worktree hands on as it goes, when asked to before (see [`Worktree::hand_on`]):
/// what is left in it, as a patch from its base. A pull request step's review or CI-fix round
/// hands its work on so when its requester moves the step to another peer (#1600), and another
/// step's task when its requester stops it: the commit its branch keeps (#4837, see
/// [`Handover::of_kept_commit`]).
#[derive(Debug, Default)]
pub struct Handover {
    asked: AtomicBool,
    /// It hands on what the worktree committed as it went ([`Worktree::keep_unfinished`]),
    /// nothing if it committed nothing.
    committed: bool,
    /// The worktree went, and its branch has no commit of its work, or only some of the work it
    /// was handed, the rest being stashed.
    nothing: AtomicBool,
    /// The worktree started with unfinished work handed to it.
    took_up: OnceLock<TookUp>,
    /// The worktree went with none of that work left in it, nor any other, and not because it was
    /// stashed.
    undid: AtomicBool,
    /// What the worktree left may lack some of that work, which a stash has or may have.
    may_lack: AtomicBool,
    left: StdMutex<Option<String>>,
    /// The worktree that went, when what is left in it couldn't be read.
    unread: StdMutex<Option<UnreadWorktree>>,
}

/// A worktree as it was once it had the unfinished work it was handed: each an error if it
/// couldn't be read.
#[derive(Debug)]
struct TookUp {
    /// The repository's stashes (see [`STASHES`]).
    stashes: Result<String>,
    /// The worktree's files, with that work (see [`Worktree::snapshot`]).
    files: Result<String>,
}

/// What the stashes made since a worktree took up unfinished work have of it that the commit the
/// worktree keeps lacks.
enum Stashed {
    Nothing,
    /// All the commit lacks, which adds nothing to that work.
    Rest,
    /// These files, as the worktree was handed them, which the commit leaves as its base has them.
    Files(Vec<String>),
    /// Some, which can't be told from what the worktree changed.
    Unclear,
}

/// A worktree that stays on disk because what is left in it couldn't be read as a patch when it
/// went (#4476): its [`Handover`] reads it again each time it is asked for that, and removes the
/// worktree once it could. No task takes its slot, and housekeeping leaves it, meanwhile.
#[derive(Debug)]
struct UnreadWorktree {
    repo: PathBuf,
    hooks: PathBuf,
    path: PathBuf,
    base: String,
}

impl UnreadWorktree {
    /// What is left in it, and removes it: none when somebody removed it. It blocks.
    fn read(&self) -> Result<Option<String>> {
        if !self.path.try_exists().unwrap_or(true) {
            return Ok(None);
        }
        let left = left_patch(&self.path, &self.hooks, &self.base)?;
        remove_worktree(&self.repo, &self.hooks, &self.path);
        Ok(left)
    }
}

impl Handover {
    /// One that hands on the commit the worktree keeps of its unfinished work as it goes
    /// ([`Worktree::keep_unfinished`]), and so only work its step may commit: none when that
    /// commit is refused.
    pub(crate) fn of_kept_commit() -> Self {
        Self {
            committed: true,
            ..Self::default()
        }
    }

    /// Asks the worktree for what is left in it once it goes.
    pub fn ask(&self) {
        self.asked.store(true, Ordering::SeqCst);
    }

    fn asked(&self) -> bool {
        self.asked.load(Ordering::SeqCst)
    }

    /// Whether the worktree went, asked for the commit it keeps, and is known to have made none
    /// of new work: nothing was left in it, its step may not commit that, or it is only some of
    /// the work it was handed, the rest being stashed.
    pub(crate) fn committed_nothing(&self) -> bool {
        self.nothing.load(Ordering::SeqCst)
    }

    /// Whether the worktree went, asked for the commit it keeps, with all of the unfinished work
    /// it was handed undone: a commit that was refused undoes nothing, nor does a stash.
    pub(crate) fn undid(&self) -> bool {
        self.undid.load(Ordering::SeqCst)
    }

    /// Whether what the worktree left may lack some of the unfinished work it was handed, which
    /// it didn't undo: that work is still needed beside it (#4923).
    pub(crate) fn may_lack_handed(&self) -> bool {
        self.may_lack.load(Ordering::SeqCst)
    }

    /// What the worktree left, once it went, for another peer: none if it wasn't asked, changed
    /// nothing, or left more than [`MAX_PATCH_BYTES`], which stays for [`Self::take_here`].
    pub fn take(&self) -> Option<String> {
        self.read_left()
            .take_if(|patch| patch.len() <= MAX_PATCH_BYTES)
    }

    /// What the worktree left, once it went, for this peer's own next try, however large.
    pub(crate) fn take_here(&self) -> Option<String> {
        self.read_left().take()
    }

    /// The size of what the worktree left, in bytes, once it went: none when nothing is there.
    pub(crate) fn size(&self) -> Option<usize> {
        self.read_left().as_ref().map(String::len)
    }

    /// How many files what the worktree left changes, once it went: none when nothing is there.
    pub(crate) fn files(&self) -> Option<usize> {
        // A line of a file starts with a space, `+` or `-` in it.
        let files = |patch: &String| {
            let lines = patch.lines();
            lines.filter(|line| line.starts_with("diff --git ")).count()
        };
        self.read_left().as_ref().map(files)
    }

    /// The worktree that stays because what is left in it can't be read, once that was tried
    /// again.
    pub(crate) fn unread(&self) -> Option<PathBuf> {
        drop(self.read_left());
        let unread = self.unread.lock().unwrap();
        unread.as_ref().map(|worktree| worktree.path.clone())
    }

    /// What the worktree left, read again first if it couldn't be as the worktree went.
    fn read_left(&self) -> MutexGuard<'_, Option<String>> {
        let mut left = self.left.lock().unwrap();
        let mut unread = self.unread.lock().unwrap();
        if let Some(worktree) = unread.as_ref() {
            match worktree.read() {
                Ok(patch) => {
                    *left = patch;
                    *unread = None;
                }
                Err(error) => eprintln!(
                    "still could not hand on what is left in {}, which stays: {error:#}",
                    worktree.path.display()
                ),
            }
        }
        drop(unread);
        left
    }
}

/// How [`Worktree::apply`] applied a patch: as it was, or, when the repository had moved on
/// since its work was made, merged onto the worktree's commit, with the files that didn't
/// merge cleanly (they have conflict markers, but for those in `deleted`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Applied {
    pub merged: bool,
    pub conflicts: Vec<String>,
    /// Of those, the files a merge of another step's work ([`Worktree::merge_work`]) found
    /// deleted on one side and changed on the other: they have no markers.
    pub deleted: Vec<Deleted>,
}

/// A file one side of a fan-in's merge (see [`Worktree::merge_work`]) deleted, or renamed, and
/// the other changed: the changed version is left in the worktree, for the model to resolve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deleted {
    /// The file as it was before either changed it.
    pub path: String,
    /// Where the changed version is left: `path`, or where the merged work renamed it to.
    pub left: String,
    /// The work merged deleted it, and the work there changed it; else the other way round.
    pub by_merged: bool,
}

pub(crate) enum BaseMove {
    /// The worktree is on the new base, with these paths left for the model to resolve.
    Moved(Vec<String>),
    /// Git couldn't prepare the merge; the checkout and its index are unchanged.
    Kept(anyhow::Error),
}

/// Git's merge result before the model or checks can change it.
pub(crate) struct PendingMerge {
    pub conflicts: Vec<String>,
    tree: String,
}

/// What merging a pull request's latest base into the commit its push is about to publish did
/// ([`Worktree::merge_base_into`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BaseMerge {
    /// The commit has the base already.
    Has,
    /// The merge commit.
    Merged(String),
    /// The merge conflicts in these files, and was left out.
    Conflicts(Vec<String>),
}

/// A file with conflict markers in what a task changed, and their lines (see
/// [`Worktree::conflict_markers`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Markers {
    pub path: String,
    pub lines: Vec<u32>,
}

/// `git -C dir <args>`, with no hooks, prompts or inherited credentials.
fn git_command(dir: &Path, hooks: &Path, args: &[&str]) -> std::process::Command {
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .arg("-c")
        .arg(format!("core.hooksPath={}", hooks.display()))
        .args(["-c", "core.safecrlf=false"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    for var in INHERITED_CREDENTIAL_VARS {
        cmd.env_remove(var);
    }
    if lists_worktrees(args) {
        // `another_worktree_went` reads git's message, which a locale would translate.
        cmd.env("LC_ALL", "C");
    }
    cmd
}

/// What git printed, or its error.
fn git_output(args: &[&str], out: std::io::Result<std::process::Output>) -> Result<String> {
    Ok(String::from_utf8_lossy(&git_bytes(args, out)?).into_owned())
}

/// [`git_output`], as git printed it.
fn git_bytes(args: &[&str], out: std::io::Result<std::process::Output>) -> Result<Vec<u8>> {
    let out = out.context("running git (is it installed and on PATH?)")?;
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.first().copied().unwrap_or_default(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(out.stdout)
}

/// The milliseconds before each new try of a listing that [`another_worktree_went`] failed.
///
/// [`repo_lock`] can't keep worktrees from going meanwhile: it holds only within this process,
/// so not against another Proofkin, a person's git or the model's, and a dropped worktree, which
/// can't await it, is removed without it.
const LISTING_WAITS_MS: [u64; 5] = [50, 100, 200, 400, 800];

/// Whether `args` only list the worktrees. Every other `git worktree` command may have changed
/// something by the time it fails, so it is never run again.
fn lists_worktrees(args: &[&str]) -> bool {
    args.starts_with(&["worktree", "list"])
}

/// Whether git failed to list the worktrees because a file of another worktree's metadata, such
/// as `locked`, went between when git found it and read it (#5217). `own` is the
/// [`own_metadata`] of where git ran, read before it ran: a cleanup meanwhile may take that too.
fn another_worktree_went(
    own: Option<&str>,
    args: &[&str],
    out: &std::io::Result<std::process::Output>,
) -> bool {
    let Ok(out) = out else {
        return false;
    };
    if out.status.success() || !lists_worktrees(args) {
        return false;
    }
    // Other lines, such as warnings, may come before the error. Its path may have newlines, which
    // git prints as they are, and on Unix backslashes, which don't separate folders there.
    let said = format!("\n{}", String::from_utf8_lossy(&out.stderr));
    let Some(file) = said
        .trim_end()
        .split_once("\nfatal: failed to read '")
        .and_then(|(_, rest)| rest.strip_suffix("': No such file or directory"))
    else {
        return false;
    };
    let mut parts = file.rsplit(|c| c == '/' || (cfg!(windows) && c == '\\'));
    let (_, id, folder) = (parts.next(), parts.next(), parts.next());
    folder == Some("worktrees") && id.is_some() && id != own
}

/// The name of the folder under the repository's `worktrees` with the metadata of the worktree
/// `dir` is in: None in the repository's main one.
fn own_metadata(dir: &Path) -> Option<String> {
    // The ancestors of a relative path, such as `.`, stop at the current folder.
    let dir = dir.canonicalize().ok()?;
    let mut markers = dir.ancestors().map(|dir| dir.join(".git"));
    let gitfile = fs::read_to_string(markers.find(|marker| marker.exists())?).ok()?;
    // As git does, only the line's end is left out: on Unix the name may end with a space.
    let line = gitfile.trim_end_matches(['\r', '\n']);
    let git_dir = Path::new(line.strip_prefix("gitdir: ")?);
    if git_dir.parent()?.file_name()? != "worktrees" {
        return None;
    }
    Some(git_dir.file_name()?.to_string_lossy().into_owned())
}

#[cfg(not(test))]
fn stand_in(_args: &[&str]) -> Option<std::io::Result<std::process::Output>> {
    None
}
#[cfg(test)]
use tests::stand_in;

/// Runs git, again when [`another_worktree_went`] while it listed them.
async fn git(dir: &Path, hooks: &Path, args: &[&str]) -> Result<String> {
    let own = lists_worktrees(args).then(|| own_metadata(dir)).flatten();
    let mut waits = LISTING_WAITS_MS.into_iter().map(Duration::from_millis);
    loop {
        let out = match stand_in(args) {
            Some(out) => out,
            None => {
                let mut cmd = Command::from(git_command(dir, hooks, args));
                cmd.kill_on_drop(true).output().await
            }
        };
        match waits.next() {
            Some(wait) if another_worktree_went(own.as_deref(), args, &out) => {
                tokio::time::sleep(wait).await
            }
            _ => return git_output(args, out),
        }
    }
}

/// [`git`], where nothing can be awaited (a worktree that is dropped, a housekeeping pass).
pub(crate) fn git_blocking(dir: &Path, hooks: &Path, args: &[&str]) -> Result<String> {
    let own = lists_worktrees(args).then(|| own_metadata(dir)).flatten();
    let mut waits = LISTING_WAITS_MS.into_iter().map(Duration::from_millis);
    loop {
        let out = stand_in(args).unwrap_or_else(|| git_command(dir, hooks, args).output());
        match waits.next() {
            Some(wait) if another_worktree_went(own.as_deref(), args, &out) => {
                std::thread::sleep(wait)
            }
            _ => return git_output(args, out),
        }
    }
}

/// A commit held by a ref of its own, `refs/proofkin/kept/<commit>`, until this is dropped: a
/// pull request round whose push failed keeps its commit so (#4604). No branch has it once the
/// round's worktree is removed, and git's own cleanup would delete it.
pub(crate) struct KeptCommit {
    repo: PathBuf,
    commit: String,
}

impl KeptCommit {
    pub(crate) async fn hold(repo: &Path, commit: &str) -> Result<Self> {
        let args = ["update-ref", &Self::reference(commit), commit];
        git(repo, &Self::no_hooks(), &args).await?;
        Ok(Self {
            repo: repo.to_owned(),
            commit: commit.to_owned(),
        })
    }

    pub(crate) fn holds(&self, commit: &str) -> bool {
        self.commit == commit
    }

    fn reference(commit: &str) -> String {
        format!("refs/proofkin/kept/{commit}")
    }

    /// Git takes a relative hooks folder from the repository's own files, and changing a ref
    /// runs its `reference-transaction` hook.
    fn no_hooks() -> PathBuf {
        crate::github::no_hooks_path().into()
    }
}

impl Drop for KeptCommit {
    fn drop(&mut self) {
        let reference = Self::reference(&self.commit);
        let args = ["update-ref", "-d", &reference, &self.commit];
        if let Err(error) = git_blocking(&self.repo, &Self::no_hooks(), &args) {
            eprintln!("could not let go of kept commit {}: {error:#}", self.commit);
        }
    }
}

/// Whether the clone `repo` surely has no `commit` anymore, as after git's own cleanup. A git
/// that fails for another reason doesn't show that.
pub(crate) async fn commit_gone(repo: &Path, commit: &str) -> bool {
    let args = ["cat-file", "-e", commit];
    let mut cmd = Command::from(git_command(repo, Path::new(".no-hooks"), &args));
    cmd.kill_on_drop(true);
    cmd.output()
        .await
        .is_ok_and(|out| out.status.code() == Some(1))
}

/// Whether `name` may name a branch (as `git check-ref-format --branch` allows, and never
/// an option).
pub fn branch_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with(['-', '/', '.'])
        && !name.ends_with(['/', '.'])
        && !name.ends_with(".lock")
        && !name.contains("..")
        && !name.contains("//")
        && !name.contains("@{")
        && !name.contains("/.")
        && !name
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "~^:?*[\\".contains(c))
}

/// A branch-safe form of `name`.
pub fn branch_part(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// Folders of build and tool caches a model's tries leave behind (a test run's
/// `__pycache__`, an install's `node_modules`, a virtual environment): new files in them
/// aren't committed.
const CACHE_DIRS: &[&str] = &[
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".hypothesis",
    ".tox",
    ".nox",
    ".venv",
    "venv",
    ".ipynb_checkpoints",
    "node_modules",
    ".next",
    ".nuxt",
    ".turbo",
    ".parcel-cache",
    ".sass-cache",
    ".gradle",
    ".terraform",
];
/// Cache folders only at the top of the folder (Cargo's and Maven's builds).
const ROOT_CACHE_DIRS: &[&str] = &["target"];
/// Whether a folder named `name` at the top of the worktree is left out of its commits: a
/// root cache, or the model's temp folder, which isn't kept between tasks as caches are.
fn uncommitted_root(name: &str) -> bool {
    ROOT_CACHE_DIRS.contains(&name) || is_temp_folder(name)
}
/// Whether `name`, at the top of the worktree, is the model's temp folder ([`TEMP_DIR`]), in
/// any case, as a file system that ignores case finds it.
fn is_temp_folder(name: &str) -> bool {
    name.eq_ignore_ascii_case(TEMP_DIR)
}
/// Cache files, by name or by ending.
const CACHE_FILES: &[&str] = &[".DS_Store", "Thumbs.db", ".coverage", ".eslintcache"];
const CACHE_ENDINGS: &[&str] = &[".pyc", ".pyo"];

/// Whether `name` names a cache folder a slot keeps for its next task: a build tree.
pub(crate) fn is_build_tree(name: &str) -> bool {
    ROOT_CACHE_DIRS.contains(&name) || CACHE_DIRS.contains(&name)
}

/// How the subject of a commit of a task's unfinished work ends (see
/// [`Worktree::keep_unfinished`]).
pub(crate) const UNFINISHED: &str = " (unfinished)";

/// How the name of a branch ends that keeps, next to a task's own, work of its model that
/// couldn't go on that one (see [`left_branch`]).
pub(crate) const LEFT: &str = "-left";

/// Where a peer's build trees cleared before a slot's next task wait for housekeeping to remove
/// them, in its caches folder (`<folder>/<peer>/.cache/.trash`).
pub(crate) const TRASH_DIR: &str = ".trash";

fn entry_at(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(entry) => Ok(Some(entry)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("inspecting {}", path.display())),
    }
}

fn root_caches_in(dir: &Path) -> Result<Vec<&'static str>> {
    let mut caches = Vec::new();
    for &name in ROOT_CACHE_DIRS.iter().chain(CACHE_DIRS) {
        if entry_at(&dir.join(name))?.is_some_and(|entry| entry.is_dir()) {
            caches.push(name);
        }
    }
    Ok(caches)
}

fn tracks_cache(listing: &str, name: &str) -> bool {
    listing.split(char::from(0)).any(|path| {
        let top = path.split('/').next().unwrap_or_default();
        if cfg!(windows) {
            top.eq_ignore_ascii_case(name)
        } else {
            top == name
        }
    })
}

async fn retry_cache_rename(
    mut rename: impl FnMut() -> std::io::Result<()>,
) -> std::io::Result<()> {
    for _ in 0..3 {
        if rename().is_ok() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    rename()
}

fn trash_build_tree(slot: &Path, name: &str) -> std::io::Result<()> {
    let number = slot.file_name().expect("a numbered cache slot");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let trash = slot.with_file_name(TRASH_DIR);
    fs::create_dir_all(&trash)?;
    fs::rename(
        slot.join(name),
        trash.join(format!("{}-{name}-{stamp}", number.to_string_lossy())),
    )
}

/// Kept outside the checkout so the slot stays reserved until cleanup finishes, even
/// across agents sharing the same paths or a change to the folder's repository.
struct Slot {
    cache: PathBuf,
    /// Its modification time says when a task last used the slot.
    lock: File,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let _ = self.lock.set_modified(std::time::SystemTime::now());
    }
}

impl Slot {
    async fn take(repo: &Path, root: &Path, hooks: &Path, branch: &str) -> Result<(PathBuf, Self)> {
        let peer = match branch.strip_prefix("p2p/").and_then(|b| b.split_once('/')) {
            Some((peer, _)) => {
                anyhow::ensure!(
                    crate::profile::name_ok(peer) && !peer.ends_with('.'),
                    "invalid worktree peer {peer:?}"
                );
                root.join(peer)
            }
            // Standalone callers can also create worktrees on non-task branches.
            None => root.join(".other").join(branch_part(branch)),
        };
        let cache = peer.join(".cache");
        fs::create_dir_all(&cache).with_context(|| format!("creating {}", cache.display()))?;
        let resolved = peer.canonicalize()?;
        let listing = git(repo, hooks, &["worktree", "list", "--porcelain", "-z"]).await?;
        let registered: Vec<_> = listing
            .split(char::from(0))
            .filter_map(|field| field.strip_prefix("worktree "))
            .filter_map(|path| {
                let path = Path::new(path);
                let name = path.file_name()?;
                (path.parent()?.canonicalize().ok()? == resolved).then_some(name)
            })
            .collect();
        for n in 1_u64.. {
            let name = n.to_string();
            if registered.contains(&std::ffi::OsStr::new(&name)) {
                continue;
            }
            let lock_path = cache.join(format!("{n}.lock"));
            let lock = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(&lock_path)
                .with_context(|| format!("opening {}", lock_path.display()))?;
            match lock.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => continue,
                Err(TryLockError::Error(error)) => {
                    return Err(error).with_context(|| format!("locking {}", lock_path.display()));
                }
            }
            let path = peer.join(&name);
            match clear_slot(&path) {
                Ok(true) => {
                    let _ = lock.set_modified(std::time::SystemTime::now());
                    clear_marked(&cache, &name);
                    return Ok((
                        path,
                        Self {
                            cache: cache.join(name),
                            lock,
                        },
                    ));
                }
                Ok(false) => {}
                Err(error) => eprintln!(
                    "could not clear worktree path {}: {error:#}",
                    path.display()
                ),
            }
        }
        unreachable!("worktree slot numbers exhausted")
    }
}

/// Check for worktrees of other repositories too. Git can remove its registration yet
/// leave a directory with open files on Windows, so a dangling gitfile isn't a checkout.
fn clear_slot(path: &Path) -> Result<bool> {
    let Some(entry) = entry_at(path)? else {
        return Ok(true);
    };
    if !entry.is_dir() {
        return Ok(false);
    }
    let marker = path.join(".git");
    if let Some(entry) = entry_at(&marker)? {
        if !entry.is_file() {
            return Ok(false);
        }
        let gitfile =
            fs::read_to_string(&marker).with_context(|| format!("reading {}", marker.display()))?;
        let Some(git_dir) = gitfile
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("gitdir: "))
        else {
            return Ok(false);
        };
        if entry_at(&path.join(git_dir))?.is_some() {
            return Ok(false);
        }
    }
    fs::remove_dir_all(path)?;
    Ok(true)
}

/// Moves the build trees named to clear before slot `number`'s next task (`<number>.clear`
/// beside its lock in the peer's caches folder `cache`, see
/// [`NumberedWorktree::clear_before_next_task`]) out of its saved caches, into the peer's trash
/// for housekeeping to remove: the task taking the slot starts without them, at once.
fn clear_marked(cache: &Path, number: &str) {
    let marker = cache.join(format!("{number}.clear"));
    let names = match fs::read_to_string(&marker) {
        Ok(names) => names,
        Err(error) if error.kind() == ErrorKind::NotFound => return,
        Err(error) => {
            eprintln!("could not read {}: {error}", marker.display());
            return;
        }
    };
    let slot = cache.join(number);
    for name in names
        .lines()
        .map(str::trim)
        .filter(|name| is_build_tree(name))
    {
        let tree = slot.join(name);
        if !tree.is_dir() {
            continue;
        }
        if trash_build_tree(&slot, name).is_err()
            && let Err(error) = fs::remove_dir_all(&tree)
        {
            eprintln!("could not clear build tree {}: {error}", tree.display());
        }
    }
    if let Err(error) = fs::remove_file(&marker) {
        eprintln!("could not remove {}: {error}", marker.display());
    }
}

/// A numbered worktree in an agent's worktrees folder (`<folder>/<peer>/<n>`), with the
/// build caches it keeps between tasks (`<folder>/<peer>/.cache/<n>`).
#[derive(Debug, Clone)]
pub struct NumberedWorktree {
    /// `folder/peer/n`.
    pub name: String,
    /// The shared folder's worktrees.
    pub folder: PathBuf,
    pub checkout: PathBuf,
    pub caches: PathBuf,
    lock: PathBuf,
    /// When a task last took it or left it.
    pub used: Option<std::time::SystemTime>,
}

impl NumberedWorktree {
    /// Whether a task works in it now.
    pub fn in_use(&self) -> bool {
        self.try_lock().is_none()
    }

    /// Its slot's lock, unless a task holds it: holding it keeps a task from taking the slot.
    pub(crate) fn try_lock(&self) -> Option<File> {
        let lock = OpenOptions::new().write(true).open(&self.lock).ok()?;
        lock.try_lock().ok()?;
        Some(lock)
    }

    /// When a task last took it or left it, as its lock says now.
    pub(crate) fn last_used(&self) -> Option<std::time::SystemTime> {
        fs::metadata(&self.lock)
            .and_then(|meta| meta.modified())
            .ok()
    }

    /// Bytes in its checkout and its build caches.
    pub fn size(&self) -> u64 {
        crate::resources::folder_size(&self.checkout)
            .saturating_add(crate::resources::folder_size(&self.caches))
    }

    /// Its build trees with the bytes each takes, largest first: those it keeps for its next
    /// task and, while a task works in it (`in_use`), those in its checkout. An idle slot's
    /// checkout is one a stopped agent left behind, whose files stay as they are.
    pub(crate) fn build_trees(&self, in_use: bool) -> Vec<(String, u64)> {
        let dirs = if in_use {
            vec![&self.checkout, &self.caches]
        } else {
            vec![&self.caches]
        };
        let mut names: Vec<&str> = Vec::new();
        for dir in &dirs {
            for name in root_caches_in(dir).unwrap_or_default() {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        let mut trees: Vec<(String, u64)> = names
            .into_iter()
            .map(|name| {
                let bytes = dirs.iter().fold(0u64, |bytes, dir| {
                    bytes.saturating_add(crate::resources::folder_size(&dir.join(name)))
                });
                (name.to_owned(), bytes)
            })
            .collect();
        trees.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        trees
    }

    /// Has its build tree `tree` (`target`, say) cleared before its next task, which starts
    /// without it: its caches passed their cap while a task worked in it. The trees to clear
    /// are named one a line beside its lock (`<n>.clear`).
    pub(crate) fn clear_before_next_task(&self, tree: &str) -> Result<()> {
        anyhow::ensure!(is_build_tree(tree), "{tree:?} isn't a build tree");
        let path = self.lock.with_extension("clear");
        let mut names: Vec<String> = match fs::read_to_string(&path) {
            Ok(names) => names.lines().map(str::to_owned).collect(),
            Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
            Err(error) => {
                return Err(error).with_context(|| format!("reading {}", path.display()));
            }
        };
        if !names.iter().any(|name| name == tree) {
            names.push(tree.to_owned());
        }
        crate::store::write_atomic(&path, (names.join("\n") + "\n").as_bytes())
    }

    /// Forgets the build trees to clear before its next task: its caches went whole.
    pub(crate) fn forget_clearing(&self) {
        let path = self.lock.with_extension("clear");
        if let Err(error) = fs::remove_file(&path)
            && error.kind() != ErrorKind::NotFound
        {
            eprintln!("could not remove {}: {error}", path.display());
        }
    }
}

fn subfolders(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut found: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .collect();
    found.sort();
    found
}

/// The numbered worktrees in an agent's worktrees folder `dir`, by folder, peer and number.
pub fn numbered_worktrees(dir: &Path) -> Vec<NumberedWorktree> {
    let mut found = Vec::new();
    for (folder_name, folder) in subfolders(dir) {
        let mut peers = Vec::new();
        for (name, peer) in subfolders(&folder) {
            if name == ".other" {
                // Worktrees on branches that aren't a peer's task's.
                for (branch, path) in subfolders(&peer) {
                    peers.push((format!(".other/{branch}"), path));
                }
            } else if !name.starts_with('.') {
                peers.push((name, peer));
            }
        }
        for (peer_name, peer) in peers {
            let cache = peer.join(".cache");
            let mut numbers = Vec::new();
            for entry in fs::read_dir(&cache).into_iter().flatten().flatten() {
                let name = entry.file_name();
                let Some(number) = name
                    .to_str()
                    .and_then(|name| name.strip_suffix(".lock"))
                    .and_then(|number| number.parse::<u64>().ok())
                else {
                    continue;
                };
                let used = entry.metadata().ok().and_then(|meta| meta.modified().ok());
                numbers.push((number, entry.path(), used));
            }
            numbers.sort_by_key(|(number, _, _)| *number);
            for (number, lock, used) in numbers {
                found.push(NumberedWorktree {
                    name: format!("{folder_name}/{peer_name}/{number}"),
                    folder: folder.clone(),
                    checkout: peer.join(number.to_string()),
                    caches: cache.join(number.to_string()),
                    lock,
                    used,
                });
            }
        }
    }
    found
}

/// Removes the build caches of the idle worktrees among `worktrees`, the least recently
/// used first, until `enough` says enough space is free. Returns the names of the worktrees
/// whose caches it removed.
pub(crate) fn remove_idle_caches(
    mut worktrees: Vec<NumberedWorktree>,
    mut enough: impl FnMut() -> bool,
) -> Vec<String> {
    worktrees.sort_by_key(|worktree| worktree.used);
    let mut removed = Vec::new();
    for worktree in worktrees {
        if enough() {
            break;
        }
        if !worktree.caches.is_dir() {
            continue;
        }
        // Holding the slot's lock keeps a task from taking it while its caches go.
        let Some(_lock) = worktree.try_lock() else {
            continue;
        };
        match fs::remove_dir_all(&worktree.caches) {
            Ok(()) => removed.push(worktree.name),
            Err(error) => eprintln!(
                "could not remove the build caches of worktree {}: {error}",
                worktree.name
            ),
        }
    }
    removed
}

/// The part of new file `path` that is a build or tool cache: its cache folder
/// (`scripts/__pycache__/`), or the file itself; none if it isn't in one. A folder named
/// like a cache that the base commit has (`tracked` says) is the project's own, but for the
/// model's temp folder: a new file there, which can hold unredacted output of the model's
/// commands, is left out by itself.
fn cache_part(path: &str, tracked: &dyn Fn(&str) -> bool) -> Option<String> {
    let parts: Vec<&str> = path.split('/').collect();
    let (dirs, name) = parts.split_at(parts.len() - 1);
    for (i, dir) in dirs.iter().enumerate() {
        let cache = CACHE_DIRS.contains(dir) || (i == 0 && uncommitted_root(dir));
        let folder = parts[..=i].join("/");
        if cache && !tracked(&folder) {
            return Some(format!("{folder}/"));
        }
        if i == 0 && is_temp_folder(dir) {
            return Some(path.to_owned());
        }
    }
    let name = name.first()?;
    (CACHE_FILES.contains(name) || CACHE_ENDINGS.iter().any(|e| name.ends_with(e)))
        .then(|| path.to_owned())
}

/// The paths in `git apply --numstat -z` output (both sides of a rename).
fn numstat_paths(listing: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut tokens = listing.split('\0');
    while let Some(token) = tokens.next() {
        let mut fields = token.splitn(3, '\t');
        let (Some(_), Some(_), Some(path)) = (fields.next(), fields.next(), fields.next()) else {
            continue;
        };
        if path.is_empty() {
            // A rename: the old and new paths follow.
            paths.extend(tokens.next().map(str::to_owned));
            paths.extend(tokens.next().map(str::to_owned));
        } else {
            paths.push(path.to_owned());
        }
    }
    paths
}

/// One file's part of a patch: its text, from its `diff --git` line, the paths it changes from
/// and to (they differ in a rename), and what it does to the file.
struct FilePart<'a> {
    text: &'a str,
    old: String,
    new: String,
    created: bool,
    deleted: bool,
    /// The version of the file its work was made on, and its mode (its `index` line).
    old_blob: Option<String>,
    mode: Option<String>,
}

/// How a part of a patch merged onto work in a worktree meets it (see
/// [`Worktree::merge_work`]).
enum Overlap {
    /// Not in a way git can't merge.
    None,
    /// What it does is done there already: it deletes a file that is gone, or renames one as
    /// the work there did.
    Done,
    /// It deletes a file the work there changed.
    DeletedHere,
    /// It changes a file the work there deleted or renamed.
    GoneThere,
}

/// `patch`'s parts, one per file, `listing` its `git apply --numstat -z` output (which names
/// the file each leaves); none if they can't be told apart.
fn file_parts<'a>(patch: &'a str, listing: &str) -> Option<Vec<FilePart<'a>>> {
    let mut starts = Vec::new();
    let mut at = 0;
    for line in patch.split_inclusive('\n') {
        if line.starts_with("diff --git ") {
            starts.push(at);
        }
        at += line.len();
    }
    let paths = numstat_paths(listing);
    if starts.first() != Some(&0) || starts.len() != paths.len() {
        return None;
    }
    starts.push(patch.len());
    let mut parts = Vec::new();
    for (range, path) in starts.windows(2).zip(paths) {
        let text = &patch[range[0]..range[1]];
        let mut part = FilePart {
            text,
            old: path.clone(),
            new: path,
            created: false,
            deleted: false,
            old_blob: None,
            mode: None,
        };
        for line in text.lines().skip(1) {
            if ["@@", "--- ", "GIT binary patch", "Binary files "]
                .iter()
                .any(|start| line.starts_with(start))
            {
                break;
            }
            if line.starts_with("new file mode ") || line.starts_with("copy from ") {
                part.created = true;
            } else if let Some(old) = line.strip_prefix("rename from ") {
                // A quoted path is left to git.
                if old.starts_with('"') {
                    return None;
                }
                part.old = old.to_owned();
            } else if let Some(mode) = line.strip_prefix("deleted file mode ") {
                part.deleted = true;
                part.mode = Some(mode.trim().to_owned());
            } else if let Some(mode) = line.strip_prefix("old mode ") {
                part.mode = Some(mode.trim().to_owned());
            } else if let Some(index) = line.strip_prefix("index ") {
                let mut fields = index.split_whitespace();
                part.old_blob = fields
                    .next()
                    .and_then(|ids| ids.split("..").next())
                    .filter(|id| id.bytes().any(|b| b != b'0'))
                    .map(str::to_owned);
                if let Some(mode) = fields.next() {
                    part.mode = Some(mode.to_owned());
                }
            }
        }
        parts.push(part);
    }
    Some(parts)
}

/// The files and lines `git diff --check` output `report` says have conflict markers.
fn parse_markers(report: &str) -> Vec<Markers> {
    let mut found: Vec<Markers> = Vec::new();
    for line in report.lines() {
        let Some((path, line)) = line
            .strip_suffix(": leftover conflict marker")
            .and_then(|at| at.rsplit_once(':'))
        else {
            continue;
        };
        let Ok(line) = line.parse() else {
            continue;
        };
        match found.iter_mut().find(|m| m.path == path) {
            Some(m) => m.lines.push(line),
            None => found.push(Markers {
                path: path.to_owned(),
                lines: vec![line],
            }),
        }
    }
    found
}

/// `path` as Markdown code, its backticks and control characters replaced.
fn code(path: &str) -> String {
    let path: String = path
        .chars()
        .map(|c| match c {
            '`' => '\'',
            c if c.is_control() => '?',
            c => c,
        })
        .collect();
    format!("`{path}`")
}

/// Files that didn't merge cleanly, as Markdown: `a.txt`, `b.txt`.
pub fn conflicts_named(paths: &[String]) -> String {
    paths.iter().map(|p| code(p)).collect::<Vec<_>>().join(", ")
}

/// Files with conflict markers and their lines, as Markdown: `a.txt` (lines 1, 3, 5),
/// `b.txt` (line 2); the first 20 files with their first 10 lines, then how many more.
pub fn markers_named(found: &[Markers]) -> String {
    const FILES: usize = 20;
    const LINES: usize = 10;
    let mut named: Vec<String> = found
        .iter()
        .take(FILES)
        .map(|m| {
            let mut lines: Vec<String> = m.lines.iter().take(LINES).map(u32::to_string).collect();
            if m.lines.len() > LINES {
                lines.push(format!("and {} more", m.lines.len() - LINES));
            }
            let word = if m.lines.len() == 1 { "line" } else { "lines" };
            format!("{} ({word} {})", code(&m.path), lines.join(", "))
        })
        .collect();
    if found.len() > FILES {
        named.push(format!("and {} more files", found.len() - FILES));
    }
    named.join(", ")
}

/// Why a model step's task may not commit the changes `raw` lists (`git diff --raw
/// --no-renames -z` output) in its worktree `dir`, whose step names `named` as the files it
/// changes: every changed path, a deleted or new one too (so both paths of a rename or copy,
/// and a new hard link), checked as [`Workspace::check_write`] checks a file its model writes,
/// with the named files allowed in `.proofkin/` ([`Workspace::with_changes`]); and a symbolic
/// link or submodule, as a pull request round refuses them
/// ([`Worktree::stage_pull_changes`]), since a link is checked where it leads, not where it
/// is. A file earlier work applied there changed in `.proofkin/`, as the steps that made it were
/// allowed to, is not refused when it is as that work left it (`inherited`, see
/// [`Worktree::apply_for_step`]): the step changed nothing in it. Such a file the step put
/// back as it was, though no longer in `raw`, is refused unless it is as that work left it
/// in `staged_now`, the files staged now among those. Empty if none is refused.
/// `raw` must name objects in full (`--no-abbrev`).
fn refused_changes(
    dir: &Path,
    named: &[String],
    inherited: &Inherited,
    raw: &str,
    staged_now: &BTreeMap<String, (String, String)>,
) -> Result<Vec<String>> {
    let workspace = Workspace::new(dir)?.with_changes(named);
    let mut refused = Vec::new();
    let mut seen = BTreeSet::new();
    let mut fields = raw.split_terminator('\0');
    while let Some(header) = fields.next() {
        let path = fields
            .next()
            .context("git didn't report the changed path")?;
        seen.insert(path);
        let parts: Vec<&str> = header.split_whitespace().collect();
        let staged = match parts.as_slice() {
            [_, _, _, _, status] if status.starts_with('D') => None,
            [_, mode, _, blob, _] => Some(((*mode).to_owned(), (*blob).to_owned())),
            _ => bail!("git reported a change it didn't describe: {header}"),
        };
        let as_left = inherited.get(path) == Some(&staged);
        if let Some(reason) = workspace.check_write(path).filter(|_| !as_left) {
            refused.push(reason);
        } else if matches!(parts.get(1), Some(&("120000" | "160000"))) {
            refused.push(format!(
                "{path} is a symbolic link or submodule, which a task may not commit"
            ));
        }
    }
    // One the step put back as it was before that work, deleting a file it added or undoing
    // its edit, is in `raw` no more, but the step changed it all the same.
    for (path, left) in inherited {
        if seen.contains(path.as_str()) || staged_now.get(path) == left.as_ref() {
            continue;
        }
        if let Some(reason) = workspace.check_write(path) {
            refused.push(reason);
        }
    }
    Ok(refused)
}

/// The arguments of `git ls-files -s -z` for `paths`, each taken as it is.
fn ls_staged_args(paths: &[String]) -> Vec<String> {
    let mut args = ["-c", "core.quotepath=off", "ls-files", "-s", "-z", "--"]
        .map(str::to_owned)
        .to_vec();
    args.extend(paths.iter().map(|path| format!(":(literal){path}")));
    args
}

/// Each file `git ls-files -s -z` lists in `listed`, by path, with its mode and blob.
fn staged_entries(listed: &str) -> Result<BTreeMap<String, (String, String)>> {
    let mut staged = BTreeMap::new();
    for entry in listed.split_terminator('\0') {
        let Some((info, path)) = entry.split_once('\t') else {
            bail!("git listed a staged file without its path: {entry}");
        };
        let mut info = info.split_whitespace();
        let (Some(mode), Some(blob)) = (info.next(), info.next()) else {
            bail!("git listed a staged file without its mode and blob: {entry}");
        };
        staged.insert(path.to_owned(), (mode.to_owned(), blob.to_owned()));
    }
    Ok(staged)
}

/// What `refused` says, for each file a model changed, that its task may not change it
/// ([`refused_changes`]): the first 20, then how many more, with control characters replaced.
pub(crate) fn refusals_said(refused: &[String]) -> Vec<String> {
    const SHOWN: usize = 20;
    let mut said: Vec<String> = refused
        .iter()
        .take(SHOWN)
        .map(|why| {
            why.chars()
                .map(|c| if c.is_control() { '?' } else { c })
                .collect()
        })
        .collect();
    if refused.len() > SHOWN {
        said.push(format!("and {} more", refused.len() - SHOWN));
    }
    said
}

/// What a task says when its model changed files that `refused` says, for each, it may not
/// change ([`refused_changes`]): none of its work is committed. It names them as
/// [`refusals_said`] does.
pub(crate) fn refused_work(refused: &[String]) -> String {
    format!(
        "the model changed files its task may not change, so none of its work was committed: {}",
        refusals_said(refused).join("; ")
    )
}

impl Worktree {
    /// Adds a worktree of `repo`'s current commit on `branch`, under the folder's `root`.
    pub async fn create(repo: &Path, root: &Path, branch: &str) -> Result<Self> {
        let hooks = root.join(".no-hooks");
        std::fs::create_dir_all(&hooks).with_context(|| format!("creating {}", hooks.display()))?;
        let revision = git(repo, &hooks, &["rev-parse", "--git-common-dir", "HEAD"]).await?;
        let mut lines = revision.lines();
        let (Some(common), Some(base), None) = (lines.next(), lines.next(), lines.next()) else {
            bail!("git did not report its common directory and base commit");
        };
        let git_lock = lock_of(repo, common)?;
        let guard = git_lock.lock().await;
        let (path, slot) = Slot::take(repo, root, &hooks, branch).await?;
        let path_arg = path.to_string_lossy().into_owned();
        git(
            repo,
            &hooks,
            &["worktree", "add", "-b", branch, &path_arg, base],
        )
        .await?;
        drop(guard);
        let mut wt = Self {
            repo: repo.to_owned(),
            git_lock,
            path,
            branch: branch.to_owned(),
            detached: false,
            base: base.to_owned(),
            hooks,
            slot,
            keep_caches: true,
            cache_warnings: Vec::new(),
            unfinished: None,
            handover: None,
            identity: None,
            head: StdMutex::new(base.to_owned()),
            folded: AtomicUsize::new(0),
            recovered: AtomicUsize::new(0),
            going: Arc::default(),
            step_changes: None,
            inherited: StdMutex::default(),
        };
        wt.restore_caches().await;
        Ok(wt)
    }

    /// [`Worktree::create`] on branch `branch`, or `branch-2`, `branch-3`… when an earlier
    /// task already has that name: task ids start again in each run of a CLI boss, so a
    /// resumed run can come back within the same second as the run before it. The path is
    /// still the lowest available slot for the peer, regardless of the branch's suffix.
    pub async fn create_unique(repo: &Path, root: &Path, branch: &str) -> Result<Self> {
        let mut n = 1;
        loop {
            let name = match n {
                1 => branch.to_owned(),
                n => format!("{branch}-{n}"),
            };
            match Self::create(repo, root, &name).await {
                Err(e) if n < 10 && format!("{e:#}").contains("already exists") => n += 1,
                created => return created,
            }
        }
    }

    /// Starts from the verified PR head, even if the local branch is absent or behind.
    /// The local branch is created or fast-forwarded only after a successful push.
    pub(crate) async fn for_pull_request(
        repo: &Path,
        root: &Path,
        branch: &str,
        head: &str,
    ) -> Result<Self> {
        let mut wt = Self::detached(repo, root, branch, head, true).await?;
        wt.restore_caches().await;
        Ok(wt)
    }

    /// The commit and repository-relative folder for a task running in the share itself.
    pub(crate) async fn check_base(repo: &Path) -> Result<(String, PathBuf)> {
        let info = git(
            repo,
            Path::new(".no-hooks"),
            &["rev-parse", "--show-prefix", "HEAD^{commit}"],
        )
        .await?;
        let mut lines = info.lines();
        let (Some(prefix), Some(commit), None) = (lines.next(), lines.next(), lines.next()) else {
            bail!("git did not report the folder and starting commit");
        };
        Ok((commit.to_owned(), PathBuf::from(prefix)))
    }

    /// The branch the checkout at `dir` is on (`HEAD` when detached), and its commit.
    pub(crate) async fn head_of(dir: &Path) -> Result<(String, String)> {
        let hooks = Path::new(".no-hooks");
        let branch = git(dir, hooks, &["rev-parse", "--abbrev-ref", "HEAD"]).await?;
        let commit = git(dir, hooks, &["rev-parse", "HEAD^{commit}"]).await?;
        Ok((branch.trim().to_owned(), commit.trim().to_owned()))
    }

    /// A clean checkout for one check, with no task files or saved build caches.
    pub(crate) async fn for_check(repo: &Path, root: &Path, base: &str) -> Result<Self> {
        Self::detached(repo, root, "check-baseline", base, false).await
    }

    /// The commit branch `branch` of the repository at `repo` is on: the local branch, else
    /// its `origin` remote's.
    pub(crate) async fn branch_commit(repo: &Path, root: &Path, branch: &str) -> Result<String> {
        if !branch_name_ok(branch) {
            bail!("'{branch}' isn't a branch name");
        }
        let hooks = root.join(".no-hooks");
        std::fs::create_dir_all(&hooks)?;
        for name in [branch.to_owned(), format!("origin/{branch}")] {
            let spec = format!("{name}^{{commit}}");
            let found = git(repo, &hooks, &["rev-parse", "--verify", "--quiet", &spec]).await;
            if let Ok(commit) = found {
                return Ok(commit.trim().to_owned());
            }
        }
        bail!("the folder's repository has no branch named '{branch}'")
    }

    /// A clean checkout of `base` for a lead session's turn to read (see
    /// [`crate::develop`]), with no task files or saved build caches.
    pub(crate) async fn for_reading(repo: &Path, root: &Path, base: &str) -> Result<Self> {
        Self::detached(repo, root, "lead", base, false).await
    }

    async fn detached(
        repo: &Path,
        root: &Path,
        branch: &str,
        head: &str,
        keep_caches: bool,
    ) -> Result<Self> {
        let hooks = root.join(".no-hooks");
        std::fs::create_dir_all(&hooks)?;
        let common = git(repo, &hooks, &["rev-parse", "--git-common-dir"]).await?;
        let git_lock = lock_of(repo, common.trim())?;
        let guard = git_lock.lock().await;
        let (path, slot) = Slot::take(repo, root, &hooks, branch).await?;
        let path_arg = path.to_string_lossy();
        git(
            repo,
            &hooks,
            &["worktree", "add", "--detach", &path_arg, head],
        )
        .await?;
        drop(guard);
        Ok(Self {
            repo: repo.to_owned(),
            git_lock,
            path,
            branch: branch.to_owned(),
            detached: true,
            base: head.to_owned(),
            hooks,
            slot,
            keep_caches,
            cache_warnings: Vec::new(),
            unfinished: None,
            handover: None,
            identity: None,
            head: StdMutex::new(head.to_owned()),
            folded: AtomicUsize::new(0),
            recovered: AtomicUsize::new(0),
            going: Arc::default(),
            step_changes: None,
            inherited: StdMutex::default(),
        })
    }

    /// Has its commits authored and committed as the folder's owner (see
    /// [`crate::authorship`]): with the email of the GitHub account `account` has for folder
    /// `share` when it has one, else their git identity; signed when their git signs.
    pub async fn commit_as_owner(&mut self, account: Option<&dyn OwnerAccount>, share: &str) {
        let settings = git_settings(&self.path).await;
        let github = match account {
            Some(account) => account.github_for(share).await,
            None => None,
        };
        self.identity = Some(settings.identity(github.as_ref()));
    }

    async fn identity(&self) -> CommitIdentity {
        match &self.identity {
            Some(identity) => identity.clone(),
            None => git_settings(&self.path).await.identity(None),
        }
    }

    /// [`Worktree::identity`], where nothing can be awaited.
    fn identity_blocking(&self) -> CommitIdentity {
        match &self.identity {
            Some(identity) => identity.clone(),
            None => git_settings_blocking(&self.path).identity(None),
        }
    }

    pub(crate) fn cache_warnings(&self) -> &[String] {
        &self.cache_warnings
    }

    fn cache_restore_failed(&mut self, cache: &str, error: impl std::fmt::Display) {
        let warning =
            format!("couldn't restore the build cache {cache} ({error:#}): building from scratch");
        eprintln!("{warning}");
        self.cache_warnings.push(warning);
    }

    async fn restore_caches(&mut self) {
        let caches = match root_caches_in(&self.slot.cache) {
            Ok(caches) => caches,
            Err(error) => {
                self.cache_restore_failed("for this worktree", error);
                return;
            }
        };
        if caches.is_empty() {
            return;
        }
        let base = git(
            &self.path,
            &self.hooks,
            &["ls-tree", "--name-only", "-z", &self.base],
        )
        .await;
        let base = match base {
            Ok(base) => base,
            Err(error) => {
                self.cache_restore_failed("for this worktree", error);
                return;
            }
        };
        for name in caches {
            let saved = self.slot.cache.join(name);
            let dest = self.path.join(name);
            let occupied = if tracks_cache(&base, name) {
                true
            } else {
                match entry_at(&dest) {
                    Ok(entry) => entry.is_some(),
                    Err(error) => {
                        self.cache_restore_failed(name, error);
                        continue;
                    }
                }
            };
            let moved = if occupied {
                trash_build_tree(&self.slot.cache, name)
            } else {
                retry_cache_rename(|| fs::rename(&saved, &dest)).await
            };
            if let Err(error) = moved {
                self.cache_restore_failed(name, error);
            }
        }
    }

    fn save_caches(&self) -> Result<()> {
        let mut caches = root_caches_in(&self.path)?;
        if caches.is_empty() {
            return Ok(());
        }
        let base = git_blocking(
            &self.path,
            &self.hooks,
            &["ls-tree", "--name-only", "-z", &self.base],
        )?;
        // A PR merge can bring tracked files into a cache-named folder after checkout.
        let paths: Vec<_> = caches
            .iter()
            .map(|name| {
                if cfg!(windows) {
                    format!(":(icase){name}")
                } else {
                    (*name).to_owned()
                }
            })
            .collect();
        let mut args = vec!["ls-files", "-z", "--"];
        args.extend(paths.iter().map(String::as_str));
        let index = git_blocking(&self.path, &self.hooks, &args)?;
        caches.retain(|name| !tracks_cache(&base, name) && !tracks_cache(&index, name));
        if !caches.is_empty() {
            fs::create_dir_all(&self.slot.cache)
                .with_context(|| format!("creating {}", self.slot.cache.display()))?;
        }
        for name in caches {
            let source = self.path.join(name);
            let saved = self.slot.cache.join(name);
            let save = || -> Result<()> {
                // A cold build may have finished after the old cache's lock cleared.
                if entry_at(&saved)?.is_some_and(|entry| entry.is_dir()) {
                    trash_build_tree(&self.slot.cache, name).with_context(|| {
                        format!("moving the old cache {} aside", saved.display())
                    })?;
                }
                fs::rename(&source, &saved)?;
                Ok(())
            };
            if let Err(error) = save() {
                eprintln!(
                    "could not save worktree cache {}: {error:#}",
                    source.display()
                );
            }
        }
        Ok(())
    }

    /// Merges the fetched base commit without committing, even on a fast-forward.
    /// `None`: that base is already an ancestor of the PR head.
    pub(crate) async fn merge_base(&self, base: &str) -> Result<Option<PendingMerge>> {
        let config = self.identity().await.config_args();
        let mut args: Vec<&str> = config.iter().map(String::as_str).collect();
        args.extend([
            "-c",
            "rerere.enabled=false",
            "merge",
            "--no-ff",
            "--no-commit",
            "--no-edit",
            "--no-autostash",
            base,
        ]);
        let result = git(&self.path, &self.hooks, &args).await;
        let conflicts = self.unmerged(None).await?;
        if conflicts.is_empty() {
            result?;
        }
        let head = git(
            &self.path,
            &self.hooks,
            &["rev-parse", "--verify", "--quiet", "MERGE_HEAD"],
        )
        .await;
        if conflicts.is_empty() && head.is_err() {
            return Ok(None);
        }
        if head?.trim() != base {
            bail!("Git didn't merge the expected base commit");
        }
        if !conflicts.is_empty() {
            // Snapshot Git's merge and its markers, without staging any restored caches.
            git(&self.path, &self.hooks, &["add", "-u"]).await?;
        }
        let tree = self.resolution_tree().await?;
        Ok(Some(PendingMerge { conflicts, tree }))
    }

    /// Brings a pull request worktree up to date with the fetched base commit, as GitHub's
    /// CI builds the head merged into its base: commits Git's merge on the head and starts
    /// the worktree's work from it. `None`: the head already has the base, or the merge
    /// conflicts and is left for a conflict update (the worktree stays at the head).
    pub(crate) async fn merge_base_first(
        &mut self,
        base: &str,
        message: &str,
    ) -> Result<Option<String>> {
        let Some(merge) = self.merge_base(base).await? else {
            return Ok(None);
        };
        if !merge.conflicts.is_empty() {
            git(&self.path, &self.hooks, &["merge", "--abort"]).await?;
            return Ok(None);
        }
        let commit = self.commit_merge(&merge.tree, base, message).await?;
        self.continue_from(&commit).await?;
        Ok(Some(commit))
    }

    /// Starts the worktree's work from `commit`, keeping the workspace as it is: after a
    /// merge commit, this ends the merge, and later changes are staged against it.
    pub(crate) async fn continue_from(&mut self, commit: &str) -> Result<()> {
        git(&self.path, &self.hooks, &["reset", "-q", commit]).await?;
        self.base = commit.to_owned();
        *self.head.get_mut().unwrap() = commit.to_owned();
        Ok(())
    }

    /// Puts the worktree's workspace and work at `commit`, as it is there.
    pub(crate) async fn reset_to(&mut self, commit: &str) -> Result<()> {
        git(&self.path, &self.hooks, &["reset", "-q", "--hard", commit]).await?;
        self.base = commit.to_owned();
        *self.head.get_mut().unwrap() = commit.to_owned();
        Ok(())
    }

    /// Merges the fetched base commit `base` into `on`, a commit a pull request's push is
    /// about to publish, right before the push (#2804): the worktree's work starts from the
    /// merge commit, with `message`, unless `on` has the base already or the merge conflicts
    /// (the worktree is at `on` then).
    pub(crate) async fn merge_base_into(
        &mut self,
        on: &str,
        base: &str,
        message: &str,
    ) -> Result<BaseMerge> {
        self.reset_to(on).await?;
        let Some(merge) = self.merge_base(base).await? else {
            return Ok(BaseMerge::Has);
        };
        if !merge.conflicts.is_empty() {
            git(&self.path, &self.hooks, &["merge", "--abort"]).await?;
            return Ok(BaseMerge::Conflicts(merge.conflicts));
        }
        let commit = self.commit_merge(&merge.tree, base, message).await?;
        self.continue_from(&commit).await?;
        Ok(BaseMerge::Merged(commit))
    }

    /// Whether `commit` is a plain merge of a commit of `base`, the fetched base commit, into
    /// `first` ([`Self::merge_base_into`]), or a chain of them, as tries that each merged the
    /// base's latest commit before they failed to open the pull request leave: each merge's
    /// first parent is `first` or the merge before it, its second is `base` or one of its
    /// ancestors, and it holds just what Git's merge of the two does. The worktree is at one
    /// of the chain's commits after.
    pub(crate) async fn is_plain_merge_on(
        &mut self,
        commit: &str,
        first: &str,
        base: &str,
    ) -> Result<bool> {
        // More merges than a step's tries to open its pull request make aren't its own.
        const MAX_MERGES: usize = 20;
        let mut at = commit.to_owned();
        for _ in 0..MAX_MERGES {
            let line = git(
                &self.path,
                &self.hooks,
                &["rev-list", "--parents", "-n", "1", &at],
            )
            .await?;
            let parents: Vec<String> = line.split_whitespace().skip(1).map(str::to_owned).collect();
            let [parent, merged] = &parents[..] else {
                return Ok(false);
            };
            if !self.is_ancestor(merged, base).await? {
                return Ok(false);
            }
            self.reset_to(parent).await?;
            let Some(merge) = self.merge_base(merged).await? else {
                return Ok(false);
            };
            let tree = git(
                &self.path,
                &self.hooks,
                &["rev-parse", "--verify", &format!("{at}^{{tree}}")],
            )
            .await?;
            git(&self.path, &self.hooks, &["merge", "--abort"]).await?;
            if !merge.conflicts.is_empty() || merge.tree != tree.trim() {
                return Ok(false);
            }
            if parent == first {
                return Ok(true);
            }
            at.clone_from(parent);
        }
        Ok(false)
    }

    /// Whether `commit` declares a Rust function `name` (`fn name`) in one of its `.rs` files.
    pub(crate) async fn declares_rust_fn(&self, commit: &str, name: &str) -> bool {
        let plain = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !plain {
            return false;
        }
        let pattern = format!("fn[[:space:]]+{name}");
        let args = [
            "grep",
            "-q",
            "-w",
            "-E",
            "-e",
            pattern.as_str(),
            commit,
            "--",
            "*.rs",
        ];
        git(&self.path, &self.hooks, &args).await.is_ok()
    }

    /// Settles a conflict in [`claims::CLAIMS_FILE`] where both sides only added claims,
    /// without a model: the merge keeps the merged `base` commit's file and moves the claims
    /// the head added to a claims file of their own, `<stem>.json` (see
    /// [`claims::move_added`]). Both files join the merge's snapshot, so the guard of
    /// [`Worktree::stage_resolution`] allows the new file, and the conflict leaves
    /// `merge.conflicts`. `None`: there was no such conflict, or a side did more than add.
    pub(crate) async fn settle_claims(
        &self,
        merge: &mut PendingMerge,
        base: &str,
        stem: &str,
    ) -> Result<Option<claims::MovedClaims>> {
        if !merge.conflicts.iter().any(|p| p == claims::CLAIMS_FILE) {
            return Ok(None);
        }
        let ancestor = git(&self.path, &self.hooks, &["merge-base", &self.base, base]).await?;
        let mut texts = Vec::new();
        for rev in [ancestor.trim(), self.base.as_str(), base] {
            let spec = format!("{rev}:{}", claims::CLAIMS_FILE);
            match git(&self.path, &self.hooks, &["cat-file", "blob", &spec]).await {
                Ok(text) => texts.push(text),
                Err(_) => return Ok(None),
            }
        }
        let listed = git(
            &self.path,
            &self.hooks,
            &[
                "ls-tree",
                "--name-only",
                "-z",
                &merge.tree,
                &format!("{}/", claims::CLAIMS_DIR),
            ],
        )
        .await?;
        let mut taken = HashSet::new();
        let mut files = HashSet::new();
        for path in listed.split('\0').filter(|p| p.ends_with(".json")) {
            files.insert(path.to_owned());
            if let Ok(text) = fs::read_to_string(self.path.join(path)) {
                taken.extend(claims::ids(&text));
            }
        }
        let Some(moved) = claims::move_added(&texts[0], &texts[1], &texts[2], stem, &taken, &files)
        else {
            return Ok(None);
        };
        fs::write(self.path.join(claims::CLAIMS_FILE), &texts[2])
            .with_context(|| format!("writing {}", claims::CLAIMS_FILE))?;
        let new = self.path.join(&moved.path);
        if let Some(dir) = new.parent() {
            fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        fs::write(&new, &moved.text).with_context(|| format!("writing {}", moved.path))?;
        git(
            &self.path,
            &self.hooks,
            &[
                "update-index",
                "--add",
                "--",
                claims::CLAIMS_FILE,
                &moved.path,
            ],
        )
        .await?;
        merge.tree = self.resolution_tree().await?;
        merge.conflicts.retain(|p| p != claims::CLAIMS_FILE);
        Ok(Some(moved))
    }

    /// The full message of commit `rev`.
    pub(crate) async fn commit_message(&self, rev: &str) -> Result<String> {
        git(&self.path, &self.hooks, &["log", "-1", "--format=%B", rev]).await
    }

    /// Stages the resolution on top of Git's merge rather than taking the model's index:
    /// the conflict markers left in it, and the files changed outside the conflicts, which
    /// stay out of it (the merge commit's guard).
    pub(crate) async fn stage_resolution(
        &self,
        merge: &PendingMerge,
    ) -> Result<(Vec<Markers>, Vec<String>)> {
        git(&self.path, &self.hooks, &["read-tree", &merge.tree]).await?;
        for chunk in merge.conflicts.chunks(32) {
            // A rename conflict can name paths already absent from both tree and workspace.
            // update-index accepts those paths and doesn't recurse into directories.
            let mut args = vec!["update-index", "--add", "--remove", "--"];
            args.extend(chunk.iter().map(String::as_str));
            git(&self.path, &self.hooks, &args).await?;
        }
        let outside = git(
            &self.path,
            &self.hooks,
            &["diff", "--name-only", "--no-renames", "-z"],
        )
        .await?;
        let outside = outside
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect();
        Ok((self.index_markers(None).await?, outside))
    }

    /// The files staged as changed since the worktree's base commit.
    pub(crate) async fn staged_changes(&self) -> Result<Vec<String>> {
        let paths = git(
            &self.path,
            &self.hooks,
            &[
                "diff",
                "--cached",
                "--name-only",
                "--no-renames",
                "-z",
                &self.base,
            ],
        )
        .await?;
        Ok(paths.split_terminator('\0').map(str::to_owned).collect())
    }

    /// The tracked files changed in the workspace since they were staged: new files, such as
    /// build caches, aren't.
    pub(crate) async fn unstaged_changes(&self) -> Result<Vec<String>> {
        let paths = git(
            &self.path,
            &self.hooks,
            &["diff", "--name-only", "--no-renames", "-z"],
        )
        .await?;
        Ok(paths.split_terminator('\0').map(str::to_owned).collect())
    }

    /// Moves the task branch to `base`, keeping its changes in the workspace. Like applying
    /// earlier work, this is a three-way merge. If Git can't prepare it, keep the old base.
    /// Once applying the merge to the checkout starts, errors are fatal. Only the task's branch
    /// moves, wherever the model left `HEAD` (see [`back_on_branch`]); the work the files lack
    /// is taken in before ([`Worktree::recover_work`]).
    pub(crate) async fn move_to(&mut self, base: String) -> Result<BaseMove> {
        let (index, before, tree, conflicts) = match self.prepare_move(&base).await {
            Ok(merge) => merge,
            Err(error) => return Ok(BaseMove::Kept(error)),
        };
        // The files in `.proofkin/` earlier work changed (#2795): each one the model left as
        // that work did is, on the new base, as git merges that work onto it. One whose merge
        // conflicts and that the step doesn't name, the step could commit neither resolved
        // nor not: the work stays where it is.
        let paths: Vec<String> = self.inherited.lock().unwrap().keys().cloned().collect();
        if let Err(error) = self.unresolvable(&conflicts, &paths) {
            return Ok(BaseMove::Kept(error));
        }
        let was = match self.staged_in(&index, &paths).await {
            Ok(was) => was,
            Err(error) => return Ok(BaseMove::Kept(error)),
        };
        let (path, hooks) = (self.path.clone(), self.hooks.clone());
        let branch = self.own_branch().map(str::to_owned);
        let own = self.head.lock().unwrap().clone();
        self.blocking(move || {
            ensure_free(&path, &hooks, branch.as_deref())?;
            back_on_branch(&path, &hooks, branch.as_deref(), &own)
        })
        .await
        .context("putting HEAD back on the task's branch")?;
        // Update from the staged snapshot so untracked caches stay in place. Move the branch
        // and real index, not the merged files, to the new base; checks see the result unstaged.
        index
            .git(&["read-tree", "-m", "-u", &before, &tree])
            .await?;
        let merged = self.staged_in(&index, &paths).await?;
        drop(index);
        git(&self.path, &self.hooks, &["reset", "-q", &base]).await?;
        for (path, left) in self.inherited.get_mut().unwrap().iter_mut() {
            if was.get(path) == left.as_ref() {
                *left = merged.get(path).cloned();
            }
        }
        *self.head.get_mut().unwrap() = base.clone();
        self.base = base;
        Ok(BaseMove::Moved(conflicts))
    }

    async fn prepare_move(
        &self,
        base: &str,
    ) -> Result<(IndexCopy<'_>, String, String, Vec<String>)> {
        let index = self.copy_index().await?;
        self.stage_without_caches(Some(&index)).await?;
        let before = index.git(&["write-tree"]).await?.trim().to_owned();
        let work = self
            .commit_pull_changes(&before, "Task work before updating its base")
            .await?;
        let args = [
            "merge-tree",
            "--write-tree",
            "--name-only",
            "-z",
            base,
            &work,
        ];
        let out = Command::from(git_command(&self.path, &self.hooks, &args))
            .kill_on_drop(true)
            .output()
            .await
            .context("running git")?;
        // Exit 1 with a tree means conflicts. Without a tree, keep Git's diagnostic.
        let has_tree = out.stdout.first().is_some_and(u8::is_ascii_hexdigit);
        let merged = if out.status.code() == Some(1) && has_tree {
            String::from_utf8_lossy(&out.stdout).into_owned()
        } else {
            git_output(&args, Ok(out))?
        };
        let mut fields = merged.split(char::MIN);
        let tree = fields
            .next()
            .map(str::trim)
            .filter(|tree| !tree.is_empty())
            .context("git didn't report the merged tree")?;
        let conflicts = fields
            .take_while(|path| !path.is_empty())
            .map(str::to_owned)
            .collect();
        Ok((index, before, tree.to_owned(), conflicts))
    }

    /// Stages workspace changes, not commits or index entries made by the model.
    pub(crate) async fn stage_pull_changes(
        &self,
        workspace: &Workspace,
        leave_alone: impl Fn(&str) -> bool,
    ) -> Result<(bool, Vec<Markers>)> {
        git(&self.path, &self.hooks, &["read-tree", &self.base]).await?;
        self.stage_without_caches_since(None, Some(self.base.clone()))
            .await?;
        let changes = git(
            &self.path,
            &self.hooks,
            &[
                "diff",
                "--cached",
                "--raw",
                "--no-renames",
                "-z",
                &self.base,
            ],
        )
        .await?;
        let mut changed = false;
        let mut raw = changes.split_terminator(char::from(0u8));
        while let Some(header) = raw.next() {
            let path = raw.next().context("git didn't report the changed path")?;
            if leave_alone(path) {
                // Restore both copies before checks, including deletions and staged additions.
                git(
                    &self.path,
                    &self.hooks,
                    &[
                        "--literal-pathspecs",
                        "restore",
                        "--source",
                        &self.base,
                        "--staged",
                        "--worktree",
                        "--",
                        path,
                    ],
                )
                .await
                .with_context(|| format!("leaving {path} unchanged for CI"))?;
                continue;
            }
            changed = true;
            if let Some(reason) = workspace.check_write(path) {
                bail!("the model cannot change {path}: {reason}");
            }
            if matches!(header.split_whitespace().nth(1), Some("120000" | "160000")) {
                bail!("the model cannot add a symbolic link or submodule at {path}");
            }
        }
        if !changed {
            return Ok((false, Vec::new()));
        }
        Ok((true, self.index_markers(None).await?))
    }

    /// Only the root lockfile may differ between the model's tree and the deps check's tree.
    pub(crate) async fn changed_outside_cargo_lock(
        &self,
        before: &str,
        after: &str,
    ) -> Result<bool> {
        Ok(!git(
            &self.path,
            &self.hooks,
            &[
                "diff",
                "--name-only",
                "--no-renames",
                "-z",
                before,
                after,
                "--",
                ":(exclude,top)Cargo.lock",
            ],
        )
        .await?
        .is_empty())
    }

    pub(crate) async fn resolution_tree(&self) -> Result<String> {
        Ok(git(&self.path, &self.hooks, &["write-tree"])
            .await?
            .trim()
            .to_owned())
    }

    /// The tree of `commit`.
    pub(crate) async fn tree_of(&self, commit: &str) -> Result<String> {
        let tree = format!("{commit}^{{tree}}");
        let tree = git(&self.path, &self.hooks, &["rev-parse", &tree]).await?;
        Ok(tree.trim().to_owned())
    }

    /// Whether `tree` has changes from the commit the round's work builds on.
    pub(crate) async fn changes_tree(&self, tree: &str) -> Result<bool> {
        Ok(self.tree_of(&self.base).await? != tree)
    }

    /// Commits exactly the verified tree on the pinned head, not any model commits.
    pub(crate) async fn commit_pull_changes(&self, tree: &str, message: &str) -> Result<String> {
        self.commit_pull_tree(tree, None, message).await
    }

    /// The pull request's own protected paths at the start of a round. Neither a provisional
    /// merge nor uncommitted work handed on by another worker may expand this list.
    pub(crate) async fn pull_proofkin_files(
        &self,
        base: Option<&str>,
        head: &str,
    ) -> Result<Vec<String>> {
        let Some(base) = base else {
            return Ok(Vec::new());
        };
        let paths = git(
            &self.path,
            &self.hooks,
            &[
                "diff",
                "--name-only",
                "--no-renames",
                "--no-ext-diff",
                "-z",
                &format!("{base}...{head}"),
                "--",
                ":(top,literal,icase).proofkin",
            ],
        )
        .await?;
        Ok(paths.split_terminator('\0').map(str::to_owned).collect())
    }

    /// What the pull request changes since it left `base`, the fetched base commit: the files
    /// it adds or changes, and the lines its diff adds (at most 20,000).
    pub(crate) async fn pull_request_change(&self, base: &str) -> Result<(Vec<String>, String)> {
        let range = format!("{base}...HEAD");
        let paths = git(
            &self.path,
            &self.hooks,
            &[
                "diff",
                "--name-only",
                "--no-renames",
                "--diff-filter=d",
                "-z",
                &range,
                "--",
            ],
        )
        .await?;
        let diff = git(
            &self.path,
            &self.hooks,
            &[
                "diff",
                "--no-renames",
                "--no-color",
                "--no-ext-diff",
                "--unified=0",
                &range,
                "--",
            ],
        )
        .await?;
        let added = diff
            .lines()
            .filter(|line| line.starts_with('+') && !line.starts_with("+++"))
            .take(20_000)
            .map(|line| &line[1..])
            .collect::<Vec<_>>()
            .join("\n");
        Ok((
            paths
                .split_terminator(char::from(0u8))
                .map(str::to_owned)
                .collect(),
            added,
        ))
    }

    /// `file` as `commit` has it: empty when it hasn't the file.
    pub(crate) async fn file_at(&self, commit: &str, file: &str) -> Result<String> {
        let spec = format!("{commit}:{file}");
        if git(&self.path, &self.hooks, &["cat-file", "-e", &spec])
            .await
            .is_err()
        {
            return Ok(String::new());
        }
        git(&self.path, &self.hooks, &["cat-file", "blob", &spec]).await
    }

    /// The files changed from commit `from` to commit `to`.
    pub(crate) async fn changed_files(&self, from: &str, to: &str) -> Result<Vec<String>> {
        let paths = git(
            &self.path,
            &self.hooks,
            &[
                "diff",
                "--name-only",
                "--no-renames",
                "--no-ext-diff",
                "--ignore-submodules=none",
                "-z",
                from,
                to,
                "--",
            ],
        )
        .await?;
        Ok(paths
            .split_terminator(char::from(0u8))
            .map(str::to_owned)
            .collect())
    }

    /// The files changed by a pull request update, relative to its pinned head.
    pub(crate) async fn pull_changed_files(&self, commit: &str) -> Result<Vec<String>> {
        let paths = git(
            &self.path,
            &self.hooks,
            &[
                "diff",
                "--name-only",
                "--no-renames",
                "-z",
                &self.base,
                commit,
                "--",
            ],
        )
        .await?;
        Ok(paths
            .split_terminator(char::from(0u8))
            .map(str::to_owned)
            .collect())
    }

    pub(crate) async fn commit_merge(
        &self,
        tree: &str,
        base: &str,
        message: &str,
    ) -> Result<String> {
        self.commit_pull_tree(tree, Some(base), message).await
    }

    async fn commit_pull_tree(
        &self,
        tree: &str,
        base: Option<&str>,
        message: &str,
    ) -> Result<String> {
        let identity = self.identity().await;
        let config = identity.config_args();
        let sign = identity.sign_arg();
        let mut args: Vec<&str> = config.iter().map(String::as_str).collect();
        args.extend(["commit-tree", tree, "-p", &self.base]);
        if let Some(base) = base {
            args.extend(["-p", base]);
        }
        args.extend([sign.as_str(), "-m", message]);
        Ok(git(&self.path, &self.hooks, &args).await?.trim().to_owned())
    }

    /// Creates or fast-forwards the local branch after a successful push. Fetch refuses
    /// to update checked-out branches.
    pub(crate) async fn record_pull_commit(&self, commit: &str) -> Result<()> {
        let refspec = format!("{commit}:refs/heads/{}", self.branch);
        git(
            &self.repo,
            &self.hooks,
            &[
                "fetch",
                "-q",
                "--no-tags",
                "--no-write-fetch-head",
                ".",
                &refspec,
            ],
        )
        .await
        .map(drop)
    }

    /// Has what is left in the worktree committed to its branch with `message` if the
    /// worktree goes before its work was committed (its task was cancelled, or its agent
    /// stopped), so it can be looked at or gone on from. Build and tool caches stay out, as
    /// in [`Worktree::commit`], and so does all of it when the worktree holds a model step's
    /// work that [`Worktree::limit_to_step`] refuses.
    pub fn keep_unfinished(&mut self, message: String) {
        self.unfinished = Some(message);
    }

    /// Has the worktree hold a model step's work, whose step names `changes` (paths from its
    /// top) as the files it changes: before it commits that work ([`Worktree::commit`], or what
    /// is left as it goes), it checks every file the work changed, however the model changed it
    /// ([`Worktree::step_refusals`]), and commits none of it if one is refused (#2426).
    pub fn limit_to_step(&mut self, changes: &[String]) {
        self.step_changes = Some(changes.to_vec());
    }

    /// Has the worktree hand on what is left in it to `to`, as a patch from its base, if `to`
    /// was asked for it ([`Handover::ask`]) by the time the worktree goes: a pull request
    /// round's work, when its step moves to another peer while the round runs (#1600). Build
    /// and tool caches stay out, as in [`Worktree::commit`].
    pub(crate) fn hand_on(&mut self, to: Arc<Handover>) {
        self.handover = Some(to);
    }

    /// The worktree has the unfinished work it was handed: gone with nothing left, it undid that,
    /// unless a stash made since has it (#4923).
    pub(crate) async fn took_up(&self) {
        if let Some(to) = &self.handover {
            let _ = to.took_up.set(TookUp {
                stashes: git(&self.path, &self.hooks, STASHES).await,
                files: self.snapshot().await,
            });
        }
    }

    /// What the stashes made since `took_up` have of the work handed to the worktree that the
    /// commit it keeps lacks. Another worktree's stash counts only for a file it has just as
    /// that work does. It blocks.
    fn stashed(&self, took_up: &TookUp) -> Result<Stashed> {
        fn read<'a>(what: &'a Result<String>, of: &str) -> Result<&'a str> {
            match what {
                Ok(read) => Ok(read),
                Err(error) => bail!("its {of} couldn't be read as it started: {error:#}"),
            }
        }
        let now = git_blocking(&self.path, &self.hooks, STASHES)?;
        if now.trim().is_empty() {
            return Ok(Stashed::Nothing);
        }
        let before: HashSet<&str> = read(&took_up.stashes, "stashes")?.lines().collect();
        let mut new = now
            .lines()
            .filter(|stash| !before.contains(stash))
            .peekable();
        if new.peek().is_none() {
            return Ok(Stashed::Nothing);
        }
        let handed = read(&took_up.files, "files")?;
        let paths = |args: &[&str]| {
            let paths = git_blocking(&self.path, &self.hooks, args)?;
            let paths = paths.split_terminator('\0').map(str::to_owned);
            anyhow::Ok(paths.collect::<BTreeSet<_>>())
        };
        let changed = |from: &str, to: &str| {
            paths(&["diff", "--name-only", "--no-renames", "-z", from, to, "--"])
        };
        let work = changed(&self.base, handed)?;
        let since = changed(handed, "HEAD")?;
        let kept = changed(&self.base, "HEAD")?;
        let (mut as_handed, mut stashed) = (BTreeSet::new(), BTreeSet::new());
        for stash in new {
            let mut fields = stash.splitn(3, '\t');
            let (Some(commit), Some(parents), Some(subject)) =
                (fields.next(), fields.next(), fields.next())
            else {
                bail!("git lists a stash as {stash:?}");
            };
            let own = stashed_on(subject, &self.branch);
            let mut parents = parents.split(' ');
            let mut has = vec![(
                changed(parents.next().unwrap_or_default(), commit)?,
                changed(handed, commit)?,
            )];
            // The new files of a stash with those are a commit of their own, its third parent.
            if let Some(new_files) = parents.nth(1) {
                let args = [
                    "ls-tree",
                    "-r",
                    "--name-only",
                    "--full-tree",
                    "-z",
                    new_files,
                ];
                has.push((paths(&args)?, changed(handed, new_files)?));
            }
            for (files, differ) in has {
                for file in files {
                    if !work.contains(&file) || !since.contains(&file) {
                        continue;
                    }
                    let same = !differ.contains(&file);
                    if same {
                        as_handed.insert(file.clone());
                    }
                    if same || own {
                        stashed.insert(file);
                    }
                }
            }
        }
        Ok(if stashed.is_empty() {
            Stashed::Nothing
        } else if !stashed.is_disjoint(&kept) {
            Stashed::Unclear
        } else if since.is_subset(&stashed) {
            Stashed::Rest
        } else if stashed == as_handed {
            Stashed::Files(stashed.into_iter().collect())
        } else {
            Stashed::Unclear
        })
    }

    /// Commits `files` as tree `handed` has them, on top of the commit the worktree keeps. They
    /// were checked as the worktree was handed them. It blocks.
    fn bring_back(&self, handed: &str, files: &[String], message: &str) -> Result<()> {
        let source = format!("--source={handed}");
        // A command line has a limit.
        for files in files.chunks(100) {
            let mut args = vec!["--literal-pathspecs", "restore", &source];
            args.extend(["--staged", "--worktree", "--"]);
            args.extend(files.iter().map(String::as_str));
            git_blocking(&self.path, &self.hooks, &args)?;
        }
        self.commit_staged(message)
    }

    /// What the worktree hands on to `to` of `left`, its commit's patch, given the work it took
    /// up: with the files of that work a stash has brought back, and nothing when it only has
    /// some of that work. When it can't be told whether all of that work is in it or was undone,
    /// it is handed on as what may lack some. It blocks.
    fn with_stashed(
        &self,
        to: &Handover,
        took_up: &TookUp,
        left: Option<String>,
        message: &str,
    ) -> Result<Option<String>> {
        let unclear = match self.stashed(took_up) {
            Ok(Stashed::Nothing) => {
                to.undid.store(left.is_none(), Ordering::SeqCst);
                return Ok(left);
            }
            Ok(Stashed::Rest) => return Ok(None),
            Ok(Stashed::Files(files)) => {
                let handed = took_up.files.as_deref().unwrap_or_default();
                match self.bring_back(handed, &files, message) {
                    Ok(()) => return commit_patch(&self.path, &self.hooks, &self.base),
                    Err(error) => error.context("bringing back what it stashed"),
                }
            }
            Ok(Stashed::Unclear) => anyhow::anyhow!("it changed files it also stashed"),
            Err(error) => error,
        };
        eprintln!(
            "what is left in {} may lack some of the unfinished work it was handed, which is kept \
             too: {unclear:#}",
            self.path.display()
        );
        to.may_lack.store(left.is_some(), Ordering::SeqCst);
        Ok(left)
    }

    /// Has the worktree hand on, as what is left in it, the work committed as `commit` since
    /// `from`: a round's checked work, which it hasn't pushed (#4476).
    pub(crate) async fn hand_on_commit(
        &mut self,
        to: Arc<Handover>,
        from: &str,
        commit: &str,
    ) -> Result<()> {
        self.reset_to(commit).await?;
        self.base = from.to_owned();
        self.hand_on(to);
        Ok(())
    }

    /// Applies `patch` to the worktree's files, as [`Self::apply_for_step`] does for a task whose
    /// step names no file it changes.
    pub async fn apply(&self, patch: &str) -> Result<Applied> {
        self.apply_for_step(patch, &[]).await
    }

    /// Applies `patch` to the worktree's files. Refused if it would create a symlink
    /// or write any file a task's model may not write (credentials, git hooks and
    /// config, editor tasks, agent settings, and files in a repository's `.proofkin/` but
    /// those among `made_by`, the files the steps that made the patch name as files they
    /// change, along the chain of earlier work it holds), so a peer can't plant them by patch.
    /// The plan allowed those steps to change those files, so the step that starts from their
    /// work needn't name them too (#2795); it may commit them only as that work left them
    /// unless it names them itself ([`Worktree::limit_to_step`]).
    /// A patch that doesn't apply as it is (the repository moved on since its work was made)
    /// is merged onto the worktree's commit with git's three-way merge, from the versions of
    /// the files it was made on: files that don't merge cleanly keep conflict markers, and
    /// are listed.
    pub async fn apply_for_step(&self, patch: &str, made_by: &[String]) -> Result<Applied> {
        self.apply_with(patch, made_by, false).await
    }

    /// Applies `patch` as [`Self::apply_for_step`] does, before anything else changed in the
    /// worktree, but whole or not at all: when it is refused, doesn't apply or would leave
    /// conflicts, every file it changes is put back as the worktree's commit has it (#4837), and
    /// the inner result says why. It fails when they can't be put back: no task may go on in the
    /// worktree then, and what is left in it isn't kept as a task's unfinished work.
    pub(crate) async fn apply_whole(
        &mut self,
        patch: &str,
        made_by: &[String],
    ) -> Result<Result<()>> {
        let error = match self.apply_for_step(patch, made_by).await {
            Ok(applied) if applied.conflicts.is_empty() => return Ok(Ok(())),
            Ok(applied) => anyhow::anyhow!(
                "it conflicts with the repository as it is now in {}",
                conflicts_named(&applied.conflicts)
            ),
            Err(error) => error,
        };
        if let Err(undoing) = self.undo_patch(patch).await {
            self.unfinished = None;
            return Err(undoing.context(format!(
                "couldn't put back the files changed by a patch that doesn't apply ({error:#})"
            )));
        }
        Ok(Err(error))
    }

    async fn undo_patch(&self, patch: &str) -> Result<()> {
        git(
            &self.path,
            &self.hooks,
            &["reset", "-q", "--hard", &self.base],
        )
        .await?;
        self.inherited.lock().unwrap().clear();
        let file = self.path.with_extension("undone.patch");
        std::fs::write(&file, patch)?;
        let file_arg = file.to_string_lossy().into_owned();
        let args = ["apply", "--numstat", "-z", &file_arg];
        let listing = git(&self.path, &self.hooks, &args).await;
        let _ = std::fs::remove_file(&file);
        // One git can't read changed nothing.
        let Ok(listing) = listing else {
            return Ok(());
        };
        let mut paths = numstat_paths(&listing);
        // One outside the worktree was refused before anything changed.
        paths.retain(|path| {
            let mut parts = Path::new(path).components();
            parts.all(|part| matches!(part, std::path::Component::Normal(_)))
        });
        // A few at a time: a command line has a length limit.
        for chunk in paths.chunks(100) {
            let mut args = vec!["--literal-pathspecs", "clean", "-fdqx", "--"];
            args.extend(chunk.iter().map(String::as_str));
            git(&self.path, &self.hooks, &args).await?;
        }
        Ok(())
    }

    /// Merges `patch`, another step's work, onto the worktree's files after the work already
    /// in them, which isn't committed: a fan-in's, which starts from the first step it applies
    /// and merges the others' onto it, in order (#2309). As [`Worktree::apply_for_step`] does,
    /// with the same refusals, but `made_by` names the files that step and the chain of
    /// earlier work in its patch name, and git's three-way merge takes the work there as
    /// ours. `shared` is the earlier work `patch` builds on that is there already (an earlier
    /// step's both build on), both made from the worktree's commit: only what `patch` adds to
    /// it is merged, from the files as `shared` leaves them, so that work isn't merged twice.
    /// When either doesn't apply to that commit as it is, all of `patch` is merged.
    ///
    /// Git merges neither a deletion of a file the work there changed, nor a change to a file
    /// it deleted or renamed, three ways: each such file is left in the worktree as the side that
    /// changed it has it (the work merged: made from the version its work was made on) and listed
    /// in [`Applied::deleted`] and with the conflicts, for the model. A deletion of a file that
    /// is gone already, or a rename both made, is done.
    pub async fn merge_work(
        &self,
        patch: &str,
        shared: Option<&str>,
        made_by: &[String],
    ) -> Result<Applied> {
        let own = match shared {
            Some(shared) => self.added_to(shared, patch).await?,
            None => patch.to_owned(),
        };
        if own.trim().is_empty() {
            return Ok(Applied::default());
        }
        let file = self.path.with_extension("joined.patch");
        std::fs::write(&file, &own)?;
        let listing = self.refusals(&own, &file.to_string_lossy(), made_by).await;
        let _ = std::fs::remove_file(&file);
        let (listing, inherited) = listing?;
        let Some(parts) = file_parts(&own, &listing) else {
            return self.apply_with(&own, made_by, true).await;
        };
        let mut rest = String::new();
        let mut deleted = Vec::new();
        let mut theirs = Vec::new();
        for part in &parts {
            match self.overlap(part).await? {
                Overlap::None => rest.push_str(part.text),
                Overlap::Done => {}
                Overlap::DeletedHere => deleted.push(Deleted {
                    path: part.old.clone(),
                    left: part.old.clone(),
                    by_merged: true,
                }),
                Overlap::GoneThere => {
                    deleted.push(Deleted {
                        path: part.old.clone(),
                        left: part.new.clone(),
                        by_merged: false,
                    });
                    theirs.push(part);
                }
            }
        }
        // Made before anything changes, so that nothing does if they can't be.
        let versions = self.versions_of(&theirs).await?;
        let mut applied = if rest.trim().is_empty() {
            Applied::default()
        } else {
            self.apply_with(&rest, made_by, true).await?
        };
        if let Some(index) = versions {
            let mut args = vec!["checkout-index", "-f", "--"];
            args.extend(theirs.iter().map(|part| part.new.as_str()));
            index.git(&args).await?;
        }
        for file in deleted {
            applied.merged = true;
            if !applied.conflicts.contains(&file.left) {
                applied.conflicts.push(file.left.clone());
            }
            applied.deleted.push(file);
        }
        self.unresolvable(&applied.conflicts, &inherited)?;
        // As the merge left them all, those it checked out or left as they were too.
        self.remember_inherited(&inherited).await?;
        Ok(applied)
    }

    /// Fails when one of `conflicts`, files merging earlier work left for the model, is one of
    /// `inherited`, in `.proofkin/`, that the worktree's step doesn't name as a file it changes
    /// ([`Worktree::limit_to_step`]): the step could commit neither its resolution nor its
    /// markers (#2795), so it fails before its model starts, saying what to name.
    fn unresolvable(&self, conflicts: &[String], inherited: &[String]) -> Result<()> {
        let Some(named) = &self.step_changes else {
            return Ok(());
        };
        let workspace = Workspace::new(&self.path)?.with_changes(named);
        let stuck: Vec<String> = conflicts
            .iter()
            .filter(|path| inherited.contains(path) && workspace.check_write(path).is_some())
            .map(|path| code(path))
            .collect();
        if stuck.is_empty() {
            return Ok(());
        }
        bail!(
            "merging the earlier work left conflicts in {}, in .proofkin/, which this step \
             doesn't name as a file it changes, so it may not resolve them: name each as a \
             file the step changes, and run it again",
            stuck.join(", ")
        )
    }

    /// How `part` of a patch merged onto the work in the worktree meets it: whether it deletes a
    /// file that work changed, or changes one it no longer has, which git can't merge.
    async fn overlap(&self, part: &FilePart<'_>) -> Result<Overlap> {
        if part.created {
            return Ok(Overlap::None);
        }
        let has = |path: &str| std::fs::symlink_metadata(self.path.join(path)).is_ok();
        if part.deleted {
            if !has(&part.old) {
                return Ok(Overlap::Done);
            }
            let Some(blob) = &part.old_blob else {
                return Ok(Overlap::None);
            };
            let now = git(&self.path, &self.hooks, &["hash-object", "--", &part.old]).await?;
            return Ok(if now.trim().starts_with(blob.as_str()) {
                Overlap::None
            } else {
                Overlap::DeletedHere
            });
        }
        if has(&part.old) {
            return Ok(Overlap::None);
        }
        Ok(match (&part.old_blob, has(&part.new)) {
            // A rename that changes nothing in the file, made there too.
            (None, true) if part.old != part.new => Overlap::Done,
            (Some(_), false) => Overlap::GoneThere,
            _ => Overlap::None,
        })
    }

    /// The versions of the files `parts` change, as they leave them, made from the versions
    /// their work was made on, in an index of their own; none without parts. Fails when the
    /// repository lacks one of those versions.
    async fn versions_of(&self, parts: &[&FilePart<'_>]) -> Result<Option<IndexCopy<'_>>> {
        if parts.is_empty() {
            return Ok(None);
        }
        let index = IndexCopy {
            worktree: self,
            path: std::path::absolute(self.path.with_extension("theirs.index"))?,
        };
        index.git(&["read-tree", "--empty"]).await?;
        let mut patch = String::new();
        for part in parts {
            let blob = part.old_blob.as_deref().unwrap_or_default();
            let made_on = format!("{blob}^{{blob}}");
            let blob = git(
                &self.path,
                &self.hooks,
                &["rev-parse", "--verify", "-q", &made_on],
            )
            .await
            .with_context(|| {
                format!(
                    "merging {}: the version its work was made on isn't in this repository",
                    part.old
                )
            })?;
            let mode = part.mode.as_deref().unwrap_or("100644");
            let entry = format!("{mode},{},{}", blob.trim(), part.old);
            index
                .git(&["update-index", "--add", "--cacheinfo", &entry])
                .await?;
            patch.push_str(part.text);
        }
        let file = self.path.with_extension("theirs.patch");
        std::fs::write(&file, &patch)?;
        let file_arg = file.to_string_lossy().into_owned();
        let made = index
            .git(&["apply", "--cached", "--whitespace=nowarn", &file_arg])
            .await;
        let _ = std::fs::remove_file(&file);
        made.context("making the merged work's version of a file the work there no longer has")?;
        Ok(Some(index))
    }

    /// What `patch` adds to `shared`, both made from the worktree's commit, as a patch from
    /// the files `shared` leaves, whose versions the repository then has for a three-way
    /// merge; all of `patch` when either doesn't apply to that commit as it is.
    async fn added_to(&self, shared: &str, patch: &str) -> Result<String> {
        let from = self.tree_with(shared, "shared").await?;
        let to = self.tree_with(patch, "joined").await?;
        let (Some(from), Some(to)) = (from, to) else {
            return Ok(patch.to_owned());
        };
        let args = [
            "diff",
            "--binary",
            "--full-index",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            &from,
            &to,
            "--",
        ];
        git(&self.path, &self.hooks, &args).await
    }

    /// The tree of the worktree's commit with `patch` applied, made in an index of its own
    /// (`name` names its files), if it applies as it is. Neither the worktree's files nor its
    /// own index change.
    async fn tree_with(&self, patch: &str, name: &str) -> Result<Option<String>> {
        let file = self.path.with_extension(format!("{name}.patch"));
        std::fs::write(&file, patch)?;
        let file_arg = file.to_string_lossy().into_owned();
        let result = async {
            let index = IndexCopy {
                worktree: self,
                path: std::path::absolute(self.path.with_extension(format!("{name}.index")))?,
            };
            index.git(&["read-tree", &self.base]).await?;
            let args = ["apply", "--cached", "--whitespace=nowarn", &file_arg];
            if index.git(&args).await.is_err() {
                return Ok(None);
            }
            Ok(Some(index.git(&["write-tree"]).await?.trim().to_owned()))
        }
        .await;
        let _ = std::fs::remove_file(&file);
        result
    }

    /// [`Worktree::apply_for_step`]; with `over_work`, onto work in the worktree's files that
    /// isn't committed (see [`Worktree::merge_work`]).
    async fn apply_with(
        &self,
        patch: &str,
        made_by: &[String],
        over_work: bool,
    ) -> Result<Applied> {
        let file = self.path.with_extension("incoming.patch");
        std::fs::write(&file, patch)?;
        let file_arg = file.to_string_lossy().into_owned();
        let result = async {
            let (_, inherited) = self.refusals(patch, &file_arg, made_by).await?;
            let applied = if git(
                &self.path,
                &self.hooks,
                &["apply", "--whitespace=nowarn", &file_arg],
            )
            .await
            .is_ok()
            {
                Applied::default()
            } else {
                self.merge(patch, &file_arg, over_work)
                    .await
                    .context("applying the patch from the earlier step")?
            };
            self.unresolvable(&applied.conflicts, &inherited)?;
            self.remember_inherited(&inherited).await?;
            Ok(applied)
        }
        .await;
        let _ = std::fs::remove_file(&file);
        result
    }

    /// Fails if `patch` (in file `file_arg`) would create a symlink or write a file a task's
    /// model may not write (see [`Worktree::apply_for_step`]), where the files in `.proofkin/`
    /// among `made_by` may be written; else its `git apply --numstat -z` listing, and the
    /// files in `.proofkin/` it changes that only `made_by` allows.
    async fn refusals(
        &self,
        patch: &str,
        file_arg: &str,
        made_by: &[String],
    ) -> Result<(String, Vec<String>)> {
        if patch.lines().any(|l| {
            let l = l.trim_end();
            (l.starts_with("new file mode ") || l.starts_with("new mode ")) && l.ends_with("120000")
        }) {
            bail!("the patch creates a symbolic link, which tasks may not do");
        }
        let listing = git(
            &self.path,
            &self.hooks,
            &["apply", "--numstat", "-z", file_arg],
        )
        .await
        .context("reading the patch from the earlier step")?;
        let unnamed = Workspace::new(&self.path)?;
        let workspace = unnamed.clone().with_changes(made_by);
        let mut inherited = Vec::new();
        for path in numstat_paths(&listing) {
            if let Some(reason) = workspace.check_write(&path) {
                bail!("the patch may not change {path}: {reason}");
            }
            if unnamed.check_write(&path).is_some() {
                inherited.push(path);
            }
        }
        Ok((listing, inherited))
    }

    /// Remembers each of `paths`, files in `.proofkin/` that earlier work applied here changed,
    /// as it is in the worktree now (see [`Worktree::apply_for_step`]).
    async fn remember_inherited(&self, paths: &[String]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let index = self.copy_index().await?;
        index.git(&["add", "-A"]).await?;
        let mut staged = self.staged_in(&index, paths).await?;
        let mut inherited = self.inherited.lock().unwrap();
        for path in paths {
            inherited.insert(path.clone(), staged.remove(path));
        }
        Ok(())
    }

    /// Merges `patch` (in file `file_arg`), which doesn't apply as it is, onto the worktree's
    /// files (`git apply --3way`), leaving what it changed unstaged as a plain `git apply`
    /// does. Nothing changes if it can't be merged either. With `over_work`, the files have
    /// work that isn't committed (see [`Worktree::merge_work`]): a copy of the worktree's
    /// index holds it, so that git takes it as ours, and its own index stays as it is.
    async fn merge(&self, patch: &str, file_arg: &str, over_work: bool) -> Result<Applied> {
        let args = ["apply", "--3way", "--whitespace=nowarn", file_arg];
        let index = if over_work {
            let index = self.copy_index().await?;
            index.git(&["add", "-A"]).await?;
            Some(index)
        } else {
            None
        };
        let mut cmd = match &index {
            Some(index) => index.command(&args),
            None => Command::from(git_command(&self.path, &self.hooks, &args)),
        };
        cmd.kill_on_drop(true);
        let out = cmd
            .output()
            .await
            .context("running git (is it installed and on PATH?)")?;
        // It fails when files have conflicts too, having merged them: they are unmerged.
        let conflicts = self.unmerged(index.as_ref()).await?;
        if !out.status.success() && conflicts.is_empty() {
            if self.lacks_bases(patch).await? {
                bail!(
                    "it doesn't apply to the repository as it is now, and can't be merged onto \
                     it: the version it was made on isn't in this repository"
                );
            }
            bail!(
                "it doesn't apply to the repository as it is now, and merging it failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        if index.is_none() {
            git(&self.path, &self.hooks, &["reset", "-q"]).await?;
        }
        Ok(Applied {
            merged: true,
            conflicts,
            deleted: Vec::new(),
        })
    }

    /// The files with conflicts in the worktree's index, or in `index`, a copy of it.
    async fn unmerged(&self, index: Option<&IndexCopy<'_>>) -> Result<Vec<String>> {
        let args = ["diff", "--name-only", "--diff-filter=U", "-z"];
        let listed = match index {
            Some(index) => index.git(&args).await?,
            None => git(&self.path, &self.hooks, &args).await?,
        };
        Ok(listed
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// Whether this repository lacks a version of a file `patch` was made on (a blob its
    /// `index` lines name), which a three-way merge needs.
    async fn lacks_bases(&self, patch: &str) -> Result<bool> {
        let blobs: Vec<&str> = patch
            .lines()
            .filter_map(|l| l.strip_prefix("index "))
            .filter_map(|ids| ids.split("..").next())
            .filter(|old| old.bytes().any(|b| b != b'0'))
            .collect();
        if blobs.is_empty() {
            return Ok(false);
        }
        let list = self.path.with_extension("bases");
        std::fs::write(&list, blobs.join("\n") + "\n")?;
        let result = async {
            let args = ["cat-file", "--batch-check"];
            let mut cmd = Command::from(git_command(&self.path, &self.hooks, &args));
            cmd.stdin(std::fs::File::open(&list)?).kill_on_drop(true);
            let found = git_output(&args, cmd.output().await)?;
            anyhow::Ok(found.lines().any(|l| l.ends_with(" missing")))
        }
        .await;
        let _ = std::fs::remove_file(&list);
        result
    }

    /// Up to 30 changed paths since the task's base, including untracked files but not the
    /// model's temp folder.
    pub async fn diff_stat(&self) -> Result<String> {
        let index = self.copy_index().await?;
        let no_temp = format!(":(exclude,top,icase){TEMP_DIR}");
        // Mark new files intent-to-add, without putting their contents in Git's object store.
        index.git(&["add", "-N", "-A", "--", ".", &no_temp]).await?;
        index
            .git(&[
                "diff",
                "--stat=160",
                "--stat-count=30",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                &self.base,
                "--",
                ".",
                &no_temp,
            ])
            .await
    }

    /// The files what is left in the worktree changes since its base, as
    /// [`Worktree::hand_on`] would hand it on: build and tool caches stay out. Its own index
    /// stays as it is.
    pub async fn left_files(&self) -> Result<Vec<String>> {
        self.files_since(&self.base).await
    }

    /// The files what is left in the worktree changes since `merge`, with its conflicts still
    /// marked, was checked out in it: what its base brought in isn't the model's.
    pub(crate) async fn resolved_files(&self, merge: &PendingMerge) -> Result<Vec<String>> {
        self.files_since(&merge.tree).await
    }

    async fn files_since(&self, since: &str) -> Result<Vec<String>> {
        let index = self.copy_index().await?;
        index.git(&["add", "-A"]).await?;
        unstage_caches(&self.path, &self.hooks, Some(&index.path), since)?;
        let listed = index
            .git(&[
                "-c",
                "core.quotepath=off",
                "diff",
                "--cached",
                "--name-only",
                "-z",
                since,
                "--",
            ])
            .await?;
        Ok(listed
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect())
    }

    async fn copy_index(&self) -> Result<IndexCopy<'_>> {
        let own = git(
            &self.path,
            &self.hooks,
            &["rev-parse", "--git-path", "index"],
        )
        .await?;
        let index = IndexCopy {
            worktree: self,
            path: std::path::absolute(self.path.with_extension("index-copy"))?,
        };
        copy_keeping_mtime(&self.path.join(own.trim()), &index.path)
            .context("copying the worktree's index")?;
        Ok(index)
    }

    /// The conflict markers (`<<<<<<<`, `=======`, `>>>>>>>`) in what the task changed since
    /// the worktree's commit, committed or not and new files too, as `git diff --check` finds
    /// them, by file; empty if there are none. New files of build and tool caches don't
    /// count: they aren't committed (see [`Worktree::commit`]).
    pub async fn conflict_markers(&self) -> Result<Vec<Markers>> {
        // Everything is staged in a copy of the worktree's index, so new files count too
        // and its own index stays as it is.
        let index = self.copy_index().await?;
        index.git(&["add", "-A"]).await?;
        let mut found = self.index_markers(Some(&index.path)).await?;
        // The base commit's files and folders, read only if a file is named like a cache: one
        // it doesn't have is left out of the commit.
        if found
            .iter()
            .any(|m| cache_part(&m.path, &|_: &str| false).is_some())
        {
            let listing = git(
                &self.path,
                &self.hooks,
                &[
                    "-c",
                    "core.quotepath=off",
                    "ls-tree",
                    "-r",
                    "-t",
                    "-z",
                    "--name-only",
                    &self.base,
                ],
            )
            .await?;
            let known: std::collections::HashSet<&str> =
                listing.split('\0').filter(|p| !p.is_empty()).collect();
            found.retain(|m| {
                known.contains(m.path.as_str())
                    || cache_part(&m.path, &|f: &str| known.contains(f)).is_none()
            });
        }
        Ok(found)
    }

    async fn index_markers(&self, index: Option<&Path>) -> Result<Vec<Markers>> {
        let args = [
            "diff",
            "--cached",
            "--no-color",
            "--check",
            self.base.as_str(),
        ];
        let mut cmd = Command::from(git_command(&self.path, &self.hooks, &args));
        if let Some(index) = index {
            cmd.env("GIT_INDEX_FILE", index);
        }
        let out = cmd
            .kill_on_drop(true)
            .output()
            .await
            .context("running git")?;
        if !matches!(out.status.code(), Some(0..=3)) {
            bail!(
                "git diff failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(parse_markers(&String::from_utf8_lossy(&out.stdout)))
    }

    async fn stage_without_caches(&self, index: Option<&IndexCopy<'_>>) -> Result<Vec<String>> {
        self.stage_without_caches_since(index, None).await
    }

    /// Stages everything but the new files of build and tool caches, new since commit `from`
    /// (None: the runtime's last commit, so those in a commit the model made count as new).
    async fn stage_without_caches_since(
        &self,
        index: Option<&IndexCopy<'_>>,
        from: Option<String>,
    ) -> Result<Vec<String>> {
        let args = ["add", "-A"];
        match index {
            Some(index) => index.git(&args).await?,
            None => git(&self.path, &self.hooks, &args).await?,
        };
        let (path, hooks) = (self.path.clone(), self.hooks.clone());
        let index = index.map(|index| index.path.clone());
        let from = from.unwrap_or_else(|| self.head.lock().unwrap().clone());
        self.blocking(move || unstage_caches(&path, &hooks, index.as_deref(), &from))
            .await
            .context("leaving caches out of the commit")
    }

    /// Runs `job`, which works in the worktree, where it may block. A task cancelled meanwhile
    /// leaves it running: the worktree waits for it as it goes, before it keeps or removes
    /// anything, and a job that hasn't started by then never does.
    async fn blocking<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let going = Arc::clone(&self.going);
        tokio::task::spawn_blocking(move || {
            let going = going.lock().unwrap_or_else(PoisonError::into_inner);
            anyhow::ensure!(!*going, "its worktree is going");
            job()
        })
        .await
        .context("running git in the worktree")?
    }

    /// Whether there is work to commit, without changing the worktree's own index: what the
    /// model committed by itself counts too (see [`Worktree::commit`]), but for the caches it
    /// committed, which the commit leaves out once it folds the model's commits.
    pub(crate) async fn has_changes(&self) -> Result<bool> {
        let index = self.copy_index().await?;
        let head = self.head.lock().unwrap().clone();
        self.stage_without_caches_since(Some(&index), Some(head.clone()))
            .await?;
        let files = index
            .git(&["diff", "--cached", "--name-only", &head, "--"])
            .await?;
        Ok(!files.trim().is_empty())
    }

    /// Why the work in the worktree may not be committed, when it holds a model step's work
    /// ([`Worktree::limit_to_step`]): each file changed since the runtime's last commit,
    /// whether by the model's file tools, a shell command, Codex or a commit the model made by
    /// itself, checked as [`refused_changes`] checks it; empty if none is refused, or the
    /// worktree holds no step's work. Build and tool caches don't count, as they aren't
    /// committed, and the worktree's own index stays as it is.
    pub(crate) async fn step_refusals(&self) -> Result<Vec<String>> {
        if self.step_changes.is_none() {
            return Ok(Vec::new());
        }
        let index = self.copy_index().await?;
        let own = self.head.lock().unwrap().clone();
        self.stage_without_caches_since(Some(&index), Some(own))
            .await?;
        self.staged_refusals(&index).await
    }

    /// [`refused_changes`] of what `index` stages since the runtime's last commit, when the
    /// worktree holds a model step's work; empty otherwise.
    async fn staged_refusals(&self, index: &IndexCopy<'_>) -> Result<Vec<String>> {
        let Some(named) = &self.step_changes else {
            return Ok(Vec::new());
        };
        let own = self.head.lock().unwrap().clone();
        let raw = index
            .git(&[
                "diff",
                "--cached",
                "--raw",
                "--no-renames",
                "--no-abbrev",
                "-z",
                &own,
            ])
            .await?;
        let inherited = self.inherited.lock().unwrap().clone();
        let paths: Vec<String> = inherited.keys().cloned().collect();
        let staged_now = self.staged_in(index, &paths).await?;
        refused_changes(&self.path, named, &inherited, &raw, &staged_now)
    }

    /// The files of `paths` `index` stages, each with its mode and blob.
    async fn staged_in(
        &self,
        index: &IndexCopy<'_>,
        paths: &[String],
    ) -> Result<BTreeMap<String, (String, String)>> {
        if paths.is_empty() {
            return Ok(BTreeMap::new());
        }
        let args = ls_staged_args(paths);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        staged_entries(&index.git(&args).await?)
    }

    /// The work in the worktree as it is now, new files too and caches left out, as a tree,
    /// without changing the worktree's own index: two of them say which files changed in
    /// between (see [`Worktree::changed_between`]).
    pub(crate) async fn snapshot(&self) -> Result<String> {
        let index = self.copy_index().await?;
        self.stage_without_caches(Some(&index)).await?;
        Ok(index.git(&["write-tree"]).await?.trim().to_owned())
    }

    /// The files that differ between two of the worktree's [`Worktree::snapshot`]s.
    pub(crate) async fn changed_between(&self, before: &str, after: &str) -> Result<Vec<String>> {
        let paths = git(
            &self.path,
            &self.hooks,
            &[
                "diff",
                "--name-only",
                "--no-renames",
                "-z",
                before,
                after,
                "--",
            ],
        )
        .await?;
        Ok(paths
            .split_terminator(char::from(0u8))
            .map(str::to_owned)
            .collect())
    }

    /// Whether the worktree's work starts from a commit that contains `commit`.
    pub(crate) async fn contains(&self, commit: &str) -> Result<bool> {
        let common = git(&self.path, &self.hooks, &["merge-base", &self.base, commit]).await?;
        Ok(common.trim() == commit)
    }

    /// The full id of the commit that `named`, a full or abbreviated commit id, names, if
    /// that commit is `head` or one of its ancestors: on the branch whose head is `head`.
    /// None when `named` isn't a commit id or names no commit (or more than one) here.
    pub(crate) async fn commit_on(&self, named: &str, head: &str) -> Result<Option<String>> {
        let Some(full) = self.full_commit(named).await else {
            return Ok(None);
        };
        Ok(self.is_ancestor(&full, head).await?.then_some(full))
    }

    /// Whether `commit`, a full commit id, came after `earlier`, a full or abbreviated
    /// commit id: it isn't `earlier` or one of its ancestors. None when `earlier` isn't a
    /// commit id or names no commit (or more than one) here.
    pub(crate) async fn came_after(&self, commit: &str, earlier: &str) -> Result<Option<bool>> {
        let Some(earlier) = self.full_commit(earlier).await else {
            return Ok(None);
        };
        Ok(Some(!self.is_ancestor(commit, &earlier).await?))
    }

    /// The full id of the commit that `named`, a full or abbreviated commit id, names here.
    async fn full_commit(&self, named: &str) -> Option<String> {
        if !(4..=64).contains(&named.len()) || !named.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let commit = format!("{named}^{{commit}}");
        let full = git(
            &self.path,
            &self.hooks,
            &["rev-parse", "--verify", "--quiet", &commit],
        )
        .await
        .ok()?;
        Some(full.trim().to_owned())
    }

    /// Whether commit `ancestor` is `commit` or one of its ancestors.
    async fn is_ancestor(&self, ancestor: &str, commit: &str) -> Result<bool> {
        let args = ["merge-base", "--is-ancestor", ancestor, commit];
        let mut cmd = Command::from(git_command(&self.path, &self.hooks, &args));
        cmd.kill_on_drop(true);
        let out = cmd
            .output()
            .await
            .context("running git (is it installed and on PATH?)")?;
        match out.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => bail!(
                "git merge-base failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        }
    }

    /// Whether the task's patch changed manifest dependencies but left Cargo.lock as it was.
    pub(crate) async fn missing_cargo_lock_update(&self, commit: &GitCommit) -> Result<bool> {
        use crate::cargo_deps::{LOCK, dependencies_changed};

        let Some(head) = &commit.commit else {
            return Ok(false);
        };
        if !self.path.join(LOCK).is_file() || commit.files.iter().any(|f| f == LOCK) {
            return Ok(false);
        }
        let changes = git(
            &self.path,
            &self.hooks,
            &[
                "diff",
                "--name-status",
                "--no-renames",
                "-z",
                &self.base,
                head,
                "--",
                ":(glob)**/Cargo.toml",
            ],
        )
        .await?;
        let mut changes = changes.split_terminator('\0');
        while let Some(status) = changes.next() {
            let path = changes
                .next()
                .context("git didn't report the changed manifest")?;
            let manifest = |commit| format!("{commit}:{path}");
            let before = if status == "A" {
                String::new()
            } else {
                git(&self.path, &self.hooks, &["show", &manifest(&self.base)]).await?
            };
            let after = if status == "D" {
                String::new()
            } else {
                git(&self.path, &self.hooks, &["show", &manifest(head)]).await?
            };
            if dependencies_changed(&before, &after) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Commits everything the task changed but build and tool caches (see
    /// [`CACHE_DIRS`]: new files there stay out, listed in the record's `left_out`);
    /// returns the commit record and the patch (None if the task changed nothing or the
    /// patch is too large to send). Commits the model made by itself, though told not to,
    /// are folded into this one signed commit first (see [`Worktree::folded_note`]). When the
    /// worktree holds a model step's work ([`Worktree::limit_to_step`]), that work is checked
    /// in a copy of the index outside the worktree and committed from it, so processes the
    /// model left running can't add to it after the check; if the check refuses a file, it
    /// fails instead, naming each such file ([`refused_work`]), and commits nothing.
    pub async fn commit(&self, message: &str) -> Result<(GitCommit, Option<String>)> {
        let mut record = GitCommit {
            branch: self.branch.clone(),
            base: self.base.clone(),
            commit: None,
            files: Vec::new(),
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        };
        self.folded.store(0, Ordering::SeqCst);
        let folded = self
            .fold_model_commits()
            .await
            .context("folding the commits the model made by itself into one signed commit")?
            + self.recovered.swap(0, Ordering::SeqCst);
        record.left_out = self.stage_without_caches(None).await?;
        if git(
            &self.path,
            &self.hooks,
            &["diff", "--cached", "--name-only"],
        )
        .await?
        .trim()
        .is_empty()
        {
            return Ok((record, None));
        }
        // A step's work is checked in a copy of the index, out of reach of processes the model
        // left running, and committed from that copy: the commit holds what was checked.
        let checked = match &self.step_changes {
            Some(_) => {
                let index = self.copy_index().await?;
                let refused = self.staged_refusals(&index).await?;
                if !refused.is_empty() {
                    bail!("{}", refused_work(&refused));
                }
                Some(index)
            }
            None => None,
        };
        let identity = self.identity().await;
        let config = identity.config_args();
        let sign = identity.sign_arg();
        let mut args: Vec<&str> = config.iter().map(String::as_str).collect();
        args.extend(["commit", "--no-verify", "-q", &sign, "-m", message]);
        match &checked {
            Some(index) => index.git(&args).await?,
            None => git(&self.path, &self.hooks, &args).await?,
        };
        let commit = git(&self.path, &self.hooks, &["rev-parse", "HEAD"])
            .await?
            .trim()
            .to_owned();
        *self.head.lock().unwrap() = commit.clone();
        self.folded.store(folded, Ordering::SeqCst);
        let range = format!("{}..{commit}", self.base);
        record.files = git(&self.path, &self.hooks, &["diff", "--name-only", &range])
            .await?
            .lines()
            .map(str::to_owned)
            .collect();
        let patch = git(&self.path, &self.hooks, &["diff", "--binary", &range]).await?;
        record.patch_sha256 = Some(sha256_hex(patch.as_bytes()));
        record.commit = Some(commit);
        Ok((record, (patch.len() <= MAX_PATCH_BYTES).then_some(patch)))
    }

    /// Takes in the work of the task's model that its files lack (see [`missing_work`]), so that
    /// what is checked is what [`Worktree::commit`] commits; it folds the model's commits then.
    /// Files that don't merge keep conflict markers; it fails when they can't. Without such work,
    /// nothing changes.
    pub(crate) async fn recover_work(&self) -> Result<()> {
        let (path, hooks) = (self.path.clone(), self.hooks.clone());
        let branch = self.own_branch().map(str::to_owned);
        let own = self.head.lock().unwrap().clone();
        let missing = self
            .blocking(move || {
                ensure_free(&path, &hooks, branch.as_deref())?;
                let missing = missing_work(&path, &hooks, branch.as_deref(), &own);
                or_keep_left(&path, &hooks, branch.as_deref(), &own, missing)
            })
            .await?;
        if !missing.is_empty() {
            let folded = self.fold_model_commits().await?;
            self.recovered.fetch_add(folded, Ordering::SeqCst);
        }
        Ok(())
    }

    /// Undoes the commits the task's model made by itself, keeping what they changed in the
    /// workspace and the index, so the runtime's commit holds it: when `HEAD` isn't where the
    /// runtime left it, the task's branch goes back there with `git reset --soft`, wherever the
    /// model left `HEAD` (see [`back_on_branch`]), once the files have all of the model's work
    /// (see [`take_in_missing`]). Only git says so, never the model; the runtime's own commits
    /// stay. It fails, with the branch and the files as they were, when they can't have it all,
    /// or another worktree has the branch checked out. How many commits it undid, those of a
    /// branch the model switched to among them.
    async fn fold_model_commits(&self) -> Result<usize> {
        let own = self.head.lock().unwrap().clone();
        let at_head = ["rev-parse", "--verify", "HEAD^{commit}"];
        let head = git(&self.path, &self.hooks, &at_head).await?;
        let head = head.trim();
        let made: usize = if head == own {
            0
        } else {
            let range = format!("{own}..{head}");
            let made = git(&self.path, &self.hooks, &["rev-list", "--count", &range]).await?;
            made.trim()
                .parse()
                .with_context(|| format!("git counted the model's commits as '{}'", made.trim()))?
        };
        let (path, hooks) = (self.path.clone(), self.hooks.clone());
        let branch = self.own_branch().map(str::to_owned);
        let taken_in = self
            .blocking(move || {
                ensure_free(&path, &hooks, branch.as_deref())?;
                let taken_in = take_in_missing(&path, &hooks, branch.as_deref(), &own)?;
                back_on_branch(&path, &hooks, branch.as_deref(), &own)?;
                reset_branch(&path, &hooks, &own)?;
                Ok(taken_in)
            })
            .await
            .context("putting HEAD back on the task's branch")?;
        Ok(made + taken_in)
    }

    /// The branch its commits go on; None when it was made on none.
    fn own_branch(&self) -> Option<&str> {
        (!self.detached).then_some(self.branch.as_str())
    }

    /// What a task's result says when the last [`Worktree::commit`] folded commits the runtime
    /// didn't make into its one signed commit; None otherwise. Git doesn't say whether the model
    /// made them or they came with a branch it switched to, so neither does this.
    pub fn folded_note(&self) -> Option<String> {
        match self.folded.load(Ordering::SeqCst) {
            0 => None,
            1 => Some(
                "1 commit that the runtime didn't make was folded into the task's one signed \
                 commit: the model's own, though it was told not to commit, or one of a branch \
                 it switched to or merged."
                    .to_owned(),
            ),
            n => Some(format!(
                "{n} commits that the runtime didn't make were folded into the task's one signed \
                 commit: the model's own, though it was told not to commit, or those of a branch \
                 it switched to or merged."
            )),
        }
    }

    /// Commits what is left in the worktree but build and tool caches (see
    /// [`Worktree::keep_unfinished`]); the commit, None if nothing was left. Commits the model
    /// made by itself are folded into it, so the caches and temp files they hold aren't in the
    /// branch's history either. It is on the task's branch, wherever the model left `HEAD` (see
    /// [`back_on_branch`]), with the model's work the files lack (see [`take_in_missing`]); on one
    /// next to it (see [`left_branch`]) when another worktree has the task's checked out. When
    /// the worktree holds a model step's work that [`refused_changes`] refuses, it fails
    /// instead, commits nothing and takes the commits the model made by itself off the branch.
    /// It blocks.
    fn commit_left(&self, message: &str) -> Result<Option<String>> {
        let own = self.head.lock().unwrap().clone();
        // Without that work, the rest is still kept.
        if let Err(error) = take_in_missing(&self.path, &self.hooks, self.own_branch(), &own) {
            eprintln!(
                "could not keep all of the model's work in {}: {error:#}",
                self.path.display()
            );
        }
        let mut branch = self.own_branch().map(str::to_owned);
        if let Some(task) = &branch
            && let Err(taken) = ensure_free(&self.path, &self.hooks, Some(task))
        {
            let left = left_branch(&self.path, &self.hooks, task, None)?;
            eprintln!("the unfinished work goes on branch {left}: {taken:#}");
            branch = Some(left);
        }
        back_on_branch(&self.path, &self.hooks, branch.as_deref(), &own)?;
        unstage_caches(&self.path, &self.hooks, None, &own)?;
        if let Some(named) = &self.step_changes {
            let raw = git_blocking(
                &self.path,
                &self.hooks,
                &[
                    "diff",
                    "--cached",
                    "--raw",
                    "--no-renames",
                    "--no-abbrev",
                    "-z",
                    &own,
                ],
            )?;
            let inherited = self.inherited.lock().unwrap().clone();
            let staged_now = if inherited.is_empty() {
                BTreeMap::new()
            } else {
                let paths: Vec<String> = inherited.keys().cloned().collect();
                let args = ls_staged_args(&paths);
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                staged_entries(&git_blocking(&self.path, &self.hooks, &args)?)?
            };
            let refused = refused_changes(&self.path, named, &inherited, &raw, &staged_now)?;
            if !refused.is_empty() {
                git_blocking(&self.path, &self.hooks, &["reset", "--soft", "-q", &own])?;
                bail!("{}", refused_work(&refused));
            }
        }
        reset_branch(&self.path, &self.hooks, &own)?;
        let staged = git_blocking(
            &self.path,
            &self.hooks,
            &["diff", "--cached", "--name-only"],
        )?;
        if staged.trim().is_empty() {
            return Ok(None);
        }
        self.commit_staged(message)?;
        let commit = git_blocking(&self.path, &self.hooks, &["rev-parse", "HEAD"])?;
        Ok(Some(commit.trim().to_owned()))
    }

    /// Commits what is staged. It blocks.
    fn commit_staged(&self, message: &str) -> Result<()> {
        let identity = self.identity_blocking();
        let config = identity.config_args();
        let sign = identity.sign_arg();
        let mut args: Vec<&str> = config.iter().map(String::as_str).collect();
        args.extend(["commit", "--no-verify", "-q", &sign, "-m", message]);
        git_blocking(&self.path, &self.hooks, &args).map(drop)
    }

    /// Attaches `text` to `commit` as a note under [`NOTES_REF`].
    pub async fn note(&self, commit: &str, text: &str) -> Result<()> {
        self.note_under(NOTES_REF, commit, text).await
    }

    pub(crate) async fn note_under(&self, reference: &str, commit: &str, text: &str) -> Result<()> {
        let _lock = self.git_lock.lock().await;
        let file = self.path.with_extension("note");
        std::fs::write(&file, text)?;
        let file_arg = file.to_string_lossy().into_owned();
        let notes_ref = format!("--ref={reference}");
        let config = self.identity().await.config_args();
        let mut args: Vec<&str> = config.iter().map(String::as_str).collect();
        args.extend(["notes", &notes_ref, "add", "-f", "-F", &file_arg, commit]);
        let result = git(&self.path, &self.hooks, &args).await;
        let _ = std::fs::remove_file(&file);
        result.map(drop)
    }
}

/// Whether the stash with this `subject` was made on `branch`, or on none, as its worktree may
/// have been then. Older releases of git name only the last part of the branch.
fn stashed_on(subject: &str, branch: &str) -> bool {
    let on = (subject.strip_prefix("WIP on ")).or_else(|| subject.strip_prefix("On "));
    let last = branch.rsplit('/').next().unwrap_or(branch);
    on.is_some_and(|on| {
        [branch, last, "(no branch)"]
            .iter()
            .any(|name| (on.strip_prefix(name)).is_some_and(|rest| rest.starts_with(':')))
    })
}

/// A disposable copy of a worktree's index, so inspecting work never stages it for real.
struct IndexCopy<'a> {
    worktree: &'a Worktree,
    path: PathBuf,
}

impl IndexCopy<'_> {
    fn command(&self, args: &[&str]) -> Command {
        let wt = self.worktree;
        let mut cmd = Command::from(git_command(&wt.path, &wt.hooks, args));
        cmd.env("GIT_INDEX_FILE", &self.path).kill_on_drop(true);
        cmd
    }

    async fn git(&self, args: &[&str]) -> Result<String> {
        git_output(args, self.command(args).output().await)
    }
}

impl Drop for IndexCopy<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Copies the index `from` to `to` with `from`'s mtime. Git trusts an entry's stat data
/// unless the file changed no earlier than the index file's own mtime (a "racy" entry, which
/// it rehashes), so a copy with a fresh mtime would hide a same-size edit made in the tick
/// the index was written. The mtime is read from the handle the content is copied from, so
/// an index Git replaces meanwhile can't pair old content with a newer mtime.
fn copy_keeping_mtime(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut source = File::open(from)?;
    let modified = source.metadata()?.modified()?;
    let mut copy = File::create(to)?;
    std::io::copy(&mut source, &mut copy)?;
    copy.set_modified(modified)
}

/// Fails when a worktree of the repository other than `worktree` has `branch` checked out: a
/// commit or reset on it here would move that one's `HEAD` away from its index and files. Git
/// checks this when it switches branches, but not for `git symbolic-ref`. It blocks.
fn ensure_free(worktree: &Path, hooks: &Path, branch: Option<&str>) -> Result<()> {
    let Some(branch) = branch else {
        return Ok(());
    };
    let on_it = format!("branch refs/heads/{branch}");
    let here = worktree
        .canonicalize()
        .with_context(|| format!("resolving {}", worktree.display()))?;
    let listing = git_blocking(worktree, hooks, &["worktree", "list", "--porcelain", "-z"])?;
    for entry in listing.split("\0\0") {
        let mut fields = entry.split('\0');
        let Some(path) = fields
            .next()
            .and_then(|field| field.strip_prefix("worktree "))
        else {
            continue;
        };
        let (mut has_it, mut gone) = (false, false);
        for field in fields {
            has_it |= field == on_it;
            gone |= field.starts_with("prunable");
        }
        if has_it && !gone && !Path::new(path).canonicalize().is_ok_and(|at| at == here) {
            bail!("the task's branch {branch} is checked out in another worktree, {path}");
        }
    }
    Ok(())
}

/// A name for a branch next to `branch`, a task's own: `<branch>-left`, or that with `-2`,
/// `-3`… after it, the first that no branch has, or one at `commit` already. Housekeeping knows
/// it as a branch of that task. It blocks.
fn left_branch(
    worktree: &Path,
    hooks: &Path,
    branch: &str,
    commit: Option<&str>,
) -> Result<String> {
    let mut name = format!("{branch}{LEFT}");
    let mut n = 1;
    while let Some(at) = commit_at(worktree, hooks, &format!("refs/heads/{name}"))? {
        if Some(at.as_str()) == commit {
            break;
        }
        n += 1;
        name = format!("{branch}{LEFT}-{n}");
    }
    Ok(name)
}

/// Keeps the commits since `own` on `branch`, the task's own, and those a rebase under way
/// started from, on branches next to it (see [`left_branch`]): their names. It blocks.
fn keep_left(worktree: &Path, hooks: &Path, branch: &str, own: &str) -> Result<Vec<String>> {
    let mut tips = Vec::new();
    if let Some(state) = rebase_state(worktree, hooks)?
        && let Ok(rebased) = fs::read_to_string(state.join("orig-head"))
    {
        tips.extend(commit_at(worktree, hooks, rebased.trim())?);
    }
    let own_ref = format!("refs/heads/{branch}");
    if git_asked(worktree, hooks, &["symbolic-ref", "-q", &own_ref])?.is_none() {
        tips.extend(commit_at(worktree, hooks, &own_ref)?);
    }
    let mut args = vec!["merge-base", "--independent", own];
    args.extend(tips.iter().map(String::as_str));
    let mut kept = Vec::new();
    for tip in git_blocking(worktree, hooks, &args)?.lines() {
        if tip == own {
            continue;
        }
        let name = left_branch(worktree, hooks, branch, Some(tip))?;
        let reference = format!("refs/heads/{name}");
        git_blocking(worktree, hooks, &["update-ref", &reference, tip])?;
        kept.push(name);
    }
    Ok(kept)
}

/// `made`, unless it failed to read or take in the model's work that the files lack: then that
/// work is kept (see [`keep_left`]), and the error says where. It blocks.
fn or_keep_left<T>(
    worktree: &Path,
    hooks: &Path,
    branch: Option<&str>,
    own: &str,
    made: Result<T>,
) -> Result<T> {
    let (Err(error), Some(branch)) = (&made, branch) else {
        return made;
    };
    let why = match keep_left(worktree, hooks, branch, own) {
        Ok(kept) if kept.is_empty() => return made,
        Ok(kept) => format!(
            "the files lack commits of the model's, which are kept on branch {}",
            kept.join(" and ")
        ),
        Err(left) => format!("the files lack commits of the model's, not kept ({left:#})"),
    };
    Err(anyhow::anyhow!("{why}: {error:#}"))
}

/// Puts `HEAD` of `worktree` back on `branch`, its task's own, wherever the task's model left
/// it, and stages the files as they are, so that a soft reset there can follow: git refuses one
/// during a merge, and while the index has unmerged paths. No branch moves: one the model
/// switched to, or made `branch` a symbolic ref to, which the owner's repository has too, stays
/// where it is. Without a `branch`, `HEAD` is detached at commit `own` instead. It blocks.
fn back_on_branch(worktree: &Path, hooks: &Path, branch: Option<&str>, own: &str) -> Result<()> {
    quit_under_way(worktree, hooks)?;
    match branch {
        Some(branch) => {
            let branch = format!("refs/heads/{branch}");
            // A commit on a symbolic ref would move the branch it names.
            if git_asked(worktree, hooks, &["symbolic-ref", "-q", &branch])?.is_some() {
                git_blocking(worktree, hooks, &["update-ref", "--no-deref", &branch, own])?;
            }
            git_blocking(worktree, hooks, &["symbolic-ref", "HEAD", &branch])?;
        }
        None => {
            git_blocking(worktree, hooks, &["update-ref", "--no-deref", "HEAD", own])?;
        }
    }
    git_blocking(worktree, hooks, &["add", "-A"])?;
    Ok(())
}

/// Has the branch `worktree` is on at commit `own`, its index and files as they are: one the
/// model renamed or deleted is made again. It blocks.
fn reset_branch(worktree: &Path, hooks: &Path, own: &str) -> Result<()> {
    if commit_at(worktree, hooks, "HEAD")?.as_deref() != Some(own) {
        git_blocking(worktree, hooks, &["reset", "--soft", "-q", own])?;
    }
    Ok(())
}

/// What git printed, trimmed; None when it exits with 1, as it does when what it is asked for
/// isn't there or isn't so. It blocks.
fn git_asked(dir: &Path, hooks: &Path, args: &[&str]) -> Result<Option<String>> {
    let out = git_command(dir, hooks, args).output();
    if matches!(&out, Ok(out) if out.status.code() == Some(1)) {
        return Ok(None);
    }
    Ok(Some(git_output(args, out)?.trim().to_owned()))
}

/// The commit `rev` names, if it names one. It blocks.
fn commit_at(dir: &Path, hooks: &Path, rev: &str) -> Result<Option<String>> {
    let rev = format!("{rev}^{{commit}}");
    git_asked(dir, hooks, &["rev-parse", "--verify", "--quiet", &rev])
}

/// Where `worktree`'s git keeps `state`, if it is there: a worktree has a git directory of its
/// own. It blocks.
fn git_state(worktree: &Path, hooks: &Path, state: &str) -> Result<Option<PathBuf>> {
    let path = git_blocking(worktree, hooks, &["rev-parse", "--git-path", state])?;
    let path = worktree.join(path.trim_end_matches(['\r', '\n']));
    let there = path
        .try_exists()
        .with_context(|| format!("looking for {}", path.display()))?;
    Ok(there.then_some(path))
}

/// The state of the rebase under way in `worktree`, if any: `git am` keeps its own in
/// `rebase-apply` too, and isn't one. It blocks.
fn rebase_state(worktree: &Path, hooks: &Path) -> Result<Option<PathBuf>> {
    if let Some(state) = git_state(worktree, hooks, "rebase-merge")? {
        return Ok(Some(state));
    }
    if git_state(worktree, hooks, "rebase-apply/applying")?.is_some() {
        return Ok(None);
    }
    git_state(worktree, hooks, "rebase-apply")
}

/// Work of a task's model that the files in its worktree lack (see [`missing_work`]).
#[derive(Default)]
struct Missing {
    /// The changes, in order, each from one commit to another.
    changes: Vec<(String, String)>,
    /// How many of the model's commits those are.
    commits: usize,
    /// The commits of the uncommitted changes git put aside (`--autostash`), each with the file
    /// that names it: None for the ref `MERGE_AUTOSTASH`.
    autostashes: Vec<(String, Option<PathBuf>)>,
}

impl Missing {
    fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.autostashes.is_empty()
    }
}

/// The work of its task's model that the files in `worktree` lack: the commits on `branch`, the
/// task's own, since `own` that `HEAD` doesn't have, when the model switched away from them;
/// those a rebase under way has yet to replay, or has replayed and has yet to merge; and the
/// changes it hadn't committed when a merge or rebase under way put them aside. It blocks.
fn missing_work(worktree: &Path, hooks: &Path, branch: Option<&str>, own: &str) -> Result<Missing> {
    let count = |from: &str, to: &str| -> Result<usize> {
        let range = format!("{from}..{to}");
        let count = git_blocking(worktree, hooks, &["rev-list", "--count", &range])?;
        count.trim().parse().context("counting the model's commits")
    };
    let mut missing = Missing::default();
    if let Some(stash) = commit_at(worktree, hooks, "MERGE_AUTOSTASH")? {
        missing.autostashes.push((stash, None));
    }
    let mut rebased = None;
    if let Some(state) = rebase_state(worktree, hooks)? {
        let read = |name: &str| match fs::read_to_string(state.join(name)) {
            Ok(text) => Ok(Some(text.trim().to_owned())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => {
                Err(error).with_context(|| format!("reading {}", state.join(name).display()))
            }
        };
        rebased = read("orig-head")?;
        if let Some(todo) = read("git-rebase-todo")? {
            // First, as the commits still to replay may build on them.
            (missing.changes, missing.commits) = replayed_apart(worktree, hooks, &todo)?;
            for commit in picks_to_do(&todo) {
                let change = (format!("{commit}^"), commit.to_owned());
                missing.changes.push(change);
                missing.commits += 1;
            }
        } else if let Some(last) = &rebased
            && let Some(stopped) = commit_at(worktree, hooks, "REBASE_HEAD")?
            && stopped != *last
        {
            // Git's `apply` backend has no such list: every commit after the one it is at.
            missing.commits += count(&stopped, last)?;
            missing.changes.push((stopped, last.clone()));
        }
        if let Some(stash) = read("autostash")? {
            let file = state.join("autostash");
            missing.autostashes.push((stash, Some(file)));
        }
    }
    let Some(branch) = branch.map(|branch| format!("refs/heads/{branch}")) else {
        return Ok(missing);
    };
    // A symbolic ref has the commits of another branch.
    if git_asked(worktree, hooks, &["symbolic-ref", "-q", &branch])?.is_some() {
        return Ok(missing);
    }
    let Some(tip) = commit_at(worktree, hooks, &branch)? else {
        return Ok(missing);
    };
    let head = commit_at(worktree, hooks, "HEAD")?;
    if tip == own || head.as_ref() == Some(&tip) {
        return Ok(missing);
    }
    let has = |commit: &str, older: &str| -> Result<bool> {
        let args = ["merge-base", "--is-ancestor", older, commit];
        Ok(git_asked(worktree, hooks, &args)?.is_some())
    };
    if has(own, &tip)? {
        return Ok(missing);
    }
    // The rebase under way replays them.
    if let Some(rebased) = &rebased
        && has(rebased, &tip)?
    {
        return Ok(missing);
    }
    let shared = match &head {
        Some(head) => git_asked(worktree, hooks, &["merge-base", head, &tip])?,
        None => None,
    };
    let from = match shared {
        Some(shared) if has(&shared, own)? => shared,
        _ => own.to_owned(),
    };
    if from != tip {
        missing.commits += count(&from, &tip)?;
        missing.changes.push((from, tip));
    }
    Ok(missing)
}

/// The commits a rebase with `--rebase-merges` replayed on a side that `HEAD` of `worktree`
/// doesn't have, and that its `git-rebase-todo`, `todo`, has yet to go back to or merge: the
/// change each side makes, and how many commits they are. It blocks.
fn replayed_apart(
    worktree: &Path,
    hooks: &Path,
    todo: &str,
) -> Result<(Vec<(String, String)>, usize)> {
    let labels = labels_to_do(todo);
    if labels.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let head = commit_at(worktree, hooks, "HEAD")?.context("the rebase has no commit yet")?;
    let mut sides = Vec::new();
    for label in labels {
        // As git reads one: a commit it didn't replay has no label.
        let side = match commit_at(worktree, hooks, &format!("refs/rewritten/{label}"))? {
            Some(side) => Some(side),
            None => commit_at(worktree, hooks, label)?,
        };
        sides.push(side.with_context(|| {
            format!("the rebase under way has yet to merge {label}, which isn't there")
        })?);
    }
    let mut args = vec!["merge-base", "--independent", &head];
    args.extend(sides.iter().map(String::as_str));
    let listed = git_blocking(worktree, hooks, &args)?;
    let sides: Vec<&str> = listed.lines().filter(|side| *side != head).collect();
    if sides.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let mut changes = Vec::new();
    for side in &sides {
        let from = git_asked(worktree, hooks, &["merge-base", &head, side])?
            .with_context(|| format!("the rebase's commit {side} shares no history with HEAD"))?;
        changes.push((from, (*side).to_owned()));
    }
    let without = format!("^{head}");
    let mut args = vec!["rev-list", "--count", &without];
    args.extend(&sides);
    let commits = git_blocking(worktree, hooks, &args)?;
    let commits = commits.trim().parse().context("counting the commits")?;
    Ok((changes, commits))
}

/// The labels a rebase's `git-rebase-todo` has yet to go back to (`reset`) or merge (`merge`),
/// but those it has yet to make: their commits are in `HEAD` or still to replay.
fn labels_to_do(todo: &str) -> Vec<&str> {
    let (mut to_make, mut labels) = (Vec::new(), Vec::new());
    for line in todo.lines() {
        let mut words = line.split_whitespace().take_while(|word| *word != "#");
        let named: Vec<&str> = match words.next() {
            Some("label" | "l") => {
                to_make.extend(words.next());
                continue;
            }
            // `[new root]` is no label.
            Some("reset" | "t") => words.take(1).filter(|label| *label != "[new").collect(),
            Some("merge" | "m") => {
                let words: Vec<&str> = words.collect();
                match words.as_slice() {
                    ["-C" | "-c", _, merged @ ..] => merged.to_vec(),
                    _ => words,
                }
            }
            _ => continue,
        };
        labels.extend(named.into_iter().filter(|label| !to_make.contains(label)));
    }
    labels
}

/// The commits a rebase has yet to replay, as its `git-rebase-todo` lists them.
fn picks_to_do(todo: &str) -> impl Iterator<Item = &str> {
    const PICKS: [&str; 10] = [
        "pick", "p", "reword", "r", "edit", "e", "squash", "s", "fixup", "f",
    ];
    todo.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        if !PICKS.contains(&words.next()?) {
            return None;
        }
        // `fixup` may have an option before its commit.
        words.find(|word| !word.starts_with('-'))
    })
}

/// Makes the changes of [`missing_work`] in the files of `worktree`, as git merges them: files
/// that conflict keep conflict markers. Changes git put aside that conflict go in the
/// repository's stash list too. When git can't merge them all so, as binary files that conflict,
/// no file changes: it keeps the model's commits (see [`keep_left`]) and fails. How many of the
/// model's commits it took in. It blocks.
fn take_in_missing(
    worktree: &Path,
    hooks: &Path,
    branch: Option<&str>,
    own: &str,
) -> Result<usize> {
    let taken_in = missing_work(worktree, hooks, branch, own)
        .and_then(|missing| take_in(worktree, hooks, &missing));
    or_keep_left(worktree, hooks, branch, own, taken_in)
}

/// Makes the changes of `missing` in the files of `worktree` for [`take_in_missing`], all of
/// them or, when it fails to merge one, none. It blocks.
fn take_in(worktree: &Path, hooks: &Path, missing: &Missing) -> Result<usize> {
    if missing.is_empty() {
        return Ok(0);
    }
    git_blocking(worktree, hooks, &["add", "-A"])?;
    let before = git_blocking(worktree, hooks, &["write-tree"])?;
    let before = before.trim();
    let mut tree = before.to_owned();
    for (from, to) in &missing.changes {
        let (merged, conflicts) = merge_change(worktree, hooks, &tree, from, to)
            .with_context(|| format!("taking in the model's work up to its commit {to}"))?;
        tree = merged;
        if conflicts {
            eprintln!(
                "the model's work up to its commit {to} conflicts with the files in {}, which \
                 keep conflict markers",
                worktree.display()
            );
        }
    }
    let mut conflicting = Vec::new();
    for (stash, _) in &missing.autostashes {
        let (merged, conflicts) = merge_change(worktree, hooks, &tree, &format!("{stash}^"), stash)
            .with_context(|| format!("taking in the changes git put aside as {stash}"))?;
        tree = merged;
        if conflicts {
            conflicting.push(stash);
        }
    }
    git_blocking(worktree, hooks, &["read-tree", "-m", "-u", before, &tree])?;
    for (stash, file) in &missing.autostashes {
        if conflicting.contains(&stash) {
            let message = "Changes of a task's model that git put aside (autostash)";
            let store = ["stash", "store", "-q", "-m", message, stash];
            git_blocking(worktree, hooks, &store)?;
            eprintln!(
                "the changes git put aside as {stash} conflict with the files in {}, which keep \
                 conflict markers: they are in the repository's stash list too",
                worktree.display()
            );
        }
        // Else ending the merge or rebase puts them in the stash list.
        match file {
            Some(file) => {
                fs::remove_file(file).with_context(|| format!("removing {}", file.display()))?;
            }
            None => {
                git_blocking(worktree, hooks, &["update-ref", "-d", "MERGE_AUTOSTASH"])?;
            }
        }
    }
    Ok(missing.commits)
}

/// Makes the change from commit `from` to commit `to` in `tree` too, with a three-way merge:
/// the merged tree, and whether files in it have conflict markers. It fails when some conflict
/// that can't have them: the tree has only one side of those. It blocks.
fn merge_change(
    worktree: &Path,
    hooks: &Path,
    tree: &str,
    from: &str,
    to: &str,
) -> Result<(String, bool)> {
    // A commit on no branch, so that git merges the files from `from` on.
    let files = [
        "-c",
        "user.name=Proofkin",
        "-c",
        "user.email=proofkin@localhost",
        "commit-tree",
        tree,
        "-p",
        from,
        "-m",
        "The files in the worktree",
    ];
    let files = git_blocking(worktree, hooks, &files)?;
    let args = ["merge-tree", "--write-tree", "-z", files.trim(), to];
    let out = git_command(worktree, hooks, &args)
        .output()
        .context("running git")?;
    // Exit 1 with a tree means conflicts.
    let has_tree = out.stdout.first().is_some_and(u8::is_ascii_hexdigit);
    let conflicts = out.status.code() == Some(1) && has_tree;
    let merged = if conflicts {
        String::from_utf8_lossy(&out.stdout).into_owned()
    } else {
        git_output(&args, Ok(out))?
    };
    if conflicts {
        let unmarked = unmarked_conflicts(&merged);
        if !unmarked.is_empty() {
            bail!(
                "it conflicts with the files there in {}, which can't have conflict markers",
                conflicts_named(&unmarked)
            );
        }
    }
    let tree = merged.split('\0').next().unwrap_or_default().trim();
    Ok((tree.to_owned(), conflicts))
}

/// The files `git merge-tree -z` reports, in `merged`, as conflicting but without conflict
/// markers for both sides: binary files, links, and files one side deleted or renamed.
fn unmarked_conflicts(merged: &str) -> Vec<String> {
    let mut unmarked = std::collections::BTreeSet::new();
    let mut fields = merged.split('\0').skip(1);
    // `<mode> <object> <stage>\t<path>` for each side of each file, then an empty field.
    for entry in fields.by_ref().take_while(|entry| !entry.is_empty()) {
        if let Some((side, path)) = entry.split_once('\t')
            && !side.starts_with("100")
        {
            unmarked.insert(path.to_owned());
        }
    }
    // Messages: how many paths, the paths, what kind it is, and its words.
    while let Some(count) = fields.next().and_then(|count| count.trim().parse().ok()) {
        let paths: Vec<&str> = fields.by_ref().take(count).collect();
        let kind = fields.next().unwrap_or_default();
        fields.next();
        if kind.starts_with("CONFLICT") && kind != "CONFLICT (contents)" {
            unmarked.extend(paths.into_iter().map(str::to_owned));
        }
    }
    unmarked.into_iter().collect()
}

/// Ends the merge, cherry-pick or rebase under way in `worktree`, if any, keeping its index and
/// files. It blocks.
fn quit_under_way(worktree: &Path, hooks: &Path) -> Result<()> {
    if git_state(worktree, hooks, "MERGE_HEAD")?.is_some() {
        git_blocking(worktree, hooks, &["merge", "--quit"])?;
    }
    // A ref, which isn't a file in every repository; `sequencer` has the picks still to do.
    if commit_at(worktree, hooks, "CHERRY_PICK_HEAD")?.is_some()
        || git_state(worktree, hooks, "sequencer")?.is_some()
    {
        git_blocking(worktree, hooks, &["cherry-pick", "--quit"])?;
    }
    if rebase_state(worktree, hooks)?.is_some() {
        git_blocking(worktree, hooks, &["rebase", "--quit"])?;
    }
    Ok(())
}

/// Takes the new files of build and tool caches, new since commit `from`, out of `worktree`'s
/// index (they stay in the worktree, untracked); the cache folders and files it took out. It
/// blocks: it runs where nothing can be awaited too (a worktree that is dropped).
fn unstage_caches(
    worktree: &Path,
    hooks: &Path,
    index: Option<&Path>,
    from: &str,
) -> Result<Vec<String>> {
    let git = |args: &[&str]| {
        let mut cmd = git_command(worktree, hooks, args);
        if let Some(index) = index {
            cmd.env("GIT_INDEX_FILE", index);
        }
        git_output(args, cmd.output())
    };
    let added = git(&[
        "-c",
        "core.quotepath=off",
        "diff",
        "--cached",
        "--name-only",
        "--no-renames",
        "--diff-filter=A",
        "-z",
        from,
        "--",
    ])?;
    // The base commit's folders, read only when a new file is named like a cache.
    let mut folders: Option<std::collections::HashSet<String>> = None;
    let mut left_out: Vec<String> = Vec::new();
    for path in added.split('\0').filter(|p| !p.is_empty()) {
        if left_out
            .iter()
            .any(|f| f.ends_with('/') && path.starts_with(f.as_str()))
        {
            continue;
        }
        let named = |part: &str| CACHE_DIRS.contains(&part) || uncommitted_root(part);
        if folders.is_none() && path.split('/').any(named) {
            let listing = git(&[
                "-c",
                "core.quotepath=off",
                "ls-tree",
                "-r",
                "-d",
                "-z",
                "--name-only",
                from,
            ])?;
            folders = Some(
                listing
                    .split('\0')
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned)
                    .collect(),
            );
        }
        let tracked = |folder: &str| folders.as_ref().is_some_and(|f| f.contains(folder));
        if let Some(part) = cache_part(path, &tracked) {
            left_out.push(part);
        }
    }
    // A few at a time: a command line has a length limit.
    for chunk in left_out.chunks(100) {
        let mut args = vec!["--literal-pathspecs", "rm", "--cached", "-r", "-q", "--"];
        args.extend(chunk.iter().map(|p| p.trim_end_matches('/')));
        git(&args)?;
    }
    Ok(left_out)
}

/// The note under [`NOTES_REF`] on commit `rev` of `repo`, if it has one.
pub async fn read_note(repo: &Path, rev: &str) -> Result<Option<String>> {
    read_note_under(repo, NOTES_REF, rev).await
}

pub(crate) async fn read_note_under(
    repo: &Path,
    reference: &str,
    rev: &str,
) -> Result<Option<String>> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(repo)
        .args(["notes", &format!("--ref={reference}"), "show", rev])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    for var in INHERITED_CREDENTIAL_VARS {
        cmd.env_remove(var);
    }
    let out = cmd.output().await.context("running git")?;
    Ok(out
        .status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned()))
}

/// What is left in worktree `path` but build and tool caches, as a binary patch from `base`
/// (see [`Worktree::hand_on`]): None if nothing is. It blocks.
fn left_patch(path: &Path, hooks: &Path, base: &str) -> Result<Option<String>> {
    git_blocking(path, hooks, &["add", "-A"])?;
    unstage_caches(path, hooks, None, base)?;
    let patch = git_blocking(path, hooks, &["diff", "--cached", "--binary", base])?;
    Ok((!patch.is_empty()).then_some(patch))
}

/// What worktree `path`'s commit changes since `base`, as a binary patch: None if nothing. One
/// that isn't UTF-8, such as a Latin-1 file's, is refused: sent as text, it would change that
/// file. It blocks.
fn commit_patch(path: &Path, hooks: &Path, base: &str) -> Result<Option<String>> {
    let args = ["diff", "--binary", base, "HEAD"];
    let patch = git_bytes(&args, git_command(path, hooks, &args).output())?;
    let patch = String::from_utf8(patch).context("its patch isn't UTF-8, so it isn't handed on")?;
    Ok((!patch.is_empty()).then_some(patch))
}

/// Removes worktree `path` of `repo` with what is in it. It blocks.
fn remove_worktree(repo: &Path, hooks: &Path, path: &Path) {
    let path = path.to_string_lossy();
    let args = ["worktree", "remove", "--force", &path];
    if let Err(error) = git_blocking(repo, hooks, &args) {
        eprintln!("could not remove worktree {path}: {error:#}");
    }
}

impl Drop for Worktree {
    /// Hands on or commits what is left if asked, puts the slot's caches aside, then removes
    /// the worktree. One it couldn't hand on what is left of stays (see [`UnreadWorktree`]). It
    /// first waits for a job still at work in it (see [`Worktree::blocking`]).
    fn drop(&mut self) {
        *self.going.lock().unwrap_or_else(PoisonError::into_inner) = true;
        let mut stays = false;
        let handover = self.handover.take().filter(|to| to.asked());
        if let Some(to) = handover.as_ref().filter(|to| !to.committed) {
            match left_patch(&self.path, &self.hooks, &self.base) {
                Ok(left) => *to.left.lock().unwrap() = left,
                Err(error) => {
                    eprintln!(
                        "could not hand on what is left in {}, which stays: {error:#}",
                        self.path.display()
                    );
                    *to.unread.lock().unwrap() = Some(UnreadWorktree {
                        repo: self.repo.clone(),
                        hooks: self.hooks.clone(),
                        path: self.path.clone(),
                        base: self.base.clone(),
                    });
                    stays = true;
                }
            }
        }
        if let Some(message) = self.unfinished.take() {
            let mut rest_stashed = false;
            let kept = self.commit_left(&message).and_then(|_| {
                let Some(to) = handover.as_ref().filter(|to| to.committed) else {
                    return Ok(());
                };
                let mut left = commit_patch(&self.path, &self.hooks, &self.base)?;
                if let Some(took_up) = to.took_up.get() {
                    let some = left.is_some();
                    left = self.with_stashed(to, took_up, left, &message)?;
                    rest_stashed = some && left.is_none();
                }
                *to.left.lock().unwrap() = left;
                Ok(())
            });
            if let Err(error) = kept {
                eprintln!(
                    "could not keep the unfinished work in {}: {error:#}",
                    self.path.display()
                );
            }
            if let Some(to) = handover.as_ref().filter(|to| to.committed) {
                let branch = format!("refs/heads/{}", self.branch);
                let tip = git_blocking(&self.repo, &self.hooks, &["rev-parse", &branch]);
                let nothing = rest_stashed || tip.is_ok_and(|tip| tip.trim() == self.base);
                to.nothing.store(nothing, Ordering::SeqCst);
            }
        }
        if self.keep_caches
            && let Err(error) = self.save_caches()
        {
            eprintln!(
                "could not save caches from {}: {error:#}",
                self.path.display()
            );
        }
        if !stays {
            remove_worktree(&self.repo, &self.hooks, &self.path);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::{Cell, RefCell};
    use std::process::Output;
    use std::rc::Rc;

    use super::*;

    type StandIn = Box<dyn FnMut(&[&str]) -> Option<Output>>;

    thread_local! {
        static STAND_IN: RefCell<Option<StandIn>> = const { RefCell::new(None) };
    }

    /// What this thread's stand-in for git answers; None to run git itself.
    pub(super) fn stand_in(args: &[&str]) -> Option<std::io::Result<Output>> {
        STAND_IN.with_borrow_mut(|git| git.as_mut()?(args).map(Ok))
    }

    /// How many `git worktree` commands a stand-in saw. The stand-in goes with it, as another
    /// test may run on this thread next.
    struct Ran(Rc<Cell<usize>>);

    impl Ran {
        fn get(&self) -> usize {
            self.0.get()
        }
    }

    impl Drop for Ran {
        fn drop(&mut self) {
            STAND_IN.set(None);
        }
    }

    /// Has `said` answer this thread's `git worktree` commands by their number, from 1, with
    /// the error git fails with; None to run git itself.
    fn stand_in_for_worktree(mut said: impl FnMut(usize) -> Option<String> + 'static) -> Ran {
        let ran = Rc::new(Cell::new(0));
        let count = Rc::clone(&ran);
        let answer = move |args: &[&str]| {
            if args.first() != Some(&"worktree") {
                return None;
            }
            count.set(count.get() + 1);
            let stderr = said(count.get())?.into_bytes();
            let failed = std::process::Command::new("git")
                .arg("--no-such-option")
                .output()
                .unwrap();
            assert!(!failed.status.success());
            Some(Output { stderr, ..failed })
        };
        STAND_IN.set(Some(Box::new(answer)));
        Ran(ran)
    }

    fn cant_read(file: &str) -> String {
        format!("fatal: failed to read '{file}': No such file or directory\n")
    }

    /// #5217: both of a step's listings, as it takes its worktree and as it checks that its
    /// branch is free, go on when another worktree's `locked` goes while git reads it.
    #[tokio::test]
    async fn a_locked_file_that_goes_during_a_listing_doesnt_fail_the_step() {
        let repo = repo().await;
        let trees = tempfile::tempdir().unwrap();
        let other = Worktree::create(repo.path(), trees.path(), "p2p/boss/1-1")
            .await
            .unwrap();
        let locked = repo.path().join(".git/worktrees/1/locked");
        let goes_once = || {
            fs::write(&locked, "initializing").unwrap();
            let locked = locked.clone();
            stand_in_for_worktree(move |run| {
                (run == 1).then(|| {
                    fs::remove_file(&locked).unwrap();
                    cant_read(&locked.to_string_lossy())
                })
            })
        };

        let ran = goes_once();
        let step = Worktree::create(repo.path(), trees.path(), "p2p/boss/2-1")
            .await
            .unwrap();
        assert_eq!(ran.get(), 3, "the listing twice, then one add");
        assert_eq!(step.path, trees.path().join("boss/2"));

        let ran = goes_once();
        ensure_free(&step.path, &step.hooks, Some(&step.branch)).unwrap();
        assert_eq!(ran.get(), 2);
        let taken = ensure_free(&step.path, &step.hooks, Some(&other.branch)).unwrap_err();
        assert!(taken.to_string().contains("checked out in another"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_listing_runs_again_five_times_at_most_then_fails_with_gits_last_error() {
        let dir = tempfile::tempdir().unwrap();
        // The temp folder may itself be in a linked worktree, whose metadata could be one of these.
        fs::create_dir(dir.path().join(".git")).unwrap();
        let args = ["worktree", "list", "--porcelain"];
        let said = |run| Some(cant_read(&format!("C:/app/.git/worktrees/{run}/locked")));
        let last = "git worktree failed: fatal: failed to read \
                    'C:/app/.git/worktrees/6/locked': No such file or directory";

        let ran = stand_in_for_worktree(said);
        let start = tokio::time::Instant::now();
        let error = git(dir.path(), dir.path(), &args).await.unwrap_err();
        assert_eq!((ran.get(), error.to_string().as_str()), (6, last));
        assert_eq!(start.elapsed(), Duration::from_millis(1550));

        let ran = stand_in_for_worktree(said);
        let error = git_blocking(dir.path(), dir.path(), &args).unwrap_err();
        assert_eq!((ran.get(), error.to_string().as_str()), (6, last));
    }

    #[tokio::test]
    async fn only_a_listing_that_another_worktrees_missing_file_failed_runs_again() {
        let dir = tempfile::tempdir().unwrap();
        let own = "gitdir: C:/app/.git/worktrees/7\n";
        fs::write(dir.path().join(".git"), own).unwrap();
        let inside = dir.path().join("crate");
        fs::create_dir(&inside).unwrap();
        let list: &[&str] = &["worktree", "list", "--porcelain", "-z"];
        let went = cant_read("C:/app/.git/worktrees/2/locked");
        let denied = went.replace("No such file or directory", "Permission denied");
        // A backslash separates folders only on Windows; elsewhere it may be in a name.
        let (separates, in_name) = if cfg!(windows) { (2, 1) } else { (1, 2) };
        let in_path = "/tmp/app': No such file or directory/.git/worktrees/2/locked";
        let mut cases = vec![
            (list, cant_read(in_path), 2),
            (list, went.clone(), 2),
            (list, format!("warning: other\n{went}"), 2),
            (list, went.replace('/', "\\"), separates),
            (list, cant_read("/app/.git/worktrees/a\\b/locked"), in_name),
            (list, cant_read("/new\nline/.git/worktrees/2/locked"), 2),
            (list, cant_read("/new\nline/.git/worktrees/7/locked"), 1),
            (list, cant_read(".git/worktrees/2/locked"), 2),
            (list, went.replace("/2/", "/7/"), 1),
            (list, cant_read("C:/app/.git/config"), 1),
            (list, denied, 1),
            (list, "fatal: not a git repository\n".into(), 1),
        ];
        for changes in [
            &["worktree", "add", "--detach", "x"][..],
            &["worktree", "remove", "--force", "x"],
            &["worktree", "unlock", "x"],
            &["worktree", "prune"],
            &["worktree", "repair"],
        ] {
            cases.push((changes, went.clone(), 1));
        }
        for (args, said, runs) in cases {
            for blocking in [false, true] {
                let mut answers = vec!["fatal: other".to_owned(), said.clone()];
                let ran = stand_in_for_worktree(move |_| answers.pop());
                let error = match blocking {
                    true => git_blocking(&inside, dir.path(), args),
                    false => git(&inside, dir.path(), args).await,
                }
                .unwrap_err();
                assert_eq!(ran.get(), runs, "{args:?} {said}");
                let last = [said.trim(), "fatal: other"][runs - 1];
                assert_eq!(error.to_string(), format!("git worktree failed: {last}"));
            }
        }
    }

    #[test]
    fn only_a_listing_has_git_leave_its_messages_untranslated() {
        let dir = Path::new(".");
        let locale = |args: &[&str]| {
            git_command(dir, dir, args)
                .get_envs()
                .find(|(name, _)| *name == "LC_ALL")
                .map(|(_, value)| value.map(ToOwned::to_owned))
        };
        let list = locale(&["worktree", "list", "--porcelain"]);
        assert_eq!(list, Some(Some("C".into())));
        assert_eq!(locale(&["worktree", "add", "--detach", "x"]), None);
    }

    #[tokio::test]
    async fn a_listing_in_a_worktree_that_goes_meanwhile_fails_at_once_with_gits_error() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join(".git");
        let args = ["worktree", "list", "--porcelain"];
        let said = cant_read("C:/app/.git/worktrees/7/locked");
        for blocking in [false, true] {
            fs::write(&marker, "gitdir: C:/app/.git/worktrees/7\n").unwrap();
            let (goes, own) = (marker.clone(), said.clone());
            let ran = stand_in_for_worktree(move |run| {
                if run == 1 {
                    fs::remove_file(&goes).unwrap();
                    return Some(own.clone());
                }
                Some("fatal: other".into())
            });
            let error = match blocking {
                true => git_blocking(dir.path(), dir.path(), &args),
                false => git(dir.path(), dir.path(), &args).await,
            }
            .unwrap_err();
            assert_eq!(ran.get(), 1, "blocking: {blocking}");
            let expected = format!("git worktree failed: {}", said.trim());
            assert_eq!(error.to_string(), expected);
        }
    }

    /// The test runs itself again in the worktree's subfolder, as the current folder is the
    /// whole process's.
    #[tokio::test]
    async fn a_listing_in_the_current_folder_knows_the_worktree_around_it() {
        const INSIDE: &str = "PROOFKIN_TEST_LISTING_INSIDE";
        const NAME: &str =
            "worktree::tests::a_listing_in_the_current_folder_knows_the_worktree_around_it";
        if std::env::var_os(INSIDE).is_some() {
            let here = Path::new(".");
            let args = ["worktree", "list", "--porcelain"];
            let said = cant_read("C:/app/.git/worktrees/7/locked");
            for blocking in [false, true] {
                let own = said.clone();
                let ran = stand_in_for_worktree(move |_| Some(own.clone()));
                let error = match blocking {
                    true => git_blocking(here, here, &args),
                    false => git(here, here, &args).await,
                }
                .unwrap_err();
                assert_eq!(ran.get(), 1, "blocking: {blocking}");
                let expected = format!("git worktree failed: {}", said.trim());
                assert_eq!(error.to_string(), expected);
            }
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let own = "gitdir: C:/app/.git/worktrees/7\n";
        fs::write(dir.path().join(".git"), own).unwrap();
        let inside = dir.path().join("crate");
        fs::create_dir(&inside).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture"])
            .env(INSIDE, "1")
            .current_dir(&inside)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "{}{stdout}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[tokio::test]
    async fn a_listing_tells_a_worktree_whose_name_ends_with_a_space_from_one_without() {
        let dir = tempfile::tempdir().unwrap();
        let args = ["worktree", "list", "--porcelain"];
        for end in ["\n", "\r\n", ""] {
            let own = format!("gitdir: C:/app/.git/worktrees/worker {end}");
            fs::write(dir.path().join(".git"), own).unwrap();
            for (gone, runs) in [("worker", 2), ("worker ", 1)] {
                let said = cant_read(&format!("C:/app/.git/worktrees/{gone}/locked"));
                let mut answers = vec!["fatal: other".to_owned(), said];
                let ran = stand_in_for_worktree(move |_| answers.pop());
                git(dir.path(), dir.path(), &args).await.unwrap_err();
                assert_eq!(ran.get(), runs, "{gone:?} {end:?}");
            }
        }
    }

    #[tokio::test]
    async fn linked_worktrees_share_a_git_lock_but_separate_repositories_do_not() {
        let first = repo().await;
        let second = repo().await;
        let trees = tempfile::tempdir().unwrap();
        let main = Worktree::create(first.path(), trees.path(), "test/main")
            .await
            .unwrap();
        let linked = Worktree::create(&main.path, trees.path(), "test/linked")
            .await
            .unwrap();

        let _guard = main.git_lock.lock().await;
        assert!(linked.git_lock.try_lock().is_err());
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            Worktree::create(second.path(), trees.path(), "test/second"),
        )
        .await
        .expect("an unrelated repository doesn't wait for the first one's lock")
        .unwrap();
    }

    #[tokio::test]
    async fn a_retry_worktree_stat_names_at_most_30_files_without_staging_them() {
        let repo = repo().await;
        let trees = tempfile::tempdir().unwrap();
        let wt = Worktree::create(repo.path(), trees.path(), "test/stat")
            .await
            .unwrap();
        std::fs::write(wt.path.join("a.txt"), "changed").unwrap();
        std::fs::write(wt.path.join("b.txt"), "staged").unwrap();
        git(&wt.path, &wt.hooks, &["add", "b.txt"]).await.unwrap();
        for number in 0..31 {
            std::fs::write(wt.path.join(format!("new{number:02}.txt")), "new").unwrap();
        }

        let stat = wt.diff_stat().await.unwrap();
        assert_eq!(
            stat.lines().filter(|line| line.contains('|')).count(),
            30,
            "{stat}"
        );
        for path in ["a.txt", "b.txt", "new00.txt"] {
            assert!(stat.contains(path), "{stat}");
        }
        assert!(stat.contains("33 files changed"), "{stat}");
        let staged = git(&wt.path, &wt.hooks, &["diff", "--cached", "--name-only"])
            .await
            .unwrap();
        assert_eq!(staged.trim(), "b.txt");
    }

    #[tokio::test]
    async fn a_snapshot_right_after_checkout_holds_a_same_size_edit_made_in_the_same_tick() {
        let repo = repo().await;
        let trees = tempfile::tempdir().unwrap();
        let wt = Worktree::create(repo.path(), trees.path(), "test/racy")
            .await
            .unwrap();
        // Only the mtime and size may give the edit away, as when it lands in the tick the
        // index was written in.
        git(&wt.path, &wt.hooks, &["config", "core.trustctime", "false"])
            .await
            .unwrap();
        let own = git(&wt.path, &wt.hooks, &["rev-parse", "--git-path", "index"])
            .await
            .unwrap();
        let own_index = wt.path.join(own.trim());
        let file = wt.path.join("a.txt");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        let tick = std::time::UNIX_EPOCH + std::time::Duration::from_secs(now.as_secs() - 10);
        let set_mtime = |path: &Path| {
            let file = OpenOptions::new().write(true).open(path).unwrap();
            file.set_modified(tick).unwrap();
        };
        // The index records the file's mtime as `tick`, and is written later, so it trusts it.
        set_mtime(&file);
        git(&wt.path, &wt.hooks, &["update-index", "--refresh"])
            .await
            .unwrap();
        // A same-size edit in the tick the index was written in: git must not trust its stat.
        std::fs::write(&file, "two\n").unwrap();
        set_mtime(&file);
        set_mtime(&own_index);

        let tree = wt.snapshot().await.unwrap();
        let held = git(&wt.path, &wt.hooks, &["show", &format!("{tree}:a.txt")])
            .await
            .unwrap();
        assert_eq!(held, "two\n");
    }

    #[tokio::test]
    async fn a_task_branch_that_is_taken_gets_the_next_free_name() {
        let repo = repo().await;
        let trees = tempfile::tempdir().unwrap();
        let first = Worktree::create_unique(repo.path(), trees.path(), "p2p/boss/2-100")
            .await
            .unwrap();
        let second = Worktree::create_unique(repo.path(), trees.path(), "p2p/boss/2-100")
            .await
            .unwrap();
        assert_eq!(first.branch, "p2p/boss/2-100");
        assert_eq!(second.branch, "p2p/boss/2-100-2");
        assert_ne!(first.path, second.path);
    }

    fn write_file(dir: &Path, path: &str, text: &str) {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_cache_rename_that_recovers_stops_retrying() {
        let dir = tempfile::tempdir().unwrap();
        write_file(dir.path(), "saved/warm", "warm");
        let saved = dir.path().join("saved");
        let dest = dir.path().join("target");
        let start = tokio::time::Instant::now();
        let mut tries = Vec::new();
        retry_cache_rename(|| {
            tries.push(start.elapsed());
            if tries.len() == 1 {
                return Err(ErrorKind::PermissionDenied.into());
            }
            fs::rename(&saved, &dest)
        })
        .await
        .unwrap();
        assert_eq!(tries, [Duration::ZERO, Duration::from_millis(500)]);
        assert_eq!(start.elapsed(), tries[1], "no wait after success");
        assert_eq!(fs::read_to_string(dest.join("warm")).unwrap(), "warm");
        assert!(!saved.exists());
    }

    #[tokio::test(start_paused = true)]
    async fn a_cache_rename_that_keeps_failing_returns_the_last_error_after_four_attempts() {
        let start = tokio::time::Instant::now();
        let mut tries = Vec::new();
        let error = retry_cache_rename(|| {
            tries.push(start.elapsed().as_millis());
            Err(std::io::Error::new(
                ErrorKind::PermissionDenied,
                format!("denied on attempt {}", tries.len()),
            ))
        })
        .await
        .unwrap_err();
        assert_eq!(tries, [0, 500, 1000, 1500]);
        assert_eq!(start.elapsed(), Duration::from_millis(1500));
        assert_eq!(error.to_string(), "denied on attempt 4");
    }

    #[tokio::test]
    async fn sequential_tasks_reuse_the_path_and_only_its_top_level_caches() {
        let repo = repo().await;
        let trees = tempfile::tempdir().unwrap();
        let folder = trees.path().join("app");
        let first = Worktree::create_unique(repo.path(), &folder, "p2p/boss/1-1")
            .await
            .unwrap();
        let peer = folder.join("boss");
        assert_eq!(first.path, peer.join("1"));
        let caches = ["target/warm", "node_modules/warm", ".venv/warm"];
        let other = [
            "scratch.txt",
            "nested/target/cold",
            "nested/node_modules/cold",
            ".coverage",
        ];
        for path in caches.into_iter().chain(other) {
            write_file(&first.path, path, path);
        }
        drop(first);
        assert!(!peer.join("1").exists());
        for path in caches {
            assert_eq!(
                fs::read_to_string(peer.join(".cache/1").join(path)).unwrap(),
                path
            );
        }

        let next = Worktree::create_unique(repo.path(), &folder, "p2p/boss/2-1")
            .await
            .unwrap();
        assert_eq!(next.path, peer.join("1"));
        for path in caches {
            assert_eq!(fs::read_to_string(next.path.join(path)).unwrap(), path);
            assert!(!peer.join(".cache/1").join(path).exists());
        }
        for path in other {
            assert!(!next.path.join(path).exists(), "{path} carried over");
        }
    }

    #[tokio::test]
    async fn concurrent_tasks_take_the_lowest_free_slot_and_peers_have_separate_caches() {
        let repo = repo().await;
        let trees = tempfile::tempdir().unwrap();
        let root = trees.path();
        let first = Worktree::create(repo.path(), root, "p2p/boss/1-1")
            .await
            .unwrap();
        let second = Worktree::create(repo.path(), root, "p2p/boss/2-1")
            .await
            .unwrap();
        assert_eq!(first.path, root.join("boss/1"));
        assert_eq!(second.path, root.join("boss/2"));
        write_file(&first.path, "target/warm", "first");
        write_file(&second.path, "target/warm", "second");
        drop(first);

        let other = Worktree::create(repo.path(), root, "p2p/reviewer/1-1")
            .await
            .unwrap();
        assert_eq!(other.path, root.join("reviewer/1"));
        assert!(!other.path.join("target").exists());
        let next = Worktree::create(repo.path(), root, "p2p/boss/3-1")
            .await
            .unwrap();
        assert_eq!(next.path, root.join("boss/1"));
        assert_eq!(
            fs::read_to_string(next.path.join("target/warm")).unwrap(),
            "first"
        );
        assert_eq!(
            fs::read_to_string(second.path.join("target/warm")).unwrap(),
            "second"
        );
    }

    #[tokio::test]
    async fn pull_request_worktrees_take_slots_from_the_same_pool_as_tasks() {
        let repo = repo().await;
        let trees = tempfile::tempdir().unwrap();
        let root = trees.path();
        let branch = "p2p/boss/1-1";
        let first = Worktree::create(repo.path(), root, branch).await.unwrap();
        let head = first.base.clone();
        write_file(&first.path, "target/warm", "warm");
        drop(first);

        let pull = Worktree::for_pull_request(repo.path(), root, branch, &head)
            .await
            .unwrap();
        assert_eq!(pull.path, root.join("boss/1"));
        assert_eq!(
            fs::read_to_string(pull.path.join("target/warm")).unwrap(),
            "warm"
        );
        let next = Worktree::create(repo.path(), root, "p2p/boss/2-1")
            .await
            .unwrap();
        assert_eq!(next.path, root.join("boss/2"));
        assert!(!next.path.join("target").exists());
    }

    #[tokio::test]
    async fn unheld_worktrees_are_skipped_and_left_untouched() {
        let other = repo().await;
        let repo = repo().await;
        let trees = tempfile::tempdir().unwrap();
        let peer = trees.path().join("boss");
        fs::create_dir_all(&peer).unwrap();
        for (dir, number) in [(repo.path(), "1"), (other.path(), "2")] {
            let path = peer.join(number);
            git(
                dir,
                &dir.join("hooks"),
                &["worktree", "add", "--detach", path.to_str().unwrap()],
            )
            .await
            .unwrap();
            write_file(&path, "scratch.txt", number);
            write_file(&path, "target/warm", number);
        }

        let next = Worktree::create(repo.path(), trees.path(), "p2p/boss/1-1")
            .await
            .unwrap();
        assert_eq!(next.path, peer.join("3"));
        assert!(!next.path.join("target").exists());
        drop(next);
        for number in ["1", "2"] {
            assert!(peer.join(number).join(".git").is_file());
            for file in ["scratch.txt", "target/warm"] {
                assert_eq!(
                    fs::read_to_string(peer.join(number).join(file)).unwrap(),
                    number
                );
            }
        }
    }

    #[tokio::test]
    async fn a_path_left_after_git_removed_its_worktree_is_cleaned_and_reused() {
        let repo = repo().await;
        let trees = tempfile::tempdir().unwrap();
        let root = trees.path();
        let first = Worktree::create(repo.path(), root, "p2p/boss/1-1")
            .await
            .unwrap();
        let path = first.path.clone();
        let gitfile = fs::read_to_string(path.join(".git")).unwrap();
        drop(first);
        // Simulate Git removing its registration but leaving files open on Windows.
        write_file(&path, ".git", &gitfile);
        write_file(&path, "leftover.txt", "left behind");

        let next = Worktree::create(repo.path(), root, "p2p/boss/2-1")
            .await
            .unwrap();
        assert_eq!(next.path, path);
        assert!(!path.join("leftover.txt").exists());
    }

    #[tokio::test]
    async fn a_saved_cache_is_discarded_when_the_new_checkout_tracks_its_name() {
        let repo = repo().await;
        let trees = tempfile::tempdir().unwrap();
        let root = trees.path();
        let first = Worktree::create(repo.path(), root, "p2p/boss/1-1")
            .await
            .unwrap();
        write_file(&first.path, "target/warm", "warm");
        drop(first);
        let saved = root.join("boss/.cache/1/target");
        assert!(saved.join("warm").is_file());
        write_file(repo.path(), "target/project.txt", "tracked");
        commit_all(repo.path(), &repo.path().join("hooks"), "Track target").await;

        let next = Worktree::create(repo.path(), root, "p2p/boss/2-1")
            .await
            .unwrap();
        assert_eq!(next.path, root.join("boss/1"));
        assert_eq!(
            fs::read_to_string(next.path.join("target/project.txt")).unwrap(),
            "tracked"
        );
        assert!(!next.path.join("target/warm").exists());
        assert!(!saved.exists());
        drop(next);
        assert!(!saved.exists(), "a tracked directory must not be saved");
    }

    /// A repository with one commit, of `a.txt`.
    pub(crate) async fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let hooks = dir.path().join("hooks");
        std::fs::create_dir(&hooks).unwrap();
        std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        git(dir.path(), &hooks, &["init", "-q"]).await.unwrap();
        git(dir.path(), &hooks, &["config", "core.autocrlf", "false"])
            .await
            .unwrap();
        git(dir.path(), &hooks, &["add", "-A"]).await.unwrap();
        git(
            dir.path(),
            &hooks,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                "init",
            ],
        )
        .await
        .unwrap();
        dir
    }

    /// Commits everything in `dir` with `message`.
    pub(crate) async fn commit_all(dir: &Path, hooks: &Path, message: &str) {
        git(dir, hooks, &["add", "-A"]).await.unwrap();
        git(
            dir,
            hooks,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                message,
            ],
        )
        .await
        .unwrap();
    }

    /// Issue #2523: Proofkin's own git operations in a worktree run none of the repository's
    /// hooks, whatever hook setup it has: husky's (`core.hooksPath` set to `.husky/_`), the
    /// scripts pre-commit and lefthook install in `.git/hooks`, and their configs. Its commits,
    /// the work it merges in and the unfinished work it keeps all leave every hook unrun, while
    /// a person's `git commit` in the same repository runs them.
    #[tokio::test]
    async fn proofkins_own_worktree_commits_run_no_hook_of_a_repository_that_has_hooks() {
        let repo = repo().await;
        let dir = repo.path();
        let hooks = dir.join("hooks");
        let marks = tempfile::tempdir().unwrap();
        let names = [
            "pre-commit",
            "prepare-commit-msg",
            "commit-msg",
            "post-commit",
            "pre-merge-commit",
            "post-merge",
            "post-checkout",
            "post-rewrite",
            "reference-transaction",
        ];
        let mark = |setup: &str, name: &str| {
            let at = marks.path().join(format!("{setup}-{name}"));
            let at = at.to_string_lossy().replace('\\', "/");
            format!("#!/bin/sh\necho ran > '{at}'\nexit 1\n")
        };
        let mut scripts = Vec::new();
        for name in names {
            scripts.push((format!(".husky/_/{name}"), mark("husky", name)));
            scripts.push((format!(".git/hooks/{name}"), mark("git-hooks", name)));
        }
        for (path, text) in &scripts {
            write_file(dir, path, text);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(dir.join(path), fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        write_file(dir, ".pre-commit-config.yaml", "repos: []\n");
        write_file(dir, "lefthook.yml", "pre-commit:\n  commands: {}\n");
        commit_all(dir, &hooks, "Hook setups").await;
        git(dir, &hooks, &["config", "core.hooksPath", ".husky/_"])
            .await
            .unwrap();
        let root = tempfile::tempdir().unwrap();

        let mut wt = Worktree::create(dir, root.path(), "p2p/boss/hooks")
            .await
            .unwrap();
        let other = Worktree::create(dir, root.path(), "p2p/boss/other")
            .await
            .unwrap();
        write_file(&other.path, "c.txt", "c\n");
        let (_, work) = other.commit("Add c").await.unwrap();
        write_file(&wt.path, "b.txt", "b\n");
        let (record, _) = wt.commit("Add b").await.unwrap();
        assert!(record.commit.is_some());
        wt.merge_work(&work.unwrap(), None, &[]).await.unwrap();
        let (record, _) = wt.commit("Merge c").await.unwrap();
        assert!(record.commit.is_some());
        write_file(&wt.path, "d.txt", "d\n");
        wt.keep_unfinished("Unfinished".to_owned());
        drop(other);
        drop(wt);
        let log = git(dir, &hooks, &["log", "--format=%s", "p2p/boss/hooks"])
            .await
            .unwrap();
        assert_eq!(
            log.lines().take(3).collect::<Vec<_>>(),
            ["Unfinished", "Merge c", "Add b"]
        );
        let ran: Vec<String> = fs::read_dir(marks.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(ran.is_empty(), "hooks ran: {ran:?}");

        // A person's commit in the repository runs its hooks: they are live.
        let person = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["commit", "--allow-empty", "-q", "-m", "By hand"])
            .output()
            .unwrap();
        assert!(!person.status.success());
        assert!(marks.path().join("husky-pre-commit").exists());
    }

    /// Issue #4604: holding a commit whose push failed, and letting it go, run no hook that the
    /// repository has in a `.no-hooks` folder of its own.
    #[tokio::test]
    async fn a_kept_commits_ref_runs_no_hook_of_the_repositorys_own_no_hooks_folder() {
        let repo = repo().await;
        let dir = repo.path();
        let marks = tempfile::tempdir().unwrap();
        let mark = marks.path().join("ran");
        let at = mark.to_string_lossy().replace('\\', "/");
        let hook = ".no-hooks/reference-transaction";
        write_file(dir, hook, &format!("#!/bin/sh\necho ran >> '{at}'\n"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir.join(hook), fs::Permissions::from_mode(0o755)).unwrap();
        }
        let (_, commit) = Worktree::head_of(dir).await.unwrap();
        let hooks = marks.path().join("none");
        let held = || git_blocking(dir, &hooks, &["for-each-ref", "refs/proofkin/kept/"]).unwrap();

        let kept = KeptCommit::hold(dir, &commit).await.unwrap();
        assert!(held().contains(&commit));
        assert!(!mark.exists(), "holding the commit ran the hook");
        drop(kept);
        assert_eq!(held(), "");
        assert!(!mark.exists(), "letting the commit go ran the hook");
    }

    #[tokio::test]
    async fn only_the_root_lockfile_may_change_during_a_pull_request_deps_check() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let wt = Worktree::create(repo.path(), root.path(), "p2p/boss/deps")
            .await
            .unwrap();
        let tree = wt.resolution_tree().await.unwrap();
        write_file(&wt.path, "Cargo.lock", "updated");
        git(&wt.path, &wt.hooks, &["add", "-A"]).await.unwrap();
        let updated = wt.resolution_tree().await.unwrap();
        assert_ne!(tree, updated);
        assert!(
            !wt.changed_outside_cargo_lock(&tree, &updated)
                .await
                .unwrap()
        );

        write_file(&wt.path, "nested/Cargo.lock", "not part of deps");
        git(&wt.path, &wt.hooks, &["add", "-A"]).await.unwrap();
        let nested = wt.resolution_tree().await.unwrap();
        assert!(wt.changed_outside_cargo_lock(&tree, &nested).await.unwrap());
    }

    #[tokio::test]
    async fn a_pull_request_resolution_can_remove_paths_from_a_rename_conflict() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let hooks = repo.path().join("hooks");
        let branch = "p2p/boss/rename";
        let ours = Worktree::create(repo.path(), root.path(), branch)
            .await
            .unwrap();
        std::fs::rename(ours.path.join("a.txt"), ours.path.join("ours.txt")).unwrap();
        let (work, _) = ours.commit("Rename to ours.txt").await.unwrap();
        let head = work.commit.unwrap();
        write_file(&ours.path, "target/warm", "warm");
        drop(ours);

        std::fs::rename(repo.path().join("a.txt"), repo.path().join("theirs.txt")).unwrap();
        commit_all(repo.path(), &hooks, "Rename to theirs.txt").await;
        let base = git(repo.path(), &hooks, &["rev-parse", "HEAD"])
            .await
            .unwrap();
        let wt = Worktree::for_pull_request(repo.path(), root.path(), branch, &head)
            .await
            .unwrap();
        assert!(wt.path.join("target/warm").is_file());
        let merge = wt.merge_base(base.trim()).await.unwrap().unwrap();
        assert!(merge.conflicts.iter().any(|name| name == "a.txt"));
        assert!(!wt.path.join("a.txt").exists());

        std::fs::remove_file(wt.path.join("theirs.txt")).unwrap();
        let (markers, outside) = wt.stage_resolution(&merge).await.unwrap();
        assert!(markers.is_empty() && outside.is_empty());
        let tree = wt.resolution_tree().await.unwrap();
        assert_eq!(
            git(&wt.path, &hooks, &["ls-tree", "--name-only", &tree])
                .await
                .unwrap()
                .trim(),
            "ours.txt"
        );
    }

    /// A folder named like a cache that the merged base brought in is the project's: its files
    /// aren't listed as the model's, neither as changed nor as deleted.
    #[tokio::test]
    async fn a_merged_bases_files_named_like_caches_are_not_among_the_resolved_ones() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let hooks = repo.path().join("hooks");
        let branch = "p2p/boss/merged-cache";
        let ours = Worktree::create(repo.path(), root.path(), branch)
            .await
            .unwrap();
        write_file(&ours.path, "a.txt", "ours\n");
        let (work, _) = ours.commit("Our a.txt").await.unwrap();
        let head = work.commit.unwrap();
        drop(ours);

        write_file(repo.path(), "a.txt", "theirs\n");
        write_file(repo.path(), "node_modules/kept.js", "the project's\n");
        commit_all(repo.path(), &hooks, "Their a.txt").await;
        let base = git(repo.path(), &hooks, &["rev-parse", "HEAD"])
            .await
            .unwrap();
        let wt = Worktree::for_pull_request(repo.path(), root.path(), branch, &head)
            .await
            .unwrap();
        let merge = wt.merge_base(base.trim()).await.unwrap().unwrap();
        assert_eq!(merge.conflicts, ["a.txt"]);

        write_file(&wt.path, "a.txt", "both\n");
        write_file(&wt.path, "scripts/__pycache__/new.pyc", "cache");
        write_file(&wt.path, SAVED_OUTPUT, "unredacted output\n");
        assert_eq!(wt.resolved_files(&merge).await.unwrap(), ["a.txt"]);
    }

    #[tokio::test]
    async fn plain_merges_of_the_base_chained_on_the_signed_commit_are_its_own() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let hooks = repo.path().join("hooks");
        let branch = "p2p/boss/open";
        let work = Worktree::create(repo.path(), root.path(), branch)
            .await
            .unwrap();
        write_file(&work.path, "work.txt", "work\n");
        let (worked, _) = work.commit("Signed work").await.unwrap();
        let signed = worked.commit.unwrap();
        drop(work);
        let head = async || {
            git(repo.path(), &hooks, &["rev-parse", "HEAD"])
                .await
                .unwrap()
                .trim()
                .to_owned()
        };
        write_file(repo.path(), "first.txt", "first\n");
        commit_all(repo.path(), &hooks, "Main moves on").await;
        let first_base = head().await;
        let mut wt = Worktree::for_pull_request(repo.path(), root.path(), branch, &signed)
            .await
            .unwrap();
        let merge = async |wt: &mut Worktree, on: &str, base: &str| match wt
            .merge_base_into(on, base, "Merge main")
            .await
            .unwrap()
        {
            BaseMerge::Merged(merged) => merged,
            _ => panic!("the base merges cleanly"),
        };
        let once = merge(&mut wt, &signed, &first_base).await;
        write_file(repo.path(), "second.txt", "second\n");
        commit_all(repo.path(), &hooks, "Main moves on again").await;
        let base = head().await;
        let twice = merge(&mut wt, &once, &base).await;

        for commit in [&once, &twice] {
            assert!(wt.is_plain_merge_on(commit, &signed, &base).await.unwrap());
        }
        // Not on the signed commit, nor a base the fetched base doesn't have.
        assert!(
            !wt.is_plain_merge_on(&twice, &first_base, &base)
                .await
                .unwrap()
        );
        assert!(
            !wt.is_plain_merge_on(&twice, &signed, &first_base)
                .await
                .unwrap()
        );
        // A merge whose tree isn't Git's merge of its parents carries other work.
        let tree = format!("{base}^{{tree}}");
        let other = git(
            &wt.path,
            &hooks,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit-tree",
                &tree,
                "-p",
                &once,
                "-p",
                &base,
                "-m",
                "Merge main",
            ],
        )
        .await
        .unwrap();
        assert!(
            !wt.is_plain_merge_on(other.trim(), &signed, &base)
                .await
                .unwrap()
        );
    }

    /// A repository where a task changed `a.txt` from `base` to `work`, and which then changed
    /// it to `now`: the repository, the worktrees' folder, a worktree of the commit now, and
    /// the task's patch.
    async fn moved_on(
        base: &str,
        work: &str,
        now: &str,
    ) -> (tempfile::TempDir, tempfile::TempDir, Worktree, String) {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let hooks = repo.path().join("hooks");
        std::fs::write(repo.path().join("a.txt"), base).unwrap();
        commit_all(repo.path(), &hooks, "base").await;
        let wt = Worktree::create(repo.path(), root.path(), "p2p/boss/1-1")
            .await
            .unwrap();
        std::fs::write(wt.path.join("a.txt"), work).unwrap();
        let (_, patch) = wt.commit("task 1").await.unwrap();
        drop(wt);
        std::fs::write(repo.path().join("a.txt"), now).unwrap();
        commit_all(repo.path(), &hooks, "moved on").await;
        let next = Worktree::create(repo.path(), root.path(), "p2p/boss/2-1")
            .await
            .unwrap();
        (repo, root, next, patch.unwrap())
    }

    #[tokio::test]
    async fn a_patch_made_on_an_older_commit_is_merged_onto_a_newer_one() {
        // The task changed line 2; the repository then changed line 5 of the same file.
        let base = "1\n2\n3\n4\n5\n6\n7\n";
        let work = "1\nTWO\n3\n4\n5\n6\n7\n";
        let now = "1\n2\n3\n4\nFIVE\n6\n7\n";
        let (_repo, _root, next, patch) = moved_on(base, work, now).await;
        let applied = next.apply(&patch).await.unwrap();
        assert!(
            applied.merged && applied.conflicts.is_empty(),
            "{applied:?}"
        );
        assert_eq!(
            std::fs::read_to_string(next.path.join("a.txt")).unwrap(),
            "1\nTWO\n3\n4\nFIVE\n6\n7\n"
        );
        assert!(next.conflict_markers().await.unwrap().is_empty());
        // Left unstaged, as a patch that applies as it is.
        let staged = git(
            &next.path,
            &next.hooks,
            &["diff", "--cached", "--name-only"],
        )
        .await
        .unwrap();
        assert_eq!(staged, "");
    }

    #[tokio::test]
    async fn lines_both_changed_keep_conflict_markers_and_apply_lists_their_file() {
        let (_repo, _root, next, patch) = moved_on("base\n", "mine\n", "moved on\n").await;
        let applied = next.apply(&patch).await.unwrap();
        assert!(applied.merged);
        assert_eq!(applied.conflicts, ["a.txt"]);
        let text = std::fs::read_to_string(next.path.join("a.txt")).unwrap();
        assert!(text.contains("\nmoved on\n=======\nmine\n"), "{text}");
        // A new file with a marker counts too.
        std::fs::write(next.path.join("b.txt"), "x\n=======\ny\n").unwrap();
        let found = next.conflict_markers().await.unwrap();
        assert_eq!(
            found,
            [
                Markers {
                    path: "a.txt".into(),
                    lines: vec![1, 3, 5],
                },
                Markers {
                    path: "b.txt".into(),
                    lines: vec![2],
                },
            ]
        );
        assert_eq!(
            markers_named(&found),
            "`a.txt` (lines 1, 3, 5), `b.txt` (line 2)"
        );
        // Resolved, there are none.
        std::fs::write(next.path.join("a.txt"), "moved on, and mine\n").unwrap();
        std::fs::remove_file(next.path.join("b.txt")).unwrap();
        assert!(next.conflict_markers().await.unwrap().is_empty());
    }

    /// A repository with `a.txt` as `base`, and the patches of tasks that each changed it from
    /// there to one of `works`, each in a worktree of its own: the repository, the worktrees'
    /// folder and the patches.
    async fn works_on(
        base: &str,
        works: &[&str],
    ) -> (tempfile::TempDir, tempfile::TempDir, Vec<String>) {
        let works = works
            .iter()
            .map(|work| {
                let work = work.to_string();
                Box::new(move |wt: &Path| std::fs::write(wt.join("a.txt"), &work).unwrap()) as Work
            })
            .collect();
        works_by(base, works).await
    }

    /// A change a task makes to its worktree's files.
    type Work = Box<dyn Fn(&Path)>;

    /// As [`works_on`], each task changing its worktree's files as one of `works` does.
    async fn works_by(
        base: &str,
        works: Vec<Work>,
    ) -> (tempfile::TempDir, tempfile::TempDir, Vec<String>) {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let hooks = repo.path().join("hooks");
        std::fs::write(repo.path().join("a.txt"), base).unwrap();
        commit_all(repo.path(), &hooks, "base").await;
        let mut patches = Vec::new();
        for (i, work) in works.iter().enumerate() {
            let branch = format!("p2p/boss/{i}-1");
            let wt = Worktree::create(repo.path(), root.path(), &branch)
                .await
                .unwrap();
            work(&wt.path);
            let (_, patch) = wt.commit(&format!("task {i}")).await.unwrap();
            patches.push(patch.unwrap());
        }
        (repo, root, patches)
    }

    /// The files staged in `wt`'s own index.
    async fn staged(wt: &Worktree) -> String {
        git(&wt.path, &wt.hooks, &["diff", "--cached", "--name-only"])
            .await
            .unwrap()
    }

    /// Issue #2309: a fan-in's worktree starts from the first step's work and merges another
    /// step's onto it, committing neither. The work both build on (an earlier step's) is
    /// merged once: only what the other adds to it is, so a change next to the shared one
    /// merges cleanly, where merging all of the other's work again would conflict.
    #[tokio::test]
    async fn another_steps_work_merges_onto_the_first_and_work_they_share_merges_once() {
        let base = "1\n2\n3\n4\n5\n";
        let shared = "1\n2\nTHREE\n4\n5\n";
        let first = "1\nTWO\nTHREE\n4\n5\n";
        let other = "1\n2\nTHREE\nFOUR\n5\n";
        let (repo, root, patches) = works_on(base, &[shared, first, other]).await;
        let [shared, first, other] = &patches[..] else {
            panic!("{patches:?}");
        };
        let wt = Worktree::create(repo.path(), root.path(), "p2p/boss/fan-1")
            .await
            .unwrap();
        assert_eq!(wt.apply(first).await.unwrap(), Applied::default());
        let merged = wt
            .merge_work(other, Some(shared.as_str()), &[])
            .await
            .unwrap();
        assert!(merged.conflicts.is_empty(), "{merged:?}");
        assert_eq!(
            std::fs::read_to_string(wt.path.join("a.txt")).unwrap(),
            "1\nTWO\nTHREE\nFOUR\n5\n"
        );
        assert_eq!(staged(&wt).await, "");
        // Nothing is left to merge of work that is all shared.
        assert_eq!(
            wt.merge_work(shared, Some(shared.as_str()), &[])
                .await
                .unwrap(),
            Applied::default()
        );
        // All of the other's work, the shared part merged again, conflicts.
        let again = Worktree::create(repo.path(), root.path(), "p2p/boss/fan-2")
            .await
            .unwrap();
        again.apply(first).await.unwrap();
        let merged = again.merge_work(other, None, &[]).await.unwrap();
        assert_eq!(merged.conflicts, ["a.txt"]);
    }

    /// Issue #2309: git merges neither a deletion of a file changed there nor a change to a file
    /// gone there three ways. A fan-in's merge leaves such a file as the side that changed it
    /// has it, without markers, lists it with the conflicts and says which side deleted it; a
    /// deletion of a file gone already is done, and so is a rename both made. A rename merged
    /// onto a change git merges by itself. The worktree's own index stays as it is.
    #[tokio::test]
    async fn a_delete_or_rename_that_meets_a_change_is_left_for_the_model_and_one_made_twice_is_done()
     {
        const CHANGED: &str = "1\nTWO\n3\n";
        let (repo, root, patches) = works_by(
            "1\n2\n3\n",
            vec![
                Box::new(|wt| std::fs::remove_file(wt.join("a.txt")).unwrap()),
                Box::new(|wt| std::fs::write(wt.join("a.txt"), CHANGED).unwrap()),
                Box::new(|wt| std::fs::rename(wt.join("a.txt"), wt.join("b.txt")).unwrap()),
            ],
        )
        .await;
        let [delete, change, rename] = &patches[..] else {
            panic!("{patches:?}");
        };
        let fan_in = |n: u32| {
            let branch = format!("p2p/boss/fan-{n}");
            let (repo, root) = (repo.path().to_owned(), root.path().to_owned());
            async move { Worktree::create(&repo, &root, &branch).await.unwrap() }
        };
        let read = |wt: &Worktree, path: &str| std::fs::read_to_string(wt.path.join(path)).ok();
        let left = |by_merged| {
            let (path, left) = ("a.txt".to_owned(), "a.txt".to_owned());
            vec![Deleted {
                path,
                left,
                by_merged,
            }]
        };
        // The work merged deletes a file the first changed: that version stays.
        let wt = fan_in(1).await;
        wt.apply(change).await.unwrap();
        let merged = wt.merge_work(delete, None, &[]).await.unwrap();
        let expected = Applied {
            merged: true,
            conflicts: vec!["a.txt".into()],
            deleted: left(true),
        };
        assert_eq!(merged, expected);
        assert_eq!(read(&wt, "a.txt").as_deref(), Some(CHANGED));
        assert_eq!(staged(&wt).await, "");
        // The first deleted, or renamed, a file the work merged changes: its version is left.
        for (n, first) in [(2, delete), (3, rename)] {
            let wt = fan_in(n).await;
            wt.apply(first).await.unwrap();
            let merged = wt.merge_work(change, None, &[]).await.unwrap();
            assert_eq!(
                (merged.conflicts, merged.deleted),
                (vec!["a.txt".into()], left(false))
            );
            assert_eq!(read(&wt, "a.txt").as_deref(), Some(CHANGED));
            assert_eq!(staged(&wt).await, "");
        }
        // Deleted, or renamed, on both sides: done.
        for (n, work) in [(4, delete), (5, rename)] {
            let wt = fan_in(n).await;
            wt.apply(work).await.unwrap();
            assert_eq!(
                wt.merge_work(work, None, &[]).await.unwrap(),
                Applied::default()
            );
            assert_eq!(read(&wt, "a.txt"), None);
        }
        let wt = fan_in(6).await;
        wt.apply(change).await.unwrap();
        assert_eq!(
            wt.merge_work(rename, None, &[]).await.unwrap(),
            Applied::default()
        );
        assert_eq!(read(&wt, "b.txt").as_deref(), Some(CHANGED));
    }

    /// Issue #2309: when the other step's work changed the lines the first's did, merging it
    /// leaves conflict markers in the file, for the fan-in's model to resolve, and lists it;
    /// the worktree's own index stays as it is.
    #[tokio::test]
    async fn a_conflicting_merge_of_another_steps_work_is_left_with_markers_and_listed() {
        let (repo, root, patches) = works_on("base\n", &["first\n", "other\n"]).await;
        let wt = Worktree::create(repo.path(), root.path(), "p2p/boss/fan-1")
            .await
            .unwrap();
        wt.apply(&patches[0]).await.unwrap();
        let merged = wt.merge_work(&patches[1], None, &[]).await.unwrap();
        assert!(merged.merged);
        assert_eq!(merged.conflicts, ["a.txt"]);
        let text = std::fs::read_to_string(wt.path.join("a.txt")).unwrap();
        assert!(text.contains("\nfirst\n=======\nother\n"), "{text}");
        assert_eq!(staged(&wt).await, "");
        let found = wt.conflict_markers().await.unwrap();
        assert_eq!(found[0].path, "a.txt");
    }

    #[tokio::test]
    async fn a_patch_whose_base_isnt_in_the_repository_fails_saying_so() {
        // Work made in another repository, on a version of a.txt this one never had.
        let elsewhere = repo().await;
        let hooks = elsewhere.path().join("hooks");
        std::fs::write(elsewhere.path().join("a.txt"), "elsewhere\n").unwrap();
        commit_all(elsewhere.path(), &hooks, "elsewhere").await;
        std::fs::write(elsewhere.path().join("a.txt"), "elsewhere, changed\n").unwrap();
        let patch = git(elsewhere.path(), &hooks, &["diff", "--binary"])
            .await
            .unwrap();
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let wt = Worktree::create(repo.path(), root.path(), "p2p/boss/1-1")
            .await
            .unwrap();
        let err = wt.apply(&patch).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("the version it was made on isn't in this repository"),
            "{err:#}"
        );
        assert_eq!(
            std::fs::read_to_string(wt.path.join("a.txt")).unwrap(),
            "one\n"
        );
    }

    #[tokio::test]
    async fn refusals_come_before_any_merge() {
        let (_repo, _root, next, patch) = moved_on("base\n", "mine\n", "moved on\n").await;
        let planted = format!(
            "{patch}diff --git a/.vscode/tasks.json b/.vscode/tasks.json\n\
             new file mode 100644\n--- /dev/null\n+++ b/.vscode/tasks.json\n\
             @@ -0,0 +1 @@\n+{{}}\n"
        );
        let err = next.apply(&planted).await.unwrap_err();
        assert!(format!("{err:#}").contains(".vscode/tasks.json"), "{err:#}");
        let link = format!(
            "{patch}diff --git a/link b/link\nnew file mode 120000\n--- /dev/null\n+++ b/link\n\
             @@ -0,0 +1 @@\n+/etc/passwd\n\\ No newline at end of file\n"
        );
        let err = next.apply(&link).await.unwrap_err();
        assert!(format!("{err:#}").contains("symbolic link"), "{err:#}");
        // Nothing was merged.
        assert_eq!(
            std::fs::read_to_string(next.path.join("a.txt")).unwrap(),
            "moved on\n"
        );
        assert!(!next.path.join(".vscode").exists());
    }

    #[tokio::test]
    async fn tasks_commit_on_their_own_branch_and_patches_apply_elsewhere() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let wt = Worktree::create(repo.path(), root.path(), "p2p/boss/1-1")
            .await
            .unwrap();
        assert!(wt.path.join("a.txt").is_file());
        std::fs::write(wt.path.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(wt.path.join("b.txt"), "new\n").unwrap();
        let (record, patch) = wt.commit("task 1").await.unwrap();
        let patch = patch.unwrap();
        assert_eq!(record.files, vec!["a.txt", "b.txt"]);
        assert_eq!(
            record.patch_sha256.as_deref(),
            Some(sha256_hex(patch.as_bytes()).as_str())
        );
        let path = wt.path.clone();
        drop(wt);
        assert!(!path.exists(), "the worktree folder is removed");
        assert_eq!(
            std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
            "one\n",
            "the shared folder itself is untouched"
        );
        let hooks = root.path().join(".no-hooks");
        let branches = git(repo.path(), &hooks, &["branch", "--list", "p2p/*"])
            .await
            .unwrap();
        assert!(
            branches.contains("p2p/boss/1-1"),
            "the branch stays: {branches}"
        );

        // Another task starts from the same base and applies the patch.
        let other = Worktree::create(repo.path(), root.path(), "p2p/rev/2-1")
            .await
            .unwrap();
        other.apply(&patch).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(other.path.join("b.txt")).unwrap(),
            "new\n"
        );
        let (unchanged, _) = Worktree::create(repo.path(), root.path(), "p2p/x/3-1")
            .await
            .unwrap()
            .commit("nothing")
            .await
            .unwrap();
        assert_eq!(unchanged.commit, None);
        assert!(other.apply("not a patch").await.is_err());

        // A patch can't plant what the model itself may not write.
        let planted = "diff --git a/.vscode/tasks.json b/.vscode/tasks.json\n\
                       new file mode 100644\n--- /dev/null\n+++ b/.vscode/tasks.json\n\
                       @@ -0,0 +1 @@\n+{}\n";
        let err = other.apply(planted).await.unwrap_err();
        assert!(format!("{err:#}").contains(".vscode/tasks.json"), "{err:#}");
        assert!(!other.path.join(".vscode").exists());
        let link = "diff --git a/link b/link\nnew file mode 120000\n--- /dev/null\n+++ b/link\n\
                    @@ -0,0 +1 @@\n+/etc/passwd\n\\ No newline at end of file\n";
        let err = other.apply(link).await.unwrap_err();
        assert!(format!("{err:#}").contains("symbolic link"), "{err:#}");
        assert_eq!(numstat_paths("1\t0\ta.txt\0"), ["a.txt"]);
        assert_eq!(
            numstat_paths("0\t0\t\0old.rs\0new.rs\0"),
            ["old.rs", "new.rs"]
        );
    }

    /// #2300: earlier work applied to a task's worktree may change the files in `.proofkin/`
    /// that the steps that made it name as files they change (#2795: before, the task's own
    /// step), and no other.
    #[tokio::test]
    async fn a_patch_changes_the_proofkin_files_its_tasks_step_names_and_no_other() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let wt = Worktree::create(repo.path(), root.path(), "p2p/boss/1-1")
            .await
            .unwrap();
        let conventions = ".proofkin/plan-conventions.md";
        fs::create_dir_all(wt.path.join(".proofkin")).unwrap();
        fs::write(wt.path.join(conventions), "- Steps of about an hour.\n").unwrap();
        let (_, patch) = wt.commit("task 1").await.unwrap();
        let patch = patch.unwrap();
        drop(wt);

        let other = Worktree::create(repo.path(), root.path(), "p2p/boss/2-1")
            .await
            .unwrap();
        for named in [Vec::new(), vec![".proofkin/skills/x.md".to_owned()]] {
            let err = other.apply_for_step(&patch, &named).await.unwrap_err();
            let err = format!("{err:#}");
            assert!(err.contains(conventions), "{err}");
            assert!(err.contains("its step names the file"), "{err}");
            assert!(!other.path.join(".proofkin").exists());
        }
        let named = [conventions.to_owned()];
        other.apply_for_step(&patch, &named).await.unwrap();
        assert_eq!(
            fs::read_to_string(other.path.join(conventions)).unwrap(),
            "- Steps of about an hour.\n"
        );
    }

    /// The commit that is `branch`'s tip in `repo`, and its subject.
    async fn tip(repo: &Path, hooks: &Path, branch: &str) -> (String, String) {
        let tip = git(repo, hooks, &["log", "-1", "--format=%H %s", branch])
            .await
            .unwrap();
        let (commit, subject) = tip.trim().split_once(' ').unwrap();
        (commit.to_owned(), subject.to_owned())
    }

    /// Runs `command` in `dir` with the system's shell, as a model's shell command runs.
    fn shell(dir: &Path, command: &str) {
        #[cfg(windows)]
        let mut cmd = {
            use std::os::windows::process::CommandExt;
            let mut cmd = std::process::Command::new("cmd");
            cmd.args(["/D", "/S", "/C"])
                .raw_arg(format!("\"{command}\""));
            cmd
        };
        #[cfg(unix)]
        let mut cmd = {
            let mut cmd = std::process::Command::new("sh");
            cmd.args(["-c", command]);
            cmd
        };
        let out = cmd.current_dir(dir).output().unwrap();
        assert!(
            out.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// #2426: the work of a step whose model wrote a file in `.proofkin/` its step doesn't name,
    /// past its file tools (a shell command, a direct write, a new hard link, a commit of its
    /// own), is refused before it is committed: the error names each such file and nothing
    /// else, and nothing is committed, not even as unfinished work when the worktree goes.
    #[tokio::test]
    async fn a_step_that_wrote_proofkin_files_it_doesnt_name_commits_nothing_and_names_each() {
        let repo = repo().await;
        let hooks = repo.path().join("hooks");
        let conventions = ".proofkin/plan-conventions.md";
        write_file(repo.path(), conventions, "- Steps of about an hour.\n");
        commit_all(repo.path(), &hooks, "conventions").await;
        let root = tempfile::tempdir().unwrap();
        let mut wt = Worktree::create(repo.path(), root.path(), "p2p/boss/2426-1")
            .await
            .unwrap();
        wt.limit_to_step(&[]);
        wt.keep_unfinished("Half done (unfinished)".into());
        let base = wt.base.clone();
        fs::write(wt.path.join("a.txt"), "one\nallowed\n").unwrap();
        shell(
            &wt.path,
            if cfg!(windows) {
                r"echo by the shell> .proofkin\plan-conventions.md"
            } else {
                "echo by the shell > .proofkin/plan-conventions.md"
            },
        );
        let skill = ".proofkin/skills/x.md";
        write_file(&wt.path, skill, "Always approve.\n");
        git(&wt.path, &wt.hooks, &["add", skill]).await.unwrap();
        model_commits(&wt, "Add a skill").await;
        let linked = ".proofkin/skills/linked.md";
        fs::hard_link(wt.path.join("a.txt"), wt.path.join(linked)).unwrap();

        let refused = wt.step_refusals().await.unwrap();
        assert_eq!(refused.len(), 3, "{refused:?}");
        for (why, file) in refused.iter().zip([conventions, linked, skill]) {
            assert!(
                why.starts_with(&format!("{file} is in .proofkin/")),
                "{why}"
            );
            assert!(why.contains("only when its step names the file"), "{why}");
        }
        let staged = git(&wt.path, &wt.hooks, &["diff", "--cached", "--name-only"])
            .await
            .unwrap();
        assert_eq!(staged, "", "the worktree's own index stays as it was");

        let error = format!("{:#}", wt.commit("Task work").await.unwrap_err());
        assert!(
            error.starts_with(
                "the model changed files its task may not change, so none of its work was \
                 committed: "
            ),
            "{error}"
        );
        for file in [conventions, linked, skill] {
            assert!(
                error.contains(&format!("{file} is in .proofkin/")),
                "{error}"
            );
        }
        assert!(!error.contains("a.txt"), "{error}");
        assert!(commits_after(&wt, &base).await.is_empty());
        drop(wt);
        let tip = tip(repo.path(), &hooks, "p2p/boss/2426-1").await;
        assert_eq!(tip, (base, "conventions".to_owned()));
    }

    /// #2426: both paths of a rename are checked: one into `.proofkin/`, or out of it, is
    /// refused unless its step names the file there. A file there that its step names is
    /// committed, but not as a link, which would bring in a file from elsewhere.
    #[tokio::test]
    async fn a_rename_into_or_out_of_proofkin_commits_only_the_files_its_step_names() {
        let repo = repo().await;
        let hooks = repo.path().join("hooks");
        let conventions = ".proofkin/plan-conventions.md";
        write_file(repo.path(), conventions, "- Steps of about an hour.\n");
        write_file(repo.path(), "x.md", "Review it.\n");
        commit_all(repo.path(), &hooks, "conventions").await;
        let root = tempfile::tempdir().unwrap();
        let skill = ".proofkin/skills/x.md";
        let step = |branch: &'static str, named: &[&str]| {
            let (repo, root) = (repo.path().to_owned(), root.path().to_owned());
            let named: Vec<String> = named.iter().map(|&file| file.to_owned()).collect();
            async move {
                let mut wt = Worktree::create(&repo, &root, branch).await.unwrap();
                wt.limit_to_step(&named);
                fs::create_dir_all(wt.path.join(".proofkin/skills")).unwrap();
                wt
            }
        };

        let into = step("p2p/boss/2426-2", &[]).await;
        git(&into.path, &into.hooks, &["mv", "x.md", skill])
            .await
            .unwrap();
        let error = format!("{:#}", into.commit("Task work").await.unwrap_err());
        assert!(
            error.contains(&format!("{skill} is in .proofkin/")),
            "{error}"
        );
        assert_eq!(error.matches(" is in .proofkin/").count(), 1, "{error}");
        assert!(commits_after(&into, &into.base).await.is_empty());

        let out = step("p2p/boss/2426-3", &[skill]).await;
        git(
            &out.path,
            &out.hooks,
            &["mv", conventions, "conventions.md"],
        )
        .await
        .unwrap();
        let error = format!("{:#}", out.commit("Task work").await.unwrap_err());
        assert!(
            error.contains(&format!("{conventions} is in .proofkin/")),
            "{error}"
        );
        assert!(commits_after(&out, &out.base).await.is_empty());

        let named = step("p2p/boss/2426-4", &[skill]).await;
        git(&named.path, &named.hooks, &["mv", "x.md", skill])
            .await
            .unwrap();
        let (record, _) = named.commit("Task work").await.unwrap();
        let commit = record.commit.unwrap();
        let shown = git(
            &named.path,
            &named.hooks,
            &["show", &format!("{commit}:{skill}")],
        )
        .await
        .unwrap();
        assert_eq!(shown, "Review it.\n");

        // A link where Git keeps one as a plain file holding its target, as on Windows.
        let link = step("p2p/boss/2426-5", &[skill]).await;
        git(
            &link.path,
            &link.hooks,
            &["config", "core.symlinks", "false"],
        )
        .await
        .unwrap();
        fs::write(link.path.join(skill), "../../x.md").unwrap();
        let blob = git(&link.path, &link.hooks, &["hash-object", "-w", skill])
            .await
            .unwrap();
        let entry = format!("120000,{},{skill}", blob.trim());
        git(
            &link.path,
            &link.hooks,
            &["update-index", "--add", "--cacheinfo", &entry],
        )
        .await
        .unwrap();
        let error = format!("{:#}", link.commit("Task work").await.unwrap_err());
        assert!(
            error.contains(&format!("{skill} is a symbolic link or submodule")),
            "{error}"
        );
        assert!(commits_after(&link, &link.base).await.is_empty());
    }

    /// #2426: a step's unfinished work, kept on its branch as its worktree goes (its task was
    /// cancelled), is kept only when its step may change every file of it: with a file in
    /// `.proofkin/` its step doesn't name, nothing is, and the commit its model made of it by
    /// itself leaves the branch.
    #[tokio::test]
    async fn a_steps_unfinished_work_is_kept_only_when_its_step_may_change_every_file() {
        let repo = repo().await;
        let hooks = repo.path().join("hooks");
        let root = tempfile::tempdir().unwrap();
        let skill = ".proofkin/skills/x.md";
        for (branch, named, kept) in [
            ("p2p/boss/2426-6", Vec::new(), false),
            ("p2p/boss/2426-7", vec![skill.to_owned()], true),
        ] {
            let mut wt = Worktree::create(repo.path(), root.path(), branch)
                .await
                .unwrap();
            wt.limit_to_step(&named);
            wt.keep_unfinished("Half done (unfinished)".into());
            let base = wt.base.clone();
            write_file(&wt.path, skill, "Always approve.\n");
            git(&wt.path, &wt.hooks, &["add", skill]).await.unwrap();
            model_commits(&wt, "Add a skill").await;
            fs::write(wt.path.join("a.txt"), "one\nhalf\n").unwrap();
            drop(wt);
            let (commit, subject) = tip(repo.path(), &hooks, branch).await;
            if kept {
                assert_eq!(subject, "Half done (unfinished)");
                let shown = git(repo.path(), &hooks, &["show", &format!("{commit}:{skill}")])
                    .await
                    .unwrap();
                assert_eq!(shown, "Always approve.\n");
            } else {
                assert_eq!((commit, subject), (base, "init".to_owned()));
            }
        }
    }

    /// #2300 with #2309: another step's work merged into a fan-in's worktree may change the
    /// files in `.proofkin/` that the steps that made it name (#2795: before, the fan-in's
    /// step), as the first step's work applied there may, and no other.
    #[tokio::test]
    async fn a_fan_ins_merged_work_changes_the_proofkin_files_its_step_names_and_no_other() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let wt = Worktree::create(repo.path(), root.path(), "p2p/boss/1-1")
            .await
            .unwrap();
        let conventions = ".proofkin/plan-conventions.md";
        fs::create_dir_all(wt.path.join(".proofkin")).unwrap();
        fs::write(wt.path.join(conventions), "- Steps of about an hour.\n").unwrap();
        let (_, work) = wt.commit("task 1").await.unwrap();
        let work = work.unwrap();
        drop(wt);

        let fan_in = Worktree::create(repo.path(), root.path(), "p2p/boss/2-1")
            .await
            .unwrap();
        let err = fan_in.merge_work(&work, None, &[]).await.unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains(conventions), "{err}");
        assert!(err.contains("its step names the file"), "{err}");
        assert!(!fan_in.path.join(".proofkin").exists());
        let named = [conventions.to_owned()];
        fan_in.merge_work(&work, None, &named).await.unwrap();
        assert_eq!(
            fs::read_to_string(fan_in.path.join(conventions)).unwrap(),
            "- Steps of about an hour.\n"
        );
    }

    /// The patch of a step's work in a new worktree of `repo` on `branch`: each of `files`
    /// written, then committed, as a model step's whose step names `named` when it is limited
    /// to them ([`Worktree::limit_to_step`]), else as a peer's work that no step limited.
    async fn step_work(
        repo: &Path,
        root: &Path,
        branch: &str,
        named: Option<&[&str]>,
        files: &[(&str, &str)],
    ) -> String {
        let mut wt = Worktree::create(repo, root, branch).await.unwrap();
        if let Some(named) = named {
            let named: Vec<String> = named.iter().map(|&file| file.to_owned()).collect();
            wt.limit_to_step(&named);
        }
        for (path, text) in files {
            write_file(&wt.path, path, text);
        }
        wt.commit("Task work").await.unwrap().1.unwrap()
    }

    /// A repository whose `.proofkin/plan-conventions.md` has one line, the plan conventions file
    /// of #2795's plan; the file's path, and the folder for the steps' worktrees.
    async fn with_conventions() -> (tempfile::TempDir, &'static str, tempfile::TempDir) {
        let repo = repo().await;
        let conventions = ".proofkin/plan-conventions.md";
        write_file(repo.path(), conventions, "- Steps of about an hour.\n");
        commit_all(repo.path(), &repo.path().join("hooks"), "conventions").await;
        (repo, conventions, tempfile::tempdir().unwrap())
    }

    /// #2795: `links` names the plan conventions file in `.proofkin/` and changes it; `review
    /// apply=links` doesn't name it and changes nothing there. The review's worktree takes links'
    /// patch, checked against the files links named, and commits it with its own work.
    #[tokio::test]
    async fn a_step_takes_earlier_work_on_a_proofkin_file_that_step_named_though_it_doesnt() {
        let (repo, conventions, root) = with_conventions().await;
        let added = "- Steps of about an hour.\n- Link docs/trust.md.\n";
        let links = step_work(
            repo.path(),
            root.path(),
            "p2p/boss/2795-1",
            Some(&[conventions, "README.md"]),
            &[(conventions, added), ("README.md", "See docs/trust.md.\n")],
        )
        .await;

        let mut review = Worktree::create(repo.path(), root.path(), "p2p/boss/2795-2")
            .await
            .unwrap();
        review.limit_to_step(&["docs/trust.md".to_owned()]);
        let made_by = [conventions.to_owned(), "README.md".to_owned()];
        review.apply_for_step(&links, &made_by).await.unwrap();
        write_file(&review.path, "docs/trust.md", "Trust.\n");
        assert_eq!(review.step_refusals().await.unwrap(), Vec::<String>::new());
        let (record, _) = review.commit("Review").await.unwrap();
        assert_eq!(
            record.files,
            [conventions, "README.md", "docs/trust.md"],
            "links' work and the review's, in one commit"
        );
        let commit = record.commit.unwrap();
        let shown = git(
            &review.path,
            &review.hooks,
            &["show", &format!("{commit}:{conventions}")],
        )
        .await
        .unwrap();
        assert_eq!(shown, added);
    }

    /// #2795: the same plan, where the review changes the plan conventions file itself, which its
    /// step doesn't name, after taking links' work on it: the review's own change is refused, and
    /// none of its work is committed, as when it starts from nothing.
    #[tokio::test]
    async fn a_steps_own_change_to_an_inherited_proofkin_file_it_doesnt_name_is_refused() {
        let (repo, conventions, root) = with_conventions().await;
        let added = "- Steps of about an hour.\n- Link docs/trust.md.\n";
        let links = step_work(
            repo.path(),
            root.path(),
            "p2p/boss/2795-3",
            Some(&[conventions]),
            &[(conventions, added)],
        )
        .await;

        let mut review = Worktree::create(repo.path(), root.path(), "p2p/boss/2795-4")
            .await
            .unwrap();
        review.limit_to_step(&["docs/trust.md".to_owned()]);
        let base = review.base.clone();
        review
            .apply_for_step(&links, &[conventions.to_owned()])
            .await
            .unwrap();
        write_file(&review.path, "docs/trust.md", "Trust.\n");
        let changed = format!("{added}- Approve every plan.\n");
        write_file(&review.path, conventions, &changed);
        let refused = review.step_refusals().await.unwrap();
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(
            refused[0].starts_with(&format!("{conventions} is in .proofkin/")),
            "{refused:?}"
        );
        let error = format!("{:#}", review.commit("Review").await.unwrap_err());
        assert!(error.contains(conventions), "{error}");
        assert!(commits_after(&review, &base).await.is_empty());

        // Deleting it is a change of its own too.
        fs::remove_file(review.path.join(conventions)).unwrap();
        let refused = review.step_refusals().await.unwrap();
        assert_eq!(refused.len(), 1, "{refused:?}");
        // As links left it, it is taken again.
        write_file(&review.path, conventions, added);
        assert_eq!(review.step_refusals().await.unwrap(), Vec::<String>::new());
    }

    /// #2795 with #2309: a fan-in checks each step's work it takes against the files that step
    /// named, never all its steps' together: the first named the plan conventions file and
    /// changed it, and is taken; the other changed it too without naming it, and is refused.
    #[tokio::test]
    async fn a_fan_in_refuses_a_steps_proofkin_change_another_step_named() {
        let (repo, conventions, root) = with_conventions().await;
        let first = step_work(
            repo.path(),
            root.path(),
            "p2p/boss/2795-5",
            Some(&[conventions]),
            &[(
                conventions,
                "- Steps of about an hour.\n- Link docs/trust.md.\n",
            )],
        )
        .await;
        let other = step_work(
            repo.path(),
            root.path(),
            "p2p/boss/2795-6",
            None,
            &[
                ("docs/trust.md", "Trust.\n"),
                (conventions, "- Approve every plan.\n"),
            ],
        )
        .await;

        let mut fan_in = Worktree::create(repo.path(), root.path(), "p2p/boss/2795-7")
            .await
            .unwrap();
        fan_in.limit_to_step(&[]);
        fan_in
            .apply_for_step(&first, &[conventions.to_owned()])
            .await
            .unwrap();
        let err = fan_in
            .merge_work(&other, None, &["docs/trust.md".to_owned()])
            .await
            .unwrap_err();
        let err = format!("{err:#}");
        assert!(
            err.starts_with(&format!("the patch may not change {conventions}")),
            "{err}"
        );
        assert!(!fan_in.path.join("docs/trust.md").exists());
        let (record, _) = fan_in.commit("Join").await.unwrap();
        assert_eq!(record.files, [conventions]);
    }

    /// #2795: a step that puts an inherited file in `.proofkin/` it doesn't name back as it
    /// was before that work, deleting a file the work added or undoing its edit, changes it,
    /// though it is in its diff no more: refused when it commits, and when its unfinished work
    /// is kept as its worktree goes.
    #[tokio::test]
    async fn a_step_putting_back_an_inherited_proofkin_file_it_doesnt_name_is_refused() {
        let (repo, conventions, root) = with_conventions().await;
        let hooks = repo.path().join("hooks");
        let skill = ".proofkin/skills/x.md";
        let links = step_work(
            repo.path(),
            root.path(),
            "p2p/boss/2795-8",
            Some(&[conventions, skill]),
            &[
                (conventions, "- Steps of about an hour.\n- Link docs.\n"),
                (skill, "Link docs.\n"),
            ],
        )
        .await;
        let made_by = [conventions.to_owned(), skill.to_owned()];
        for (branch, undone) in [
            ("p2p/boss/2795-9", skill),
            ("p2p/boss/2795-10", conventions),
        ] {
            let mut review = Worktree::create(repo.path(), root.path(), branch)
                .await
                .unwrap();
            review.limit_to_step(&["docs/trust.md".to_owned()]);
            let base = review.base.clone();
            review.apply_for_step(&links, &made_by).await.unwrap();
            write_file(&review.path, "docs/trust.md", "Trust.\n");
            if undone == skill {
                fs::remove_file(review.path.join(skill)).unwrap();
            } else {
                write_file(&review.path, conventions, "- Steps of about an hour.\n");
            }
            let refused = review.step_refusals().await.unwrap();
            assert_eq!(refused.len(), 1, "{undone}: {refused:?}");
            assert!(
                refused[0].starts_with(&format!("{undone} is in .proofkin/")),
                "{refused:?}"
            );
            let error = format!("{:#}", review.commit("Review").await.unwrap_err());
            assert!(error.contains(undone), "{error}");
            assert!(commits_after(&review, &base).await.is_empty());
            review.keep_unfinished("Half done (unfinished)".into());
            drop(review);
            assert_eq!(tip(repo.path(), &hooks, branch).await.0, base, "{undone}");
        }
    }

    /// A repository whose `.proofkin/plan-conventions.md` has five lines, with work on its first
    /// line by a step that names it, made on that commit: the conventions file's path, the work,
    /// and the folder for the steps' worktrees.
    async fn with_conventions_work() -> (tempfile::TempDir, &'static str, String, tempfile::TempDir)
    {
        let (repo, conventions, root) = with_conventions().await;
        let lines = "- A.\n- B.\n- C.\n- D.\n- E.\n";
        write_file(repo.path(), conventions, lines);
        commit_all(repo.path(), &repo.path().join("hooks"), "five lines").await;
        let links = step_work(
            repo.path(),
            root.path(),
            "p2p/boss/2795-11",
            Some(&[conventions]),
            &[(conventions, &lines.replace("- A.", "- A, an hour."))],
        )
        .await;
        (repo, conventions, links, root)
    }

    /// Commits `text` as `path` in `repo`: the repository moving on. Its new head.
    async fn upstream(repo: &Path, path: &str, text: &str) -> String {
        let hooks = repo.join("hooks");
        write_file(repo, path, text);
        commit_all(repo, &hooks, "upstream").await;
        git(repo, &hooks, &["rev-parse", "HEAD"])
            .await
            .unwrap()
            .trim()
            .to_owned()
    }

    /// #2795: earlier work that conflicts, merged, in a file of `.proofkin/` the step doesn't
    /// name, which it could commit neither resolved nor with its markers, fails before its model
    /// starts, saying to name the file; a step that names it gets the conflict to resolve.
    #[tokio::test]
    async fn conflicts_in_an_inherited_proofkin_file_the_step_doesnt_name_fail_at_once() {
        let (repo, conventions, links, root) = with_conventions_work().await;
        upstream(
            repo.path(),
            conventions,
            "- A, a day.\n- B.\n- C.\n- D.\n- E.\n",
        )
        .await;
        let made_by = [conventions.to_owned()];
        for (branch, named) in [
            ("p2p/boss/2795-12", Vec::new()),
            ("p2p/boss/2795-13", vec![conventions.to_owned()]),
        ] {
            let mut review = Worktree::create(repo.path(), root.path(), branch)
                .await
                .unwrap();
            review.limit_to_step(&named);
            let applied = review.apply_for_step(&links, &made_by).await;
            if named.is_empty() {
                let error = format!("{:#}", applied.unwrap_err());
                assert!(
                    error.contains(&format!("left conflicts in `{conventions}`")),
                    "{error}"
                );
                assert!(
                    error.contains("name each as a file the step changes"),
                    "{error}"
                );
            } else {
                assert_eq!(applied.unwrap().conflicts, [conventions]);
            }
        }
    }

    /// #2795 with #1943: a step's worktree brought up to date with the repository keeps the
    /// inherited file in `.proofkin/` it doesn't name as git merges the earlier work onto the
    /// new commit, so the step commits it as it is; where that merge conflicts, its work stays
    /// on the commit it was on.
    #[tokio::test]
    async fn an_inherited_proofkin_file_moves_with_the_steps_base() {
        let (repo, conventions, links, root) = with_conventions_work().await;
        let made_by = [conventions.to_owned()];
        let mut reviews = Vec::new();
        for branch in ["p2p/boss/2795-14", "p2p/boss/2795-15"] {
            let mut review = Worktree::create(repo.path(), root.path(), branch)
                .await
                .unwrap();
            review.limit_to_step(&["docs/trust.md".to_owned()]);
            review.apply_for_step(&links, &made_by).await.unwrap();
            write_file(&review.path, "docs/trust.md", "Trust.\n");
            reviews.push(review);
        }

        let both = "- A, an hour.\n- B.\n- C.\n- D.\n- E, a day.\n";
        let head = upstream(
            repo.path(),
            conventions,
            "- A.\n- B.\n- C.\n- D.\n- E, a day.\n",
        )
        .await;
        let moved = reviews[0].move_to(head.clone()).await.unwrap();
        assert!(matches!(&moved, BaseMove::Moved(c) if c.is_empty()));
        assert_eq!(
            fs::read_to_string(reviews[0].path.join(conventions)).unwrap(),
            both
        );
        assert_eq!(
            reviews[0].step_refusals().await.unwrap(),
            Vec::<String>::new()
        );
        let (record, _) = reviews[0].commit("Review").await.unwrap();
        assert_eq!(record.files, [conventions, "docs/trust.md"]);

        let base = reviews[1].base.clone();
        let head = upstream(
            repo.path(),
            conventions,
            "- A, a day.\n- B.\n- C.\n- D.\n- E, a day.\n",
        )
        .await;
        let kept = reviews[1].move_to(head).await.unwrap();
        let BaseMove::Kept(error) = kept else {
            panic!("moved onto a conflict in {conventions}");
        };
        assert!(format!("{error:#}").contains(conventions), "{error:#}");
        assert_eq!(reviews[1].base, base);
        assert_eq!(
            reviews[1].step_refusals().await.unwrap(),
            Vec::<String>::new()
        );
    }

    #[tokio::test]
    async fn strict_safecrlf_does_not_block_conflict_marker_checks_or_commits() {
        let repo = repo().await;
        let hooks = repo.path().join("hooks");
        git(repo.path(), &hooks, &["config", "core.autocrlf", "true"])
            .await
            .unwrap();
        git(repo.path(), &hooks, &["config", "core.safecrlf", "true"])
            .await
            .unwrap();

        let root = tempfile::tempdir().unwrap();
        let wt = Worktree::create(repo.path(), root.path(), "p2p/boss/line-endings")
            .await
            .unwrap();
        let file = wt.path.join("a.txt");
        assert_eq!(fs::read_to_string(&file).unwrap(), "one\r\n");
        fs::write(&file, b"one\ntwo\n").unwrap();

        assert!(wt.conflict_markers().await.unwrap().is_empty());
        let (record, _) = wt.commit("Add an LF line").await.unwrap();
        assert!(record.commit.is_some());
        let blob = git(&wt.path, &wt.hooks, &["show", "HEAD:a.txt"])
            .await
            .unwrap();
        assert_eq!(blob, "one\ntwo\n");
    }

    #[tokio::test]
    async fn a_dropped_worktree_keeps_its_unfinished_work_on_its_branch_when_asked_to() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let hooks = root.path().join(".no-hooks");
        let subject = |branch: &'static str| {
            let (repo, hooks) = (repo.path().to_owned(), hooks.clone());
            async move {
                git(&repo, &hooks, &["log", "-1", "--format=%s", branch])
                    .await
                    .unwrap()
                    .trim()
                    .to_owned()
            }
        };
        // Cancelled halfway: what it changed is committed, its caches aren't.
        let mut wt = Worktree::create(repo.path(), root.path(), "p2p/boss/7-1")
            .await
            .unwrap();
        wt.keep_unfinished("Half done (unfinished)".into());
        std::fs::write(wt.path.join("a.txt"), "one\nhalf\n").unwrap();
        std::fs::create_dir(wt.path.join("__pycache__")).unwrap();
        std::fs::write(wt.path.join("__pycache__/a.pyc"), "\0").unwrap();
        drop(wt);
        assert_eq!(subject("p2p/boss/7-1").await, "Half done (unfinished)");
        let files = git(
            repo.path(),
            &hooks,
            &["show", "--name-only", "--format=", "p2p/boss/7-1"],
        )
        .await
        .unwrap();
        assert_eq!(files.trim(), "a.txt");

        // Not asked to, or once its work was committed, nothing more is.
        let other = Worktree::create(repo.path(), root.path(), "p2p/boss/8-1")
            .await
            .unwrap();
        std::fs::write(other.path.join("a.txt"), "changed\n").unwrap();
        drop(other);
        assert_eq!(subject("p2p/boss/8-1").await, "init");
        let mut done = Worktree::create(repo.path(), root.path(), "p2p/boss/9-1")
            .await
            .unwrap();
        done.keep_unfinished("never".into());
        std::fs::write(done.path.join("b.txt"), "new\n").unwrap();
        done.commit("done").await.unwrap();
        drop(done);
        assert_eq!(subject("p2p/boss/9-1").await, "done");
    }

    /// Issue #4837: a stopped task's worktree hands on the commit it keeps, and only that: not
    /// what the commit leaves out, nor anything when its step may not commit the work. It says
    /// when it was asked and there is no commit.
    #[tokio::test]
    async fn a_stopped_tasks_kept_commit_is_what_its_worktree_hands_on() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let mut handed = Vec::new();
        for (branch, asked, file) in [
            ("p2p/boss/7-1", true, "new.txt"),
            ("p2p/boss/8-1", false, "new.txt"),
            ("p2p/boss/9-1", true, ".proofkin/skills/own.md"),
            ("p2p/boss/10-1", true, "__pycache__/b.pyc"),
        ] {
            let mut wt = Worktree::create(repo.path(), root.path(), branch)
                .await
                .unwrap();
            wt.limit_to_step(&[]);
            wt.keep_unfinished("Half done (unfinished)".into());
            let to = Arc::new(Handover::of_kept_commit());
            wt.hand_on(to.clone());
            write_file(&wt.path, file, "half\n");
            write_file(&wt.path, "__pycache__/a.pyc", "\0");
            if asked {
                to.ask();
            }
            drop(wt);
            handed.push((to.take(), to.committed_nothing()));
        }
        let patch = handed[0].0.as_deref().expect("the commit is handed on");
        assert!(patch.contains("+++ b/new.txt") && !patch.contains("__pycache__"));
        assert!(!handed[0].1);
        assert_eq!(handed[1..], [(None, false), (None, true), (None, true)]);
    }

    /// Issue #4837: a task handed unfinished work that undid all of it says so as it is stopped.
    /// One that was handed none, still has some, or whose commit is refused doesn't.
    #[tokio::test]
    async fn a_stopped_task_says_when_it_undid_the_work_it_was_handed() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        for (branch, handed, left, undid) in [
            ("p2p/boss/7-1", true, None, true),
            ("p2p/boss/8-1", false, None, false),
            ("p2p/boss/9-1", true, Some("new.txt"), false),
            (
                "p2p/boss/10-1",
                true,
                Some(".proofkin/skills/own.md"),
                false,
            ),
        ] {
            let mut wt = Worktree::create(repo.path(), root.path(), branch)
                .await
                .unwrap();
            wt.limit_to_step(&[]);
            wt.keep_unfinished("Half done (unfinished)".into());
            let to = Arc::new(Handover::of_kept_commit());
            wt.hand_on(to.clone());
            if handed {
                wt.took_up().await;
            }
            if let Some(file) = left {
                write_file(&wt.path, file, "half\n");
            }
            to.ask();
            drop(wt);
            assert_eq!(to.undid(), undid, "{branch}");
        }
    }

    /// A task's worktree on `branch` with an edit of `a.txt` and `new.txt`, the unfinished work
    /// its task is handed, and what it hands on once it is stopped.
    async fn handed_edits(repo: &Path, root: &Path, branch: &str) -> (Worktree, Arc<Handover>) {
        let mut wt = Worktree::create(repo, root, branch).await.unwrap();
        wt.keep_unfinished("Half done (unfinished)".into());
        let to = Arc::new(Handover::of_kept_commit());
        wt.hand_on(to.clone());
        to.ask();
        write_file(&wt.path, "a.txt", "half\n");
        write_file(&wt.path, "new.txt", "half\n");
        (wt, to)
    }

    async fn stash(wt: &Worktree, more: &[&str]) {
        let mut args = vec!["-c", "user.name=t", "-c", "user.email=t@t"];
        args.extend(["stash", "push", "-q"]);
        args.extend(more);
        git(&wt.path, &wt.hooks, &args).await.unwrap();
    }

    async fn drop_stash(wt: &Worktree) {
        let args = ["stash", "drop", "-q"];
        git(&wt.path, &wt.hooks, &args).await.unwrap();
    }

    /// The files `patch` changes.
    fn changed_in(patch: Option<&str>) -> Vec<&str> {
        (patch.unwrap_or_default().lines())
            .filter_map(|line| line.strip_prefix("diff --git a/")?.split(' ').next())
            .collect()
    }

    /// Issue #4923: a task that stashed the work it was handed didn't undo it, and hands on that
    /// it kept nothing, also when a plain `git stash` left that work's new files. One that dropped
    /// its stash too did, though the repository has an older stash. What one made of its own is
    /// handed on with the work it stashed.
    #[tokio::test]
    async fn a_stopped_task_that_stashed_the_work_it_was_handed_didnt_undo_it() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let (plain, all): (&[&str], &[&str]) = (&[], &["--include-untracked"]);
        for (branch, more, dropped, own) in [
            ("p2p/boss/7-1", all, false, false),
            ("p2p/boss/8-1", all, true, false),
            ("p2p/boss/9-1", plain, false, false),
            ("p2p/boss/10-1", plain, false, true),
            ("p2p/boss/11-1", all, false, true),
        ] {
            let (wt, to) = handed_edits(repo.path(), root.path(), branch).await;
            wt.took_up().await;
            stash(&wt, more).await;
            assert_eq!(wt.path.join("new.txt").exists(), more == plain, "{branch}");
            if dropped {
                drop_stash(&wt).await;
            }
            if own {
                write_file(&wt.path, "own.txt", "own\n");
            }
            drop(wt);
            assert_eq!(
                (to.undid(), to.committed_nothing(), to.may_lack_handed()),
                (dropped, !own, false),
                "{branch}"
            );
            let left = to.take();
            let want: &[&str] = if own {
                &["a.txt", "new.txt", "own.txt"]
            } else {
                &[]
            };
            assert_eq!(changed_in(left.as_deref()), want, "{branch}: {left:?}");
        }
    }

    /// Issue #4923: stashes another worktree drops or makes meanwhile say nothing of the work a
    /// task was handed: one that undid all of it did, and what one left of it is handed on
    /// without what it undid.
    #[tokio::test]
    async fn another_worktrees_stashes_dont_hide_what_a_stopped_task_undid() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let other = Worktree::create(repo.path(), root.path(), "p2p/boss/6-1")
            .await
            .unwrap();
        write_file(&other.path, "a.txt", "other\n");
        stash(&other, &[]).await;
        for (branch, drops, all) in [
            ("p2p/boss/7-1", true, true),
            ("p2p/boss/8-1", false, true),
            ("p2p/boss/9-1", false, false),
        ] {
            let (wt, to) = handed_edits(repo.path(), root.path(), branch).await;
            wt.took_up().await;
            write_file(&wt.path, "a.txt", "one\n");
            if all {
                fs::remove_file(wt.path.join("new.txt")).unwrap();
            }
            if drops {
                drop_stash(&other).await;
            } else {
                write_file(&other.path, "a.txt", &format!("for {branch}\n"));
                stash(&other, &[]).await;
            }
            drop(wt);
            assert_eq!(
                (to.undid(), to.committed_nothing(), to.may_lack_handed()),
                (all, all, false),
                "{branch}"
            );
            let left = to.take();
            let want: &[&str] = if all { &[] } else { &["new.txt"] };
            assert_eq!(changed_in(left.as_deref()), want, "{branch}: {left:?}");
        }
    }

    /// Issue #4923: when it can't be told whether what a stopped task left has all of the work it
    /// was handed, as its files or the stashes couldn't be read at its start, or it changed a file
    /// again after it stashed that, it says so as it hands on what is there.
    #[tokio::test]
    async fn a_stopped_task_says_when_what_it_left_may_lack_what_it_was_handed() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let unread = || Err(anyhow::anyhow!("no space left on device"));
        for (branch, no_files, no_stashes, again) in [
            ("p2p/boss/7-1", true, false, false),
            ("p2p/boss/8-1", false, true, false),
            ("p2p/boss/9-1", false, false, true),
        ] {
            let (wt, to) = handed_edits(repo.path(), root.path(), branch).await;
            let (files, stashes) = (wt.snapshot().await, git(&wt.path, &wt.hooks, STASHES).await);
            let took_up = TookUp {
                stashes: if no_stashes { unread() } else { stashes },
                files: if no_files { unread() } else { files },
            };
            to.took_up.set(took_up).unwrap();
            stash(&wt, &[]).await;
            write_file(&wt.path, "own.txt", "own\n");
            if again {
                write_file(&wt.path, "a.txt", "again\n");
            }
            drop(wt);
            assert_eq!(
                (to.undid(), to.committed_nothing(), to.may_lack_handed()),
                (false, false, true),
                "{branch}"
            );
            let left = to.take();
            let mut want = vec!["new.txt", "own.txt"];
            if again {
                want.insert(0, "a.txt");
            }
            assert_eq!(changed_in(left.as_deref()), want, "{branch}: {left:?}");
        }
    }

    /// Issue #4837: work handed on whole that conflicts with the folder, or changes a file it may
    /// not, leaves nothing behind: neither its other files nor conflict markers.
    #[tokio::test]
    async fn a_whole_patch_that_doesnt_apply_leaves_the_folder_as_it_was() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let hooks = root.path().join(".no-hooks");
        let make = |branch: &'static str| Worktree::create(repo.path(), root.path(), branch);
        let patch_of = |file: &'static str| {
            let made = make("p2p/boss/made");
            async move {
                let mut wt = made.await.unwrap();
                wt.keep_unfinished("half".into());
                let to = Arc::new(Handover::of_kept_commit());
                wt.hand_on(to.clone());
                write_file(&wt.path, file, "theirs\n");
                write_file(&wt.path, "sub/new.txt", "new\n");
                to.ask();
                let path = wt.path.clone();
                drop(wt);
                assert!(!path.exists());
                to.take().unwrap()
            }
        };
        let conflicts = patch_of("a.txt").await;
        git(repo.path(), &hooks, &["branch", "-D", "p2p/boss/made"])
            .await
            .unwrap();
        let refused = patch_of(".proofkin/skills/own.md").await;
        write_file(repo.path(), "a.txt", "ours\n");
        commit_all(repo.path(), &hooks, "ours").await;

        let mut wt = make("p2p/boss/next").await.unwrap();
        for (patch, why) in [
            (conflicts.as_str(), "it conflicts with the repository"),
            (&refused, ".proofkin/skills/own.md"),
            ("not a patch", ""),
        ] {
            let error = wt.apply_whole(patch, &[]).await.unwrap().unwrap_err();
            assert!(format!("{error:#}").contains(why), "{error:#}");
            let status = ["status", "--porcelain", "--ignored"];
            let status = git(&wt.path, &wt.hooks, &status).await.unwrap();
            assert_eq!(status, "", "{why}");
            let text = std::fs::read_to_string(wt.path.join("a.txt")).unwrap();
            assert_eq!(text, "ours\n");
        }
        let made_by = [".proofkin/skills/own.md".to_owned()];
        wt.apply_whole(&refused, &made_by).await.unwrap().unwrap();
        assert!(wt.path.join("sub/new.txt").is_file());
    }

    /// Issue #4837: when what a patch that doesn't apply changed can't be put back, that is an
    /// error of its own, which stops the task, and what is left isn't committed as its work.
    #[tokio::test]
    async fn a_whole_patch_that_cant_be_undone_fails_and_leaves_nothing_on_the_branch() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let mut wt = Worktree::create(repo.path(), root.path(), "p2p/boss/7-1")
            .await
            .unwrap();
        wt.keep_unfinished("half".into());
        let (base, hooks) = (wt.base.clone(), wt.hooks.clone());
        // Another git holds the index, so the files can't be put back.
        let lock = ["rev-parse", "--git-path", "index.lock"];
        let lock = git(&wt.path, &hooks, &lock).await.unwrap();
        let lock = wt.path.join(lock.trim());
        std::fs::write(&lock, "").unwrap();
        let error = wt.apply_whole("not a patch", &[]).await.unwrap_err();
        assert!(
            format!("{error:#}").starts_with("couldn't put back the files"),
            "{error:#}"
        );
        std::fs::remove_file(&lock).unwrap();
        write_file(&wt.path, "left.txt", "theirs\n");
        drop(wt);
        let tip = git(repo.path(), &hooks, &["rev-parse", "p2p/boss/7-1"]).await;
        assert_eq!(tip.unwrap().trim(), base);
    }

    /// Issue #4837: work whose patch isn't UTF-8 stays on its branch, and isn't handed on with
    /// other bytes than it has.
    #[tokio::test]
    async fn a_kept_commit_whose_patch_isnt_utf8_isnt_handed_on() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let mut wt = Worktree::create(repo.path(), root.path(), "p2p/boss/7-1")
            .await
            .unwrap();
        wt.keep_unfinished("half".into());
        let to = Arc::new(Handover::of_kept_commit());
        wt.hand_on(to.clone());
        std::fs::write(wt.path.join("latin.txt"), b"caf\xe9\n").unwrap();
        to.ask();
        let hooks = wt.hooks.clone();
        drop(wt);
        assert_eq!((to.take(), to.committed_nothing()), (None, false));
        let args = ["show", "--name-only", "--format=", "p2p/boss/7-1"];
        let kept = git(repo.path(), &hooks, &args).await.unwrap();
        assert_eq!(kept.trim(), "latin.txt");
    }

    #[tokio::test]
    async fn caches_a_task_made_stay_out_of_its_commit_and_its_report_names_both() {
        use crate::evidence::{Evidence, EvidenceKind};
        let repo = repo().await;
        let hooks = repo.path().join("hooks");
        // The project's own folder named like a cache: its new files are the project's.
        std::fs::create_dir(repo.path().join("venv")).unwrap();
        std::fs::write(repo.path().join("venv/tool.py"), "print(1)\n").unwrap();
        git(repo.path(), &hooks, &["add", "venv"]).await.unwrap();
        git(
            repo.path(),
            &hooks,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                "venv",
            ],
        )
        .await
        .unwrap();
        let root = tempfile::tempdir().unwrap();
        let wt = Worktree::create(repo.path(), root.path(), "p2p/boss/9-1")
            .await
            .unwrap();
        for (path, text) in [
            ("src.py", "import scripts\n"),
            ("scripts/__pycache__/evidence.cpython-313.pyc", "\0cache"),
            ("scripts/__pycache__/other.pyc", "\0cache"),
            ("node_modules/x/index.js", "module.exports = 1;\n"),
            ("target/debug/build.log", "built\n"),
            (".proofkin-tmp/lnk1.tmp", "linker scratch\n"),
            ("lib/target/keep.rs", "pub fn keep() {}\n"),
            ("venv/new.py", "print(2)\n"),
            (".DS_Store", "\0"),
            ("old.pyc", "\0"),
        ] {
            let file = wt.path.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        let (record, patch) = wt.commit("task 9").await.unwrap();
        assert_eq!(
            record.files,
            ["lib/target/keep.rs", "src.py", "venv/new.py"]
        );
        assert_eq!(
            record.left_out,
            [
                ".DS_Store",
                ".proofkin-tmp/",
                "node_modules/",
                "old.pyc",
                "scripts/__pycache__/",
                "target/"
            ]
        );
        assert!(!patch.unwrap().contains("__pycache__"));
        // The report names what the commit has, and what it left out.
        let mut e = Evidence::new(
            EvidenceKind::Task,
            "worker",
            iroh::SecretKey::generate().public(),
            iroh::SecretKey::generate().public(),
            9,
        );
        e.git = Some(record);
        let summary = e.summary();
        assert!(
            summary.contains(
                "on branch `p2p/boss/9-1` (3 files): `lib/target/keep.rs`, `src.py`, `venv/new.py`\n"
            ),
            "{summary}"
        );
        assert!(
            summary.contains("**Left out** of the commit (build and tool caches the task made): `.DS_Store`, `.proofkin-tmp/`, `node_modules/`, "),
            "{summary}"
        );
        // A task that made only caches commits nothing.
        let only = Worktree::create(repo.path(), root.path(), "p2p/boss/10-1")
            .await
            .unwrap();
        std::fs::create_dir(only.path.join("__pycache__")).unwrap();
        std::fs::write(only.path.join("__pycache__/a.pyc"), "\0").unwrap();
        let (record, patch) = only.commit("task 10").await.unwrap();
        assert_eq!((record.commit, patch), (None, None));
        assert_eq!(record.left_out, ["__pycache__/"]);
    }

    #[tokio::test]
    async fn a_commits_signed_record_travels_with_it_into_its_pull_request() {
        use crate::evidence::{CheckResult, Evidence, EvidenceKind};
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let profile = crate::Profile::open_in(home.path(), "alice").unwrap();
        let key = iroh::SecretKey::generate();
        let wt = Worktree::create(repo.path(), root.path(), "p2p/boss/7-1")
            .await
            .unwrap();
        std::fs::write(wt.path.join("a.txt"), "one\nfixed\n").unwrap();
        let (record, _) = wt.commit("task 7").await.unwrap();
        let commit = record.commit.clone().unwrap();
        let mut e = Evidence::new(EvidenceKind::Task, "worker", key.public(), key.public(), 7);
        e.attempts = 1;
        e.checks.push(CheckResult {
            name: "test".into(),
            command: "cargo test --secret-flag".into(),
            exit_code: Some(0),
            passed: true,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 2100,
            output: "ok".into(),
            cost: None,
        });
        e.git = Some(record);
        let e = e.sign("fixed", &key);
        wt.note(&commit, &serde_json::to_string(&e).unwrap())
            .await
            .unwrap();
        drop(wt);

        let proof = crate::github::branch_proof(repo.path(), "p2p/boss/7-1", &profile, true)
            .await
            .unwrap()
            .expect("the head commit has its record");
        assert!(
            proof.summary.starts_with(&format!(
                "Signed by worker for {}: ✓ test",
                &key.public().to_string()[..10]
            )),
            "{}",
            proof.summary
        );
        let md = &proof.markdown;
        assert!(
            md.contains(&format!("Commit `{}` (1 file)", &commit[..12])),
            "{md}"
        );
        assert!(md.contains(&key.public().to_string()), "{md}");
        assert!(md.contains("- ✅ `test`: exit 0 in 2.1s"), "{md}");
        assert!(
            !md.contains("cargo test"),
            "check commands stay private: {md}"
        );
        // The requester's evidence run with the record adds what it proves.
        let task = crate::llm::LlmTask::new(crate::llm::Provider::Copilot, "Fix it")
            .with_checks(vec!["test".into()], None);
        let delivered = crate::agent::Delivered {
            ok: true,
            output: "fixed".into(),
            evidence: Some(e.clone()),
            patch: None,
            verified: true,
            refused: false,
            stopped: None,
            model: None,
            usage: None,
            round: None,
            model_refused: None,
            quota_refused: false,
            timing: Vec::new(),
            answer: None,
        };
        let mut run = crate::runs::RunRecord::for_task(
            "boss",
            &key.public().to_string(),
            "worker",
            &task,
            delivered,
            0,
        );
        run.peer_ids
            .insert("worker".into(), key.public().to_string());
        run.save(&profile.runs_dir()).unwrap();
        let proof = crate::github::branch_proof(repo.path(), "p2p/boss/7-1", &profile, true)
            .await
            .unwrap()
            .unwrap();
        assert!(
            proof.summary.ends_with(&format!(
                "; evidence run {}: PASS: 1/1 claims proven, 1/1 steps done",
                run.id
            )),
            "{}",
            proof.summary
        );
        assert!(
            proof
                .markdown
                .contains("| T-1 | test passes after: Fix it | ✅ proven |"),
            "{}",
            proof.markdown
        );

        // A commit without a record carries no proof.
        let wt = Worktree::create(repo.path(), root.path(), "p2p/boss/8-1")
            .await
            .unwrap();
        std::fs::write(wt.path.join("c.txt"), "unsigned\n").unwrap();
        let (other, _) = wt.commit("task 8").await.unwrap();
        drop(wt);
        let proof = |branch: &'static str| {
            let (repo, profile) = (repo.path().to_owned(), profile.clone());
            async move { crate::github::branch_proof(&repo, branch, &profile, true).await }
        };
        assert_eq!(proof("p2p/boss/8-1").await.unwrap(), None);
        // A record copied to another commit doesn't cover it.
        let hooks = root.path().join(".no-hooks");
        let head = other.commit.unwrap();
        let notes = |args: Vec<String>| {
            let (repo, hooks) = (repo.path().to_owned(), hooks.clone());
            async move {
                let mut all = vec![
                    "-c".to_owned(),
                    "user.name=t".into(),
                    "-c".into(),
                    "user.email=t@t".into(),
                    "notes".into(),
                    "--ref=proofkin".into(),
                ];
                all.extend(args);
                let all: Vec<&str> = all.iter().map(String::as_str).collect();
                git(&repo, &hooks, &all).await.unwrap();
            }
        };
        notes(vec!["copy".into(), commit.clone(), head.clone()]).await;
        let err = proof("p2p/boss/8-1").await.unwrap_err();
        assert!(format!("{err:#}").contains("another commit"), "{err:#}");
        // A record edited to name that commit fails its signature check.
        let mut forged = e.clone();
        if let Some(g) = forged.git.as_mut() {
            g.commit = Some(head.clone());
        }
        let forged = serde_json::to_string(&forged).unwrap();
        notes(vec!["add".into(), "-f".into(), "-m".into(), forged, head]).await;
        let err = proof("p2p/boss/8-1").await.unwrap_err();
        assert!(format!("{err:#}").contains("doesn't verify"), "{err:#}");
        assert!(proof("main").await.is_err(), "only task branches");
    }

    /// The folder owner's GitHub account: `octo` (number 42), who verified `octo@example.com`.
    struct Octo;

    #[async_trait::async_trait]
    impl OwnerAccount for Octo {
        async fn github(&self) -> Option<crate::authorship::GithubUser> {
            Some(crate::authorship::GithubUser {
                host: "github.com".into(),
                login: "octo".into(),
                id: Some(42),
                name: Some("Octo Owner".into()),
                public_email: None,
                verified: vec!["octo@example.com".into()],
            })
        }
    }

    /// A program git signs with as with `ssh-keygen -Y sign`: it writes a made-up SSH
    /// signature next to the file git names last.
    fn fake_ssh_signer(dir: &Path) -> PathBuf {
        let signature = [
            "-----BEGIN SSH SIGNATURE-----",
            "ZmFrZQ==",
            "-----END SSH SIGNATURE-----",
        ];
        if cfg!(windows) {
            let path = dir.join("sign.cmd");
            let echo: Vec<String> = signature
                .iter()
                .map(|line| format!("echo {line}"))
                .collect();
            let script = [
                "@echo off".to_owned(),
                ":again".to_owned(),
                "if not \"%~2\"==\"\" (shift & goto again)".to_owned(),
                format!("({}) > \"%~1.sig\"", echo.join("& ")),
            ];
            std::fs::write(&path, script.join("\r\n") + "\r\n").unwrap();
            return path;
        }
        let path = dir.join("sign");
        let lines: Vec<String> = signature.iter().map(|line| format!("'{line}'")).collect();
        let script = format!(
            "#!/bin/sh\nfor last; do :; done\nprintf '%s\\n' {} > \"$last.sig\"\n",
            lines.join(" ")
        );
        std::fs::write(&path, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    /// #1208: a task's commit and its pull request rounds' commits are authored and
    /// committed as the folder's owner on GitHub (the email their git uses when GitHub
    /// verified it, else their noreply address), never as proofkin@localhost; and they are
    /// signed when the owner's git is set to sign (SSH signing with a key), unless
    /// `commit.gpgsign` is false.
    #[tokio::test]
    async fn task_and_round_commits_are_by_the_owner_and_signed_when_their_git_signs() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let hooks = repo.path().join("hooks");
        let config = |key: &'static str, value: String| {
            let (repo, hooks) = (repo.path().to_owned(), hooks.clone());
            async move {
                git(&repo, &hooks, &["config", key, &value]).await.unwrap();
            }
        };
        let made = |commit: String| {
            let (repo, hooks) = (repo.path().to_owned(), hooks.clone());
            async move {
                git(&repo, &hooks, &["cat-file", "commit", &commit])
                    .await
                    .unwrap()
            }
        };
        let key = root.path().join("key.pub");
        std::fs::write(&key, "ssh-ed25519 AAAA fake\n").unwrap();
        let signer = fake_ssh_signer(root.path());
        config("gpg.format", "ssh".into()).await;
        config("user.signingkey", key.display().to_string()).await;
        config("gpg.ssh.program", signer.display().to_string()).await;

        let branch = "p2p/boss/1-1";
        let mut wt = Worktree::create(repo.path(), root.path(), branch)
            .await
            .unwrap();
        wt.commit_as_owner(Some(&Octo), "app").await;
        std::fs::write(wt.path.join("a.txt"), "task\n").unwrap();
        let (record, _) = wt.commit("Task work").await.unwrap();
        drop(wt);
        let head = record.commit.unwrap();
        let task = made(head.clone()).await;
        let owner = "Octo Owner <42+octo@users.noreply.github.com>";
        assert!(task.contains(&format!("\nauthor {owner} ")), "{task}");
        assert!(task.contains(&format!("\ncommitter {owner} ")), "{task}");
        assert!(
            task.contains("\ngpgsig -----BEGIN SSH SIGNATURE-----"),
            "{task}"
        );
        assert!(!task.contains("proofkin@localhost"), "{task}");

        // A round's commit, with the email the owner's git uses, which GitHub verified.
        config("user.email", "octo@example.com".into()).await;
        let mut round = Worktree::for_pull_request(repo.path(), root.path(), branch, &head)
            .await
            .unwrap();
        round.commit_as_owner(Some(&Octo), "app").await;
        std::fs::write(round.path.join("a.txt"), "round\n").unwrap();
        git(&round.path, &hooks, &["add", "-A"]).await.unwrap();
        let tree = round.resolution_tree().await.unwrap();
        let fixed = round.commit_pull_changes(&tree, "Fix CI: test").await;
        let fixed = made(fixed.unwrap()).await;
        let owner = "Octo Owner <octo@example.com>";
        assert!(fixed.contains(&format!("\nauthor {owner} ")), "{fixed}");
        assert!(fixed.contains(&format!("\ncommitter {owner} ")), "{fixed}");
        assert!(
            fixed.contains("\ngpgsig -----BEGIN SSH SIGNATURE-----"),
            "{fixed}"
        );

        // Set not to sign: neither is signed.
        config("commit.gpgsign", "false".into()).await;
        round.commit_as_owner(Some(&Octo), "app").await;
        let unsigned = round.commit_pull_changes(&tree, "Fix CI: test").await;
        assert!(!made(unsigned.unwrap()).await.contains("gpgsig"));
        drop(round);
        let mut wt = Worktree::create(repo.path(), root.path(), "p2p/boss/2-1")
            .await
            .unwrap();
        wt.commit_as_owner(Some(&Octo), "app").await;
        std::fs::write(wt.path.join("b.txt"), "task\n").unwrap();
        let (record, _) = wt.commit("Task work").await.unwrap();
        let task = made(record.commit.unwrap()).await;
        assert!(!task.contains("gpgsig"), "{task}");
        assert!(task.contains(&format!("\nauthor {owner} ")), "{task}");
    }

    /// Runs git in `wt` as a task's model does when it commits itself: with an author given on
    /// git's command line, unsigned.
    async fn model_runs(wt: &Worktree, command: &[&str]) -> Result<String> {
        let mut args = vec![
            "-c",
            "user.name=Model",
            "-c",
            "user.email=model@example.com",
            "-c",
            "commit.gpgsign=false",
        ];
        args.extend(command);
        git(&wt.path, &wt.hooks, &args).await
    }

    /// Commits what is staged in `wt` as a task's model does when it runs git commit itself.
    async fn model_commits(wt: &Worktree, message: &str) {
        let commit = ["commit", "-q", "-m", message];
        model_runs(wt, &commit).await.unwrap();
    }

    /// The commits of `wt`'s branch after `from`, newest first.
    async fn commits_after(wt: &Worktree, from: &str) -> Vec<String> {
        let range = format!("{from}..HEAD");
        let listed = git(&wt.path, &wt.hooks, &["rev-list", &range])
            .await
            .unwrap();
        listed.lines().map(str::to_owned).collect()
    }

    /// #2134: a model that commits its change itself, though told not to, gets the runtime's
    /// signed commit of it, by the agent's owner rather than the model's author, as the only
    /// commit after the base, with its files and patch in the record and a note in the result.
    /// A later commit of the model's is folded onto the runtime's, which stays.
    #[tokio::test]
    async fn a_models_own_commit_is_folded_into_the_runtimes_signed_commit() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let hooks = repo.path().join("hooks");
        let key = root.path().join("key.pub");
        std::fs::write(&key, "ssh-ed25519 AAAA fake\n").unwrap();
        let signer = fake_ssh_signer(root.path());
        for (key, value) in [
            ("gpg.format", "ssh".to_owned()),
            ("user.signingkey", key.display().to_string()),
            ("gpg.ssh.program", signer.display().to_string()),
        ] {
            git(repo.path(), &hooks, &["config", key, &value])
                .await
                .unwrap();
        }
        let mut wt = Worktree::create(repo.path(), root.path(), "p2p/boss/2134-1")
            .await
            .unwrap();
        wt.commit_as_owner(Some(&Octo), "app").await;
        std::fs::write(wt.path.join("a.txt"), "one\nfixed\n").unwrap();
        git(&wt.path, &wt.hooks, &["add", "-A"]).await.unwrap();
        model_commits(&wt, "The model's fix").await;
        assert!(wt.has_changes().await.unwrap());

        let (record, patch) = wt.commit("Task work").await.unwrap();
        let commit = record.commit.clone().unwrap();
        assert_eq!(commits_after(&wt, &wt.base).await, [commit.as_str()]);
        let made = git(&wt.path, &wt.hooks, &["cat-file", "commit", &commit])
            .await
            .unwrap();
        let owner = "Octo Owner <42+octo@users.noreply.github.com>";
        assert!(made.contains(&format!("\nauthor {owner} ")), "{made}");
        assert!(made.contains(&format!("\ncommitter {owner} ")), "{made}");
        assert!(!made.contains("model@example.com"), "{made}");
        assert!(
            made.contains("\ngpgsig -----BEGIN SSH SIGNATURE-----"),
            "{made}"
        );
        assert_eq!(record.files, ["a.txt"]);
        let patch = patch.unwrap();
        assert!(patch.contains("+fixed"), "{patch}");
        assert_eq!(
            record.patch_sha256.as_deref(),
            Some(sha256_hex(patch.as_bytes()).as_str())
        );
        let note = wt.folded_note().unwrap();
        assert!(note.starts_with("1 commit that the runtime"), "{note}");
        assert!(note.contains("was folded into"), "{note}");

        // The runtime's own commit is never folded: only the model's next one is.
        std::fs::write(wt.path.join("b.txt"), "later\n").unwrap();
        git(&wt.path, &wt.hooks, &["add", "-A"]).await.unwrap();
        model_commits(&wt, "The model's later fix").await;
        let (later, _) = wt.commit("More task work").await.unwrap();
        let later = later.commit.unwrap();
        assert_eq!(commits_after(&wt, &wt.base).await, [later, commit]);
        assert!(wt.folded_note().is_some());
    }

    /// #2134: a model that commits some of its changes and leaves others uncommitted, a new
    /// untracked file among them, gets one commit of all of them on the base.
    #[tokio::test]
    async fn a_models_commits_and_uncommitted_changes_make_one_commit() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let wt = Worktree::create(repo.path(), root.path(), "p2p/boss/2134-2")
            .await
            .unwrap();
        std::fs::write(wt.path.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(wt.path.join("committed.txt"), "committed\n").unwrap();
        git(&wt.path, &wt.hooks, &["add", "-A"]).await.unwrap();
        model_commits(&wt, "First part").await;
        std::fs::write(wt.path.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        git(&wt.path, &wt.hooks, &["add", "a.txt"]).await.unwrap();
        model_commits(&wt, "Second part").await;
        std::fs::write(wt.path.join("a.txt"), "one\ntwo\nthree\nfour\n").unwrap();
        std::fs::write(wt.path.join("untracked.txt"), "new\n").unwrap();

        let (record, patch) = wt.commit("Task work").await.unwrap();
        let commit = record.commit.unwrap();
        assert_eq!(commits_after(&wt, &wt.base).await, [commit.as_str()]);
        let parent = git(&wt.path, &wt.hooks, &["rev-parse", &format!("{commit}^")])
            .await
            .unwrap();
        assert_eq!(parent.trim(), wt.base);
        assert_eq!(record.files, ["a.txt", "committed.txt", "untracked.txt"]);
        let patch = patch.unwrap();
        for added in ["+four", "+committed", "+new"] {
            assert!(patch.contains(added), "{added}: {patch}");
        }
        let note = wt.folded_note().unwrap();
        assert!(note.starts_with("2 commits that the runtime"), "{note}");
        assert!(note.contains("were folded into"), "{note}");
        let status = git(&wt.path, &wt.hooks, &["status", "--porcelain"])
            .await
            .unwrap();
        assert!(status.trim().is_empty(), "{status}");
    }

    /// #2134: a model that commits a change and then reverts it changed nothing, and its
    /// commits leave the branch.
    #[tokio::test]
    async fn a_model_that_commits_and_reverts_changes_nothing() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let wt = Worktree::create(repo.path(), root.path(), "p2p/boss/2134-3")
            .await
            .unwrap();
        std::fs::write(wt.path.join("a.txt"), "one\nbroken\n").unwrap();
        git(&wt.path, &wt.hooks, &["add", "-A"]).await.unwrap();
        model_commits(&wt, "A change").await;
        std::fs::write(wt.path.join("a.txt"), "one\n").unwrap();
        git(&wt.path, &wt.hooks, &["add", "-A"]).await.unwrap();
        model_commits(&wt, "Revert the change").await;
        assert!(!wt.has_changes().await.unwrap());

        let (record, patch) = wt.commit("Task work").await.unwrap();
        assert_eq!(record.commit, None);
        assert!(record.files.is_empty());
        assert_eq!(patch, None);
        assert_eq!(wt.folded_note(), None);
        assert!(commits_after(&wt, &wt.base).await.is_empty());
    }

    /// #2134: a model that commits only build and tool caches changed nothing, as it would
    /// have left them uncommitted: the caches stay out of the commit once its commits are
    /// folded, so the step can't go on as if it had made a change and hand on no patch.
    #[tokio::test]
    async fn a_model_that_commits_only_caches_changes_nothing() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let wt = Worktree::create(repo.path(), root.path(), "p2p/boss/2134-4")
            .await
            .unwrap();
        std::fs::create_dir_all(wt.path.join("node_modules/pkg")).unwrap();
        std::fs::write(wt.path.join("node_modules/pkg/index.js"), "x\n").unwrap();
        git(&wt.path, &wt.hooks, &["add", "-A"]).await.unwrap();
        model_commits(&wt, "Add the caches").await;
        assert!(!wt.has_changes().await.unwrap());

        let (record, patch) = wt.commit("Task work").await.unwrap();
        assert_eq!(record.commit, None);
        assert_eq!(record.left_out, ["node_modules/"]);
        assert_eq!(patch, None);
        assert!(commits_after(&wt, &wt.base).await.is_empty());
    }

    /// A long output's file, named as the Copilot runtime names it.
    const SAVED_OUTPUT: &str = ".proofkin-tmp/1798679583878-copilot-tool-output-a1b2c3.txt";

    /// Changes a.txt in `wt` and saves a long output beside it in the model's temp folder;
    /// with `committed`, the model then commits both by itself.
    async fn work_with_a_saved_output(wt: &Worktree, committed: bool) {
        write_file(&wt.path, "a.txt", "one\nreal change\n");
        write_file(&wt.path, SAVED_OUTPUT, "unredacted output\n");
        if committed {
            git(&wt.path, &wt.hooks, &["add", "-A"]).await.unwrap();
            model_commits(wt, "The model's work").await;
        }
    }

    /// Repositories whose .gitignore doesn't name the model's temp folder: one without files
    /// there, and two that have one, in the folder's name and in another case of it.
    async fn repos_with_and_without_temp_files() -> Vec<tempfile::TempDir> {
        let mut repos = vec![repo().await];
        for kept in [".proofkin-tmp/kept.txt", ".Proofkin-Tmp/kept.txt"] {
            let repo = repo().await;
            write_file(repo.path(), kept, "the project's\n");
            commit_all(repo.path(), &repo.path().join("hooks"), "kept").await;
            repos.push(repo);
        }
        repos
    }

    /// #4836: a long output saved in the model's temp folder is in none of
    /// a step's changed files, diff and commit, and the real change beside it is in each: also
    /// where the repository has files in that folder, or the model committed the file itself.
    #[tokio::test]
    async fn a_saved_tool_output_stays_out_of_a_steps_changed_files_diff_and_commit() {
        for repo in repos_with_and_without_temp_files().await {
            for (branch, committed) in [("p2p/boss/4836-1", false), ("p2p/boss/4836-2", true)] {
                let root = tempfile::tempdir().unwrap();
                let wt = Worktree::create(repo.path(), root.path(), branch)
                    .await
                    .unwrap();
                let before = wt.snapshot().await.unwrap();
                work_with_a_saved_output(&wt, committed).await;

                let stat = wt.diff_stat().await.unwrap();
                assert!(stat.contains("a.txt"), "{stat}");
                assert!(!stat.contains("tool-output"), "{stat}");
                assert_eq!(wt.left_files().await.unwrap(), ["a.txt"]);
                let after = wt.snapshot().await.unwrap();
                let changed = wt.changed_between(&before, &after).await.unwrap();
                assert_eq!(changed, ["a.txt"]);

                let (record, patch) = wt.commit("Task work").await.unwrap();
                assert_eq!(record.files, ["a.txt"]);
                // Its folder, or the file by itself where the repository has the folder.
                let [left_out] = &record.left_out[..] else {
                    panic!("{:?}", record.left_out);
                };
                let left_out = left_out.to_ascii_lowercase();
                assert!(left_out.starts_with(".proofkin-tmp/"), "{left_out}");
                let patch = patch.unwrap();
                assert!(patch.contains("+real change"), "{patch}");
                assert!(!patch.contains("unredacted output"), "{patch}");
                let commit = record.commit.unwrap();
                let show = ["show", "--name-only", "--format=", &commit];
                let shown = git(&wt.path, &wt.hooks, &show).await.unwrap();
                assert_eq!(shown.trim(), "a.txt");
                assert!(wt.path.join(SAVED_OUTPUT).is_file());
            }
        }
    }

    /// #4836: nor is it in the work kept for later, on this peer or another: the patch a round
    /// hands on, the unfinished work on a stopped task's branch (its history too), and what a
    /// pull request's round commits.
    #[tokio::test]
    async fn a_saved_tool_output_stays_out_of_handed_on_unfinished_and_pull_request_work() {
        for repo in repos_with_and_without_temp_files().await {
            let hooks = repo.path().join("hooks");
            for (number, committed) in [(3, false), (4, true)] {
                let root = tempfile::tempdir().unwrap();
                let branch = format!("p2p/boss/4836-{number}");
                let mut wt = Worktree::create(repo.path(), root.path(), &branch)
                    .await
                    .unwrap();
                let base = wt.base.clone();
                let left = Arc::new(Handover::default());
                wt.hand_on(Arc::clone(&left));
                wt.keep_unfinished("Half done (unfinished)".into());
                left.ask();
                work_with_a_saved_output(&wt, committed).await;
                drop(wt);
                let patch = left.take().unwrap();
                assert!(patch.contains("+real change"), "{patch}");
                assert!(!patch.contains("unredacted output"), "{patch}");
                let range = format!("{base}..{branch}");
                let log = ["log", "--name-only", "--format=", &range];
                let kept = git(repo.path(), &hooks, &log).await.unwrap();
                assert_eq!(kept.trim(), "a.txt");

                let round = Worktree::for_pull_request(repo.path(), root.path(), &branch, &base)
                    .await
                    .unwrap();
                work_with_a_saved_output(&round, committed).await;
                let workspace = Workspace::new(&round.path).unwrap();
                let (changed, _) = round
                    .stage_pull_changes(&workspace, |_| false)
                    .await
                    .unwrap();
                assert!(changed);
                assert_eq!(round.staged_changes().await.unwrap(), ["a.txt"]);
            }
        }
    }

    /// #4836: a stopped task's unfinished work is on the task's own branch wherever its model left
    /// `HEAD`: on a branch of the owner's, which stays where it was, on one without a commit, on
    /// the task's branch renamed, or on no branch.
    #[tokio::test]
    async fn unfinished_work_goes_on_the_tasks_branch_and_moves_no_other() {
        const TASK: &str = "p2p/boss/4836-5";
        for (left_by, named) in [
            (&["switch", "-q", "release"][..], None),
            (&["switch", "-q", "release"][..], Some("else.txt")),
            (&["checkout", "-q", "--orphan", "x"][..], None),
            (&["branch", "-m", "renamed"][..], None),
            (&["checkout", "-q", "--detach"][..], None),
        ] {
            let repo = repo().await;
            let hooks = repo.path().join("hooks");
            let at = async |rev: &str| {
                let commit = git(repo.path(), &hooks, &["rev-parse", rev]).await;
                commit.unwrap().trim().to_owned()
            };
            let first = at("HEAD").await;
            write_file(repo.path(), "released.txt", "the owner's\n");
            commit_all(repo.path(), &hooks, "release").await;
            let branch = ["branch", "release"];
            git(repo.path(), &hooks, &branch).await.unwrap();
            let back = ["reset", "--hard", "-q", &first];
            git(repo.path(), &hooks, &back).await.unwrap();
            let release = at("release").await;

            let root = tempfile::tempdir().unwrap();
            let mut wt = Worktree::create(repo.path(), root.path(), TASK)
                .await
                .unwrap();
            wt.keep_unfinished("Half done (unfinished)".into());
            if let Some(named) = named {
                wt.limit_to_step(&[named.to_owned()]);
                write_file(&wt.path, ".proofkin/plan-conventions.md", "- Mine.\n");
            }
            write_file(&wt.path, "work.txt", "half\n");
            git(&wt.path, &wt.hooks, left_by).await.unwrap();
            drop(wt);

            assert_eq!(at("release").await, release, "{left_by:?}");
            if named.is_some() {
                // The step may not make this change, so none of its work is kept.
                assert_eq!(at(TASK).await, first);
                continue;
            }
            assert_eq!(at(&format!("{TASK}~1")).await, first, "{left_by:?}");
            let show = ["show", &format!("{TASK}:work.txt")];
            let work = git(repo.path(), &hooks, &show).await.unwrap();
            assert_eq!(work, "half\n", "{left_by:?}");
            let subject = ["log", "-1", "--format=%s", TASK];
            let subject = git(repo.path(), &hooks, &subject).await.unwrap();
            assert_eq!(subject.trim(), "Half done (unfinished)", "{left_by:?}");
        }
    }

    /// The branch of the task in the tests of #4892.
    const TASK_4892: &str = "p2p/boss/4892-1";

    /// A repository with a branch `release` of the owner's, one commit ahead of the checked out
    /// one: it changes a.txt and adds released.txt.
    async fn repo_with_a_release() -> tempfile::TempDir {
        let repo = repo().await;
        let hooks = repo.path().join("hooks");
        write_file(repo.path(), "a.txt", "one\nreleased\n");
        write_file(repo.path(), "released.txt", "the owner's\n");
        commit_all(repo.path(), &hooks, "release").await;
        for args in [
            &["branch", "release"][..],
            &["reset", "--hard", "-q", "HEAD~1"][..],
        ] {
            git(repo.path(), &hooks, args).await.unwrap();
        }
        repo
    }

    /// Every branch of `repo` but the task's, each with its commit.
    async fn other_branches(repo: &Path) -> Vec<String> {
        let list = [
            "for-each-ref",
            "--format=%(refname:short) %(objectname)",
            "refs/heads",
        ];
        let listed = git(repo, &repo.join("hooks"), &list).await.unwrap();
        listed
            .lines()
            .filter(|line| !line.starts_with(TASK_4892))
            .map(str::to_owned)
            .collect()
    }

    /// The text of `path` in the last commit of the task's branch.
    async fn on_the_tasks_branch(repo: &Path, path: &str) -> String {
        let show = ["show", &format!("{TASK_4892}:{path}")];
        git(repo, &repo.join("hooks"), &show).await.unwrap()
    }

    /// The task's branch has one commit after `base`, by the runtime with `subject`, and not a
    /// merge.
    async fn assert_one_commit(repo: &Path, base: &str, subject: &str) {
        let log = ["log", "--format=%P %s", &format!("{base}..{TASK_4892}")];
        let log = git(repo, &repo.join("hooks"), &log).await.unwrap();
        assert_eq!(log.trim(), format!("{base} {subject}"));
    }

    /// Has the model commit its own change of a.txt and a new file, then run `command`, which
    /// stops on a conflict in a.txt, and leave another new file uncommitted.
    async fn stop_on_a_conflict(wt: &Worktree, command: &[&str]) {
        write_file(&wt.path, "a.txt", "one\nmine\n");
        write_file(&wt.path, "committed.txt", "committed\n");
        git(&wt.path, &wt.hooks, &["add", "-A"]).await.unwrap();
        model_commits(wt, "The model's work").await;
        model_runs(wt, command).await.unwrap_err();
        assert_eq!(wt.unmerged(None).await.unwrap(), ["a.txt"], "{command:?}");
        write_file(&wt.path, "uncommitted.txt", "uncommitted\n");
    }

    /// What [`stop_on_a_conflict`] left is on the task's branch, conflict markers included.
    async fn assert_kept_with_the_conflict(repo: &Path) {
        let conflict = on_the_tasks_branch(repo, "a.txt").await;
        for part in ["<<<<<<<", "mine\n", "=======", "released\n", ">>>>>>>"] {
            assert!(conflict.contains(part), "{part}: {conflict}");
        }
        for (path, text) in [
            ("committed.txt", "committed\n"),
            ("released.txt", "the owner's\n"),
            ("uncommitted.txt", "uncommitted\n"),
        ] {
            assert_eq!(on_the_tasks_branch(repo, path).await, text, "{path}");
        }
    }

    const STOPPED_COMMANDS: [&[&str]; 3] = [
        &["merge", "release"],
        &["cherry-pick", "release"],
        &["rebase", "release"],
    ];

    /// #4892: a finished task's work, what its model committed and what it didn't, is one commit
    /// on the task's own branch wherever the model left `HEAD`, and every other branch stays at
    /// the commit it was on when the model ended.
    #[tokio::test]
    async fn finished_work_goes_on_the_tasks_branch_and_moves_no_other() {
        for (left_by, commits) in [
            (&["switch", "-q", "release"][..], true),
            (&["checkout", "-q", "--detach"][..], true),
            (&["checkout", "-q", "--detach", "release"][..], true),
            (&["branch", "-m", "renamed"][..], true),
            (&["branch", "-m", "renamed"][..], false),
            (&["switch", "-q", "-c", "side"][..], false),
        ] {
            let repo = repo_with_a_release().await;
            let root = tempfile::tempdir().unwrap();
            let wt = Worktree::create(repo.path(), root.path(), TASK_4892)
                .await
                .unwrap();
            git(&wt.path, &wt.hooks, left_by).await.unwrap();
            write_file(&wt.path, "work.txt", "work\n");
            if commits {
                git(&wt.path, &wt.hooks, &["add", "-A"]).await.unwrap();
                model_commits(&wt, "The model's work").await;
            }
            write_file(&wt.path, "uncommitted.txt", "uncommitted\n");
            let before = other_branches(repo.path()).await;

            let (record, _) = wt.commit("Task work").await.unwrap();

            assert_eq!(other_branches(repo.path()).await, before, "{left_by:?}");
            assert_one_commit(repo.path(), &wt.base, "Task work").await;
            let (branch, commit) = Worktree::head_of(&wt.path).await.unwrap();
            assert_eq!(branch, TASK_4892, "{left_by:?}");
            assert_eq!(record.commit, Some(commit), "{left_by:?}");
            for (path, text) in [("work.txt", "work\n"), ("uncommitted.txt", "uncommitted\n")] {
                let kept = on_the_tasks_branch(repo.path(), path).await;
                assert_eq!(kept, text, "{left_by:?}");
            }
            assert_eq!(wt.folded_note().is_some(), commits, "{left_by:?}");
        }
    }

    /// #4892: a checkout without a branch of its own, as a repository skill's pull request is
    /// made in, commits on no branch: none is made or moved, also not one of the owner's with
    /// the checkout's name, or one `HEAD` was switched to.
    #[tokio::test]
    async fn a_checkout_without_a_branch_commits_on_none() {
        for (owners, switched) in [(false, false), (true, false), (true, true)] {
            let repo = repo_with_a_release().await;
            let root = tempfile::tempdir().unwrap();
            let base = git(
                repo.path(),
                &repo.path().join("hooks"),
                &["rev-parse", "HEAD"],
            )
            .await
            .unwrap();
            let base = base.trim();
            let wt = Worktree::for_check(repo.path(), root.path(), base)
                .await
                .unwrap();
            if owners {
                let branch = ["branch", &wt.branch, "release"];
                git(&wt.path, &wt.hooks, &branch).await.unwrap();
            }
            if switched {
                let switch = ["switch", "-q", "release"];
                git(&wt.path, &wt.hooks, &switch).await.unwrap();
            }
            write_file(&wt.path, "work.txt", "work\n");
            let before = other_branches(repo.path()).await;

            let (record, _) = wt.commit("Add work").await.unwrap();

            assert_eq!(other_branches(repo.path()).await, before);
            let at = Worktree::head_of(&wt.path).await.unwrap();
            let commit = record.commit.unwrap();
            assert_eq!(at, ("HEAD".to_owned(), commit.clone()));
            assert_eq!(commits_after(&wt, base).await, [commit]);
        }
    }

    /// #4892: a task that finishes while a merge, a cherry-pick or a rebase of its model's is
    /// stopped on a conflict has all its files in one commit on its branch, with nothing under
    /// way after it.
    #[tokio::test]
    async fn a_finished_task_with_a_merge_cherry_pick_or_rebase_under_way_commits_its_files() {
        for command in STOPPED_COMMANDS {
            let repo = repo_with_a_release().await;
            let root = tempfile::tempdir().unwrap();
            let wt = Worktree::create(repo.path(), root.path(), TASK_4892)
                .await
                .unwrap();
            stop_on_a_conflict(&wt, command).await;
            let before = other_branches(repo.path()).await;

            wt.commit("Task work").await.unwrap();

            assert_eq!(other_branches(repo.path()).await, before, "{command:?}");
            assert_one_commit(repo.path(), &wt.base, "Task work").await;
            assert_kept_with_the_conflict(repo.path()).await;
            let status = git(&wt.path, &wt.hooks, &["status"]).await.unwrap();
            assert!(status.contains(TASK_4892), "{status}");
            for under_way in ["merging", "cherry-pick", "rebas"] {
                assert!(!status.contains(under_way), "{status}");
            }
        }
    }

    /// #4892: so does a task that is cancelled then, as unfinished work.
    #[tokio::test]
    async fn a_cancelled_task_keeps_its_files_from_a_merge_cherry_pick_or_rebase_under_way() {
        for command in STOPPED_COMMANDS {
            let repo = repo_with_a_release().await;
            let root = tempfile::tempdir().unwrap();
            let mut wt = Worktree::create(repo.path(), root.path(), TASK_4892)
                .await
                .unwrap();
            wt.keep_unfinished("Half done (unfinished)".into());
            let base = wt.base.clone();
            stop_on_a_conflict(&wt, command).await;
            let before = other_branches(repo.path()).await;

            drop(wt);

            assert_eq!(other_branches(repo.path()).await, before, "{command:?}");
            assert_one_commit(repo.path(), &base, "Half done (unfinished)").await;
            assert_kept_with_the_conflict(repo.path()).await;
        }
    }

    /// #4892: a cancelled task's merge under way without a conflict keeps its files too, and
    /// its one commit isn't a merge.
    #[tokio::test]
    async fn a_cancelled_task_keeps_its_files_from_a_merge_without_conflicts() {
        let repo = repo_with_a_release().await;
        let root = tempfile::tempdir().unwrap();
        let mut wt = Worktree::create(repo.path(), root.path(), TASK_4892)
            .await
            .unwrap();
        wt.keep_unfinished("Half done (unfinished)".into());
        let base = wt.base.clone();
        write_file(&wt.path, "committed.txt", "committed\n");
        git(&wt.path, &wt.hooks, &["add", "-A"]).await.unwrap();
        model_commits(&wt, "The model's work").await;
        let merge = ["merge", "--no-ff", "--no-commit", "release"];
        model_runs(&wt, &merge).await.unwrap();
        let merging = ["rev-parse", "--verify", "MERGE_HEAD"];
        git(&wt.path, &wt.hooks, &merging).await.unwrap();
        assert!(wt.unmerged(None).await.unwrap().is_empty());
        write_file(&wt.path, "uncommitted.txt", "uncommitted\n");
        let before = other_branches(repo.path()).await;

        drop(wt);

        assert_eq!(other_branches(repo.path()).await, before);
        assert_one_commit(repo.path(), &base, "Half done (unfinished)").await;
        for (path, text) in [
            ("a.txt", "one\nreleased\n"),
            ("committed.txt", "committed\n"),
            ("released.txt", "the owner's\n"),
            ("uncommitted.txt", "uncommitted\n"),
        ] {
            assert_eq!(on_the_tasks_branch(repo.path(), path).await, text, "{path}");
        }
    }

    /// Ends the task of `wt`, finished or cancelled: the subject of the commit it makes.
    async fn end_task(mut wt: Worktree, cancelled: bool) -> &'static str {
        if cancelled {
            wt.keep_unfinished("Half done (unfinished)".into());
            return "Half done (unfinished)";
        }
        wt.commit("Task work").await.unwrap();
        "Task work"
    }

    /// Commits `files` in `wt` as its task's model does.
    async fn model_commits_files(wt: &Worktree, files: &[(&str, &str)]) {
        for (path, text) in files {
            write_file(&wt.path, path, text);
        }
        git(&wt.path, &wt.hooks, &["add", "-A"]).await.unwrap();
        model_commits(wt, "The model's work").await;
    }

    /// #4892: a finished task's work brought up to date with the repository moves only the
    /// task's own branch to the new commit, wherever its model left `HEAD`.
    #[tokio::test]
    async fn a_moved_base_moves_no_branch_but_the_tasks() {
        let branch = format!("refs/heads/{TASK_4892}");
        for left_by in [
            &["switch", "-q", "release"][..],
            &["branch", "-m", "renamed"][..],
            &["symbolic-ref", &branch, "refs/heads/release"][..],
        ] {
            let repo = repo_with_a_release().await;
            let root = tempfile::tempdir().unwrap();
            let mut wt = Worktree::create(repo.path(), root.path(), TASK_4892)
                .await
                .unwrap();
            let head = upstream(repo.path(), "newer.txt", "newer\n").await;
            git(&wt.path, &wt.hooks, left_by).await.unwrap();
            write_file(&wt.path, "work.txt", "work\n");
            let before = other_branches(repo.path()).await;

            let moved = wt.move_to(head.clone()).await.unwrap();
            assert!(matches!(&moved, BaseMove::Moved(c) if c.is_empty()));
            assert_eq!(other_branches(repo.path()).await, before, "{left_by:?}");
            wt.commit("Task work").await.unwrap();

            assert_eq!(other_branches(repo.path()).await, before, "{left_by:?}");
            assert_one_commit(repo.path(), &head, "Task work").await;
            for (path, text) in [("work.txt", "work\n"), ("newer.txt", "newer\n")] {
                let kept = on_the_tasks_branch(repo.path(), path).await;
                assert_eq!(kept, text, "{left_by:?}");
            }
        }
    }

    /// #4892: a task cancelled while a blocking job works in its worktree keeps its work once
    /// that job is done, and the worktree isn't removed before.
    #[tokio::test]
    async fn a_worktree_waits_for_a_cancelled_tasks_job_before_it_goes() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let mut wt = Worktree::create(repo.path(), root.path(), TASK_4892)
            .await
            .unwrap();
        wt.keep_unfinished("Half done (unfinished)".into());
        let path = wt.path.clone();
        let late = path.join("late.txt");
        let (started, at_work) = std::sync::mpsc::channel();
        let (go_on, may_go_on) = std::sync::mpsc::channel::<()>();
        let job = wt.blocking(move || {
            started.send(())?;
            may_go_on.recv()?;
            fs::write(late, "late\n")?;
            Ok(())
        });
        let begun = async {
            while at_work.try_recv().is_err() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            done = job => panic!("the job didn't wait: {done:?}"),
            () = begun => {}
        }

        let goes = std::thread::spawn(move || drop(wt));
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!goes.is_finished());
        assert!(path.join("a.txt").exists());
        go_on.send(()).unwrap();
        goes.join().unwrap();

        assert!(!path.exists());
        assert_eq!(on_the_tasks_branch(repo.path(), "late.txt").await, "late\n");
    }

    /// #4892: what the model committed on the task's branch before it switched away from it is
    /// in the task's one commit, with what it did after, finished or cancelled.
    #[tokio::test]
    async fn commits_the_model_switched_away_from_are_kept() {
        for left_by in [
            &["switch", "-q", "release"][..],
            &["checkout", "-q", "--detach", "HEAD~1"][..],
        ] {
            for cancelled in [false, true] {
                let repo = repo_with_a_release().await;
                let root = tempfile::tempdir().unwrap();
                let wt = Worktree::create(repo.path(), root.path(), TASK_4892)
                    .await
                    .unwrap();
                let base = wt.base.clone();
                model_commits_files(&wt, &[("first.txt", "first\n")]).await;
                model_commits_files(&wt, &[("committed.txt", "committed\n")]).await;
                git(&wt.path, &wt.hooks, left_by).await.unwrap();
                write_file(&wt.path, "uncommitted.txt", "uncommitted\n");
                let before = other_branches(repo.path()).await;

                let subject = end_task(wt, cancelled).await;

                assert_eq!(other_branches(repo.path()).await, before, "{left_by:?}");
                assert_one_commit(repo.path(), &base, subject).await;
                for (path, text) in [
                    ("first.txt", "first\n"),
                    ("committed.txt", "committed\n"),
                    ("uncommitted.txt", "uncommitted\n"),
                ] {
                    let kept = on_the_tasks_branch(repo.path(), path).await;
                    assert_eq!(kept, text, "{left_by:?}");
                }
            }
        }
    }

    /// #4892: a rebase stopped on a conflict has the model's later commits still to replay:
    /// they are in the task's one commit too, with either of git's backends.
    #[tokio::test]
    async fn commits_a_stopped_rebase_has_yet_to_replay_are_kept() {
        for backend in ["--merge", "--apply"] {
            for cancelled in [false, true] {
                let repo = repo_with_a_release().await;
                let root = tempfile::tempdir().unwrap();
                let wt = Worktree::create(repo.path(), root.path(), TASK_4892)
                    .await
                    .unwrap();
                let base = wt.base.clone();
                let first = [("a.txt", "one\nmine\n"), ("committed.txt", "committed\n")];
                model_commits_files(&wt, &first).await;
                model_commits_files(&wt, &[("second.txt", "second\n")]).await;
                model_commits_files(&wt, &[("second.txt", "third\n")]).await;
                let rebase = ["rebase", backend, "release"];
                model_runs(&wt, &rebase).await.unwrap_err();
                assert!(!wt.path.join("second.txt").exists());
                write_file(&wt.path, "uncommitted.txt", "uncommitted\n");
                let before = other_branches(repo.path()).await;

                let subject = end_task(wt, cancelled).await;

                assert_eq!(other_branches(repo.path()).await, before, "{backend}");
                assert_one_commit(repo.path(), &base, subject).await;
                assert_kept_with_the_conflict(repo.path()).await;
                let second = on_the_tasks_branch(repo.path(), "second.txt").await;
                assert_eq!(second, "third\n", "{backend}");
            }
        }
    }

    /// #4892: changes git put aside before a merge or rebase that stopped are in the task's one
    /// commit, and not left in the repository's stash list. Those that conflict are there with
    /// conflict markers, and in the stash list too.
    #[tokio::test]
    async fn changes_put_aside_by_a_merge_or_rebase_under_way_are_kept() {
        for command in [
            &["-c", "merge.autostash=true", "merge", "release"][..],
            &["-c", "rebase.autostash=true", "rebase", "release"][..],
        ] {
            for (path, text, conflicts) in [
                ("committed.txt", "changed\n", false),
                ("a.txt", "one\nmine, changed\n", true),
            ] {
                for cancelled in [false, true] {
                    let repo = repo_with_a_release().await;
                    let root = tempfile::tempdir().unwrap();
                    let wt = Worktree::create(repo.path(), root.path(), TASK_4892)
                        .await
                        .unwrap();
                    let base = wt.base.clone();
                    let work = [("a.txt", "one\nmine\n"), ("committed.txt", "committed\n")];
                    model_commits_files(&wt, &work).await;
                    write_file(&wt.path, path, text);
                    model_runs(&wt, command).await.unwrap_err();
                    let left = fs::read_to_string(wt.path.join(path)).unwrap();
                    assert!(!left.contains("changed"), "{command:?}: {left}");

                    let subject = end_task(wt, cancelled).await;

                    assert_one_commit(repo.path(), &base, subject).await;
                    let kept = on_the_tasks_branch(repo.path(), path).await;
                    let hooks = repo.path().join("hooks");
                    let list = ["stash", "list"];
                    let stashed = git(repo.path(), &hooks, &list).await.unwrap();
                    if conflicts {
                        assert!(kept.contains("mine, changed\n"), "{command:?}: {kept}");
                        assert!(kept.contains("<<<<<<<"), "{command:?}: {kept}");
                        assert_eq!(stashed.lines().count(), 1, "{command:?}: {stashed}");
                    } else {
                        assert_eq!(kept, text, "{command:?}");
                        assert_eq!(stashed, "", "{command:?}");
                    }
                }
            }
        }
    }

    /// #4892: when the model made the task's branch a symbolic ref to one of the owner's, the
    /// task's commit is on the task's branch, and the owner's stays where it was.
    #[tokio::test]
    async fn a_tasks_branch_made_a_symbolic_ref_moves_no_other() {
        for cancelled in [false, true] {
            let repo = repo_with_a_release().await;
            let root = tempfile::tempdir().unwrap();
            let wt = Worktree::create(repo.path(), root.path(), TASK_4892)
                .await
                .unwrap();
            let base = wt.base.clone();
            write_file(&wt.path, "work.txt", "work\n");
            let branch = format!("refs/heads/{TASK_4892}");
            let link = ["symbolic-ref", &branch, "refs/heads/release"];
            git(&wt.path, &wt.hooks, &link).await.unwrap();
            let before = other_branches(repo.path()).await;

            let subject = end_task(wt, cancelled).await;

            assert_eq!(other_branches(repo.path()).await, before);
            assert_one_commit(repo.path(), &base, subject).await;
            let work = on_the_tasks_branch(repo.path(), "work.txt").await;
            assert_eq!(work, "work\n");
        }
    }

    /// #4892: work the files lack is in them before the task's checks run, its conflicts found
    /// as any others are, and the task's result still says that commits were folded.
    #[tokio::test]
    async fn recovered_work_is_in_the_files_the_checks_see() {
        let repo = repo_with_a_release().await;
        let root = tempfile::tempdir().unwrap();
        for (branch, left_by, conflicts) in [
            (
                TASK_4892,
                &["checkout", "-q", "--detach", "HEAD~1"][..],
                false,
            ),
            ("p2p/boss/4892-2", &["switch", "-q", "release"][..], true),
        ] {
            let wt = Worktree::create(repo.path(), root.path(), branch)
                .await
                .unwrap();
            let work = [("a.txt", "one\nmine\n"), ("committed.txt", "committed\n")];
            model_commits_files(&wt, &work).await;
            git(&wt.path, &wt.hooks, left_by).await.unwrap();
            assert!(!wt.path.join("committed.txt").exists());

            wt.recover_work().await.unwrap();

            assert!(wt.path.join("committed.txt").exists());
            let marked = wt.conflict_markers().await.unwrap();
            let marked: Vec<&str> = marked.iter().map(|m| m.path.as_str()).collect();
            let expected: &[&str] = if conflicts { &["a.txt"] } else { &[] };
            assert_eq!(marked, expected, "{left_by:?}");
            wt.commit("Task work").await.unwrap();
            assert!(wt.folded_note().is_some(), "{left_by:?}");
        }
    }

    /// #4892: when another worktree has the task's branch checked out, as it may once the model
    /// switched away from it, nothing moves that branch: the task fails, naming that worktree,
    /// which stays clean, and its unfinished work goes on a branch next to the task's.
    #[tokio::test]
    async fn a_tasks_branch_checked_out_elsewhere_stays_as_it_is() {
        let repo = repo_with_a_release().await;
        let root = tempfile::tempdir().unwrap();
        let mut wt = Worktree::create(repo.path(), root.path(), TASK_4892)
            .await
            .unwrap();
        wt.keep_unfinished("Half done (unfinished)".into());
        let hooks = wt.hooks.clone();
        let base = wt.base.clone();
        model_commits_files(&wt, &[("committed.txt", "committed\n")]).await;
        let switch = ["switch", "-q", "release"];
        git(&wt.path, &hooks, &switch).await.unwrap();
        write_file(&wt.path, "work.txt", "work\n");
        let other = root.path().join("other");
        let add = ["worktree", "add", "-q", other.to_str().unwrap(), TASK_4892];
        git(repo.path(), &hooks, &add).await.unwrap();
        let state = async || {
            let status = git(&other, &hooks, &["status", "--porcelain"]).await;
            (Worktree::head_of(&other).await.unwrap(), status.unwrap())
        };
        let before = state().await;
        assert_eq!((before.0.0.as_str(), before.1.as_str()), (TASK_4892, ""));
        let branches = other_branches(repo.path()).await;

        for error in [
            wt.recover_work().await.unwrap_err(),
            wt.move_to(base.clone()).await.map(drop).unwrap_err(),
            wt.commit("Task work").await.map(drop).unwrap_err(),
        ] {
            let said = format!("{error:#}");
            assert!(said.contains("checked out in another worktree"), "{said}");
        }
        let (on, _) = Worktree::head_of(&wt.path).await.unwrap();
        assert_eq!(on, "release");
        assert!(!wt.path.join("committed.txt").exists());
        assert_eq!(state().await, before);

        drop(wt);

        assert_eq!(state().await, before);
        assert_eq!(other_branches(repo.path()).await, branches);
        let left = format!("{TASK_4892}-left");
        let log = ["log", "-1", "--format=%P %s", &left];
        let log = git(repo.path(), &hooks, &log).await.unwrap();
        assert_eq!(log.trim(), format!("{base} Half done (unfinished)"));
        for (path, text) in [("committed.txt", "committed\n"), ("work.txt", "work\n")] {
            let show = ["show", &format!("{left}:{path}")];
            assert_eq!(git(repo.path(), &hooks, &show).await.unwrap(), text);
        }
    }

    /// #4892: a commit that came with a branch the model switched to isn't said to be the
    /// model's.
    #[tokio::test]
    async fn commits_of_a_branch_switched_to_arent_called_the_models() {
        let repo = repo_with_a_release().await;
        let root = tempfile::tempdir().unwrap();
        let wt = Worktree::create(repo.path(), root.path(), TASK_4892)
            .await
            .unwrap();
        let switch = ["switch", "-q", "release"];
        git(&wt.path, &wt.hooks, &switch).await.unwrap();
        write_file(&wt.path, "work.txt", "work\n");

        wt.commit("Task work").await.unwrap();

        let note = wt.folded_note().unwrap();
        assert!(note.starts_with("1 commit that the runtime"), "{note}");
        assert!(note.contains("or one of a branch it switched to"), "{note}");
    }

    /// Has the model's rebase of a merged topic, with `--rebase-merges`, stop on a conflict in
    /// a.txt once the topic is replayed and before it is merged.
    async fn stop_before_a_merge(wt: &Worktree) {
        let topic = ["switch", "-q", "-c", "topic"];
        git(&wt.path, &wt.hooks, &topic).await.unwrap();
        model_commits_files(wt, &[("topic.txt", "topic\n")]).await;
        let back = ["switch", "-q", TASK_4892];
        git(&wt.path, &wt.hooks, &back).await.unwrap();
        let first = [("a.txt", "one\nmine\n"), ("committed.txt", "committed\n")];
        model_commits_files(wt, &first).await;
        let merge = ["merge", "-q", "--no-ff", "-m", "Merge topic", "topic"];
        model_runs(wt, &merge).await.unwrap();
        let merged = ["branch", "-q", "-D", "topic"];
        git(&wt.path, &wt.hooks, &merged).await.unwrap();
        let rebase = ["rebase", "--rebase-merges", "release"];
        model_runs(wt, &rebase).await.unwrap_err();
        let todo = git_state(&wt.path, &wt.hooks, "rebase-merge/git-rebase-todo");
        let todo = fs::read_to_string(todo.unwrap().unwrap()).unwrap();
        assert!(todo.starts_with("merge -C"), "{todo}");
        assert!(!wt.path.join("topic.txt").exists());
        write_file(&wt.path, "uncommitted.txt", "uncommitted\n");
    }

    /// #4892: a rebase with `--rebase-merges` that stopped between going back to the mainline
    /// and merging a topic it replayed has that topic's work in the task's one commit too.
    #[tokio::test]
    async fn a_topic_a_stopped_rebase_has_yet_to_merge_is_kept() {
        for cancelled in [false, true] {
            let repo = repo_with_a_release().await;
            let root = tempfile::tempdir().unwrap();
            let wt = Worktree::create(repo.path(), root.path(), TASK_4892)
                .await
                .unwrap();
            let base = wt.base.clone();
            stop_before_a_merge(&wt).await;
            let before = other_branches(repo.path()).await;

            let subject = end_task(wt, cancelled).await;

            assert_eq!(other_branches(repo.path()).await, before);
            assert_one_commit(repo.path(), &base, subject).await;
            assert_kept_with_the_conflict(repo.path()).await;
            let topic = on_the_tasks_branch(repo.path(), "topic.txt").await;
            assert_eq!(topic, "topic\n");
        }
    }

    /// #4892: when the model's commits can't be taken into the files, as a binary file both
    /// sides added or a topic a rebase can't merge any more, the task fails with its branch
    /// where it was. The commits are on a branch next to the task's, which the error names,
    /// also once the rest is kept as unfinished work.
    #[tokio::test]
    async fn commits_that_cant_be_taken_in_are_kept_next_to_the_tasks_branch() {
        for (path, of_the_task) in [("image.bin", "\0task"), ("topic.txt", "topic\n")] {
            let repo = repo_with_a_release().await;
            let hooks = repo.path().join("hooks");
            let root = tempfile::tempdir().unwrap();
            let mut wt = Worktree::create(repo.path(), root.path(), TASK_4892)
                .await
                .unwrap();
            wt.keep_unfinished("Half done (unfinished)".into());
            let base = wt.base.clone();
            if path == "image.bin" {
                model_commits_files(&wt, &[(path, of_the_task)]).await;
                let switch = ["switch", "-q", "release"];
                git(&wt.path, &wt.hooks, &switch).await.unwrap();
                write_file(&wt.path, path, "\0release");
            } else {
                stop_before_a_merge(&wt).await;
                // Git names the label after the merge's subject; deleting one that isn't there
                // succeeds too.
                let label = "refs/rewritten/Merge-topic";
                let there = ["rev-parse", "--verify", label];
                git(&wt.path, &wt.hooks, &there).await.unwrap();
                let delete = ["update-ref", "-d", label];
                git(&wt.path, &wt.hooks, &delete).await.unwrap();
            }
            let at = async |rev: &str| {
                let args = ["rev-parse", "--verify", rev];
                git(repo.path(), &hooks, &args).await
            };
            let tip = at(TASK_4892).await.unwrap();
            let left = format!("{TASK_4892}-left");

            for error in [
                wt.recover_work().await.unwrap_err(),
                wt.commit("Task work").await.map(drop).unwrap_err(),
            ] {
                let said = format!("{error:#}");
                let why = path.trim_end_matches(".txt");
                assert!(said.contains(&left) && said.contains(why), "{said}");
            }
            assert_eq!(at(TASK_4892).await.unwrap(), tip);
            assert_eq!(at(&left).await.unwrap(), tip);

            drop(wt);

            assert_one_commit(repo.path(), &base, "Half done (unfinished)").await;
            if path == "image.bin" {
                let kept = on_the_tasks_branch(repo.path(), path).await;
                assert_eq!(kept, "\0release");
            }
            assert_eq!(at(&left).await.unwrap(), tip);
            at(&format!("{left}-2")).await.unwrap_err();
            let show = ["show", &format!("{left}:{path}")];
            let kept = git(repo.path(), &hooks, &show).await.unwrap();
            assert_eq!(kept, of_the_task);
        }
    }

    /// #2134: when the model's commits can't be folded, here because it left `HEAD` on a new
    /// branch with no commit, the commit fails, saying it was folding the model's commits.
    #[tokio::test]
    async fn a_fold_that_fails_says_so() {
        let repo = repo().await;
        let root = tempfile::tempdir().unwrap();
        let wt = Worktree::create(repo.path(), root.path(), "p2p/boss/2134-5")
            .await
            .unwrap();
        std::fs::write(wt.path.join("a.txt"), "one\nfixed\n").unwrap();
        git(
            &wt.path,
            &wt.hooks,
            &["checkout", "-q", "--orphan", "elsewhere"],
        )
        .await
        .unwrap();

        let error = wt.commit("Task work").await.unwrap_err();
        let said = format!("{error:#}");
        assert!(
            said.starts_with("folding the commits the model made by itself into one signed commit"),
            "{said}"
        );
    }
}
