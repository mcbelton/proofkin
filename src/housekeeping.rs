//! Housekeeping each agent runs by itself, hourly and when one of its tasks ends (#1614). It
//! removes the model's session logs once they are older than their retention, deletes the task
//! branches whose work is merged or no longer needed (for a done plan step, once its boss said
//! so: see [`crate::branch_needs`]), and removes the build caches of worktree
//! slots left idle or grown past their cap. A pass first lists what it would remove
//! ([`Housekeeping::plan`], what a dry run shows), then removes those, logs each removal with its
//! size, and records when it ran and what it removed ([`Record`]).
//!
//! It never removes the session of a running or resumable task, a branch that a running task,
//! an open pull request or a resumable step uses, a branch holding unfinished work younger than
//! its retention, nor anything of a worktree slot a task works in: a slot whose caches passed
//! their cap meanwhile is cleared before its next task (see [`crate::worktree`]). Removing idle
//! worktrees' caches under the disk floor stays the last resort ([`crate::check_slots`]). The
//! [`Limits`] are settings of the agent's owner, kept in its profile: no peer changes them, a
//! boss that controls the agent included.
//!
//! `proofkin worktrees` lists what the agent's work keeps on disk ([`Housekeeping::inventory`]):
//! its worktrees with their build caches, its folders' task branches and the model's session
//! logs; `--clean` runs a pass now, and `--clean --dry-run` shows what one would remove. The
//! agent tells its peers its [`Footprint`] and its last pass in numbers ([`Report`]), with its
//! machine's readings.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::audit::{AuditEntry, AuditLog, BranchRemovedRecord, Outcome};
use crate::branch_needs::{BranchNeed, Kept, Need};
use crate::profile::Profile;
use crate::resources::folder_size;
use crate::worktree::NumberedWorktree;

const HOUR: u64 = 3600;
const DAY: u64 = 24 * HOUR;

/// Days the model's session logs are kept when the owner doesn't say.
pub const SESSION_DAYS: u32 = 7;
/// Days a branch whose task ended and whose work isn't needed is kept when the owner doesn't
/// say; unfinished work stays on its branch as long.
pub const BRANCH_DAYS: u32 = 14;
/// Hours an idle worktree slot keeps its build caches when the owner doesn't say.
pub const IDLE_CACHE_HOURS: u32 = 48;
/// Bytes of build caches a worktree slot keeps when the owner doesn't say.
pub const CACHE_CAP: u64 = 40 << 30;
/// The longest the owner may keep session logs or ended tasks' branches, in days.
pub const MAX_DAYS: u32 = 365;
/// The longest the owner may let an idle slot keep its build caches, in hours.
pub const MAX_IDLE_HOURS: u32 = 24 * 365;
/// The smallest cap the owner may set on a slot's build caches.
pub const MIN_CACHE_CAP: u64 = 1 << 30;

/// How long an agent keeps what its tasks leave, and how large it lets a worktree slot's build
/// caches grow: settings of its owner (`proofkin agent limits`), each one left out at its
/// default. No limits request from a peer carries them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    /// Days the model's session logs are kept ([`SESSION_DAYS`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_days: Option<u32>,
    /// Days a branch is kept once its task ended, when its work isn't needed ([`BRANCH_DAYS`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_days: Option<u32>,
    /// Hours an idle worktree slot keeps its build caches ([`IDLE_CACHE_HOURS`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_cache_hours: Option<u32>,
    /// Bytes of build caches a worktree slot keeps ([`CACHE_CAP`]): past them, its largest build
    /// tree is cleared before its next task.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_cap: Option<u64>,
}

impl Limits {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// These limits with those set in `change` replacing them.
    pub fn with(&self, change: &Self) -> Self {
        Self {
            session_days: change.session_days.or(self.session_days),
            branch_days: change.branch_days.or(self.branch_days),
            idle_cache_hours: change.idle_cache_hours.or(self.idle_cache_hours),
            cache_cap: change.cache_cap.or(self.cache_cap),
        }
    }

    /// Refuses keeping session logs or branches other than 1 to 365 days, idle caches other
    /// than 1 hour to a year, and a cap under 1 GiB.
    pub fn validate(&self) -> Result<()> {
        for (what, days) in [
            ("session logs", self.session_days),
            ("ended tasks' branches", self.branch_days),
        ] {
            if let Some(days) = days {
                ensure!(
                    (1..=MAX_DAYS).contains(&days),
                    "{what} are kept 1 to {MAX_DAYS} days, not {days}"
                );
            }
        }
        if let Some(hours) = self.idle_cache_hours {
            ensure!(
                (1..=MAX_IDLE_HOURS).contains(&hours),
                "idle worktrees keep their build caches 1 to {MAX_IDLE_HOURS} hours, not {hours}"
            );
        }
        if let Some(cap) = self.cache_cap {
            ensure!(
                cap >= MIN_CACHE_CAP,
                "the cap on a worktree's build caches is at least 1 GiB, not {}",
                size_text(cap)
            );
        }
        Ok(())
    }

    /// The limits a pass applies: the defaults of those left out, and a hand-edited value out
    /// of range taken as the nearest.
    pub fn policy(&self) -> Policy {
        Policy {
            sessions: days(self.session_days.unwrap_or(SESSION_DAYS).clamp(1, MAX_DAYS)),
            branches: days(self.branch_days.unwrap_or(BRANCH_DAYS).clamp(1, MAX_DAYS)),
            idle_caches: hours(
                self.idle_cache_hours
                    .unwrap_or(IDLE_CACHE_HOURS)
                    .clamp(1, MAX_IDLE_HOURS),
            ),
            cache_cap: self.cache_cap.unwrap_or(CACHE_CAP).max(MIN_CACHE_CAP),
        }
    }

    /// In words, with the defaults of those left out: "session logs kept 7 days; ended tasks'
    /// branches 14 days; idle worktrees' build caches 48 hours; build caches capped at 40 GiB a
    /// worktree".
    pub fn summary(&self) -> String {
        let policy = self.policy();
        format!(
            "session logs kept {}; ended tasks' branches {}; idle worktrees' build caches {}; \
             build caches capped at {} a worktree",
            in_days(policy.sessions),
            in_days(policy.branches),
            in_hours(policy.idle_caches),
            size_text(policy.cache_cap)
        )
    }
}

/// [`Limits`] as a pass applies them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// How long the model's session logs are kept, from their last change.
    pub sessions: Duration,
    /// How long a branch is kept once its task ended, when its work isn't needed; and how long
    /// unfinished work is kept on its branch.
    pub branches: Duration,
    /// How long an idle worktree slot keeps its build caches.
    pub idle_caches: Duration,
    /// Bytes of build caches a worktree slot keeps.
    pub cache_cap: u64,
}

impl Default for Policy {
    fn default() -> Self {
        Limits::default().policy()
    }
}

/// The ids of the model sessions a task's runs start: while the task runs, or its result waits
/// for its requester to come back for it, a pass keeps their logs (see [`InUse`]). Clones share
/// the ids; two are equal when they share them.
#[derive(Debug, Clone, Default)]
pub struct SessionIds(Arc<Mutex<Vec<String>>>);

impl SessionIds {
    /// Tells it a run started session `id`.
    pub fn add(&self, id: &str) {
        let mut ids = self.0.lock().unwrap();
        if !ids.iter().any(|known| known == id) {
            ids.push(id.to_owned());
        }
    }

    pub fn ids(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

impl PartialEq for SessionIds {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for SessionIds {}

/// Where a Copilot home keeps the model's session logs, a folder each (`<id>/events.jsonl`).
pub const SESSION_STATE: &str = "session-state";
/// Where Proofkin marks, in a Copilot home, the sessions running now: a locked file each.
const LIVE_SESSIONS: &str = "proofkin-live-sessions";

/// The Copilot home of `profile`'s agent (`<profile>/copilot`), whose session logs it cleans.
fn copilot_home(profile: &Profile) -> PathBuf {
    profile.dir.join(crate::llm::Provider::Copilot.to_string())
}

/// Where the model's session logs of `profile`'s agent are (`<profile>/copilot/session-state`):
/// its reported disk use counts them.
pub fn session_logs(profile: &Profile) -> PathBuf {
    copilot_home(profile).join(SESSION_STATE)
}

/// A model session running now. While it is held, no pass removes the session's log, in this
/// process or another; dropping it lets it go.
#[derive(Debug)]
pub struct LiveSession {
    file: Option<File>,
    path: PathBuf,
}

impl LiveSession {
    /// Marks session `id` of the Copilot home `home` as running.
    pub fn hold(home: &Path, id: &str) -> Result<Self> {
        ensure!(session_id_ok(id), "{id:?} isn't a session id");
        let dir = home.join(LIVE_SESSIONS);
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let path = dir.join(format!("{id}.lock"));
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        file.try_lock()
            .map_err(|error| anyhow::anyhow!("{error}"))
            .with_context(|| format!("locking {}", path.display()))?;
        Ok(Self {
            file: Some(file),
            path,
        })
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            let _ = file.unlock();
        }
        let _ = fs::remove_file(&self.path);
    }
}

/// A session id as a file name: letters, digits, `-`, `_` and `.`, not first.
fn session_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn live_marker(home: &Path, id: &str) -> PathBuf {
    home.join(LIVE_SESSIONS).join(format!("{id}.lock"))
}

/// Whether session `id` of Copilot home `home` runs now, as its [`LiveSession`] says. One whose
/// mark can't be read counts as running.
pub(crate) fn is_live(home: &Path, id: &str) -> bool {
    if !session_id_ok(id) {
        return false;
    }
    let Ok(file) = OpenOptions::new().write(true).open(live_marker(home, id)) else {
        return false;
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(TryLockError::WouldBlock | TryLockError::Error(_)) => true,
    }
}

/// What the agent's running and resumable work uses, which a pass keeps whatever else it says.
/// The running agent tells `proofkin worktrees --clean` (see
/// [`crate::agent::Agent::housekeeping_in_use`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InUse {
    /// The model sessions of its running tasks, and of those whose results wait for their
    /// requesters, by id.
    pub sessions: BTreeSet<String>,
    /// The task branches its pull request steps follow and its waiting results name, with what
    /// uses each, in words.
    pub branches: BTreeMap<String, String>,
    /// What bosses (by endpoint id) said of their tasks' branches that the agent hasn't kept in
    /// its profile yet: newer than what it kept.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub said: Vec<(String, BranchNeed)>,
    /// The tasks of each connected boss (by endpoint id) whose run it said, on its connection
    /// now, later plans superseded. A superseded run may be resumed while its boss is away, so
    /// such a word it gave before frees no branch.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub superseded: BTreeMap<String, BTreeSet<u64>>,
}

/// A folder shared with worktrees, whose task branches a pass cleans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    /// Its name, as peers ask for it.
    pub name: String,
    /// Its checkout: the repository its tasks' branches are in.
    pub repo: PathBuf,
    /// The branch its tasks' work goes into: its linked repository's, else the one its checkout
    /// is on. None: no branch counts as merged.
    pub base: Option<String>,
}

/// What a pass removes: its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A model session's log.
    SessionLog,
    /// A task branch.
    Branch,
    /// An idle worktree slot's build caches.
    IdleCaches,
    /// A build tree of a worktree slot whose caches passed their cap.
    BuildTree,
}

/// Something a pass removes: what it is, the space it takes, and why it goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub kind: Kind,
    /// The session's id; the folder and branch (`app: p2p/boss/7-1796...`); the worktree slot
    /// (`app/boss/1`); or the slot and its build tree (`app/boss/1: target/`).
    pub name: String,
    /// Bytes it takes on disk; none counted for a branch, whose commits may be its base's.
    pub bytes: u64,
    /// Why it goes, in words.
    pub why: String,
}

impl Item {
    /// What it is, why it goes and the space it takes (none said for a branch), in words:
    /// "the model session log 4f2c... (2 MiB): last written 8 days ago; session logs are kept 7
    /// days".
    pub fn text(&self) -> String {
        match self.kind {
            Kind::Branch => format!("{}: {}", self.describe(), self.why),
            _ => format!(
                "{} ({}): {}",
                self.describe(),
                size_text(self.bytes),
                self.why
            ),
        }
    }

    /// What it is, in words: "the model session log 4f2c...", "task branch app: p2p/boss/7-1".
    fn describe(&self) -> String {
        let what = match self.kind {
            Kind::SessionLog => "the model session log",
            Kind::Branch => "task branch",
            Kind::IdleCaches => "the build caches of idle worktree",
            Kind::BuildTree => "the build tree",
        };
        format!("{what} {}", self.name)
    }
}

/// One thing a pass removes, and how.
#[derive(Debug, Clone)]
pub struct Planned {
    pub item: Item,
    target: Target,
}

#[derive(Debug, Clone)]
enum Target {
    Session {
        home: PathBuf,
        id: String,
        path: PathBuf,
    },
    Branch {
        /// The shared folder's name.
        folder: String,
        repo: PathBuf,
        hooks: PathBuf,
        branch: String,
        commit: String,
        /// The boss's word it goes by, if it goes by one.
        said: Option<Box<Said>>,
    },
    /// An idle slot's caches, whole.
    Caches(NumberedWorktree),
    /// A slot's build tree past its cap: removed when the slot is idle, else at its next task.
    Tree {
        slot: NumberedWorktree,
        tree: String,
    },
    /// A build tree cleared before its slot's next task, waiting in its peer's trash.
    Trash(PathBuf),
}

/// The word of boss `boss` (an endpoint id) a branch goes by, and where the words are kept.
#[derive(Debug, Clone)]
struct Said {
    kept_at: PathBuf,
    boss: String,
    word: BranchNeed,
}

/// What bosses, by endpoint id, say of their tasks' branches as a pass deletes them.
pub(crate) trait Hearing {
    /// The word boss `boss` gave on its task `task_id` that the agent hasn't kept yet.
    fn waiting(&self, boss: &str, task_id: u64) -> Option<BranchNeed>;
    /// Whether boss `boss` is connected and said, on that connection, that later plans
    /// superseded the run of its task `task_id`.
    fn superseded(&self, boss: &str, task_id: u64) -> bool;
}

/// Hears nothing after the pass started.
impl Hearing for InUse {
    fn waiting(&self, _boss: &str, _task_id: u64) -> Option<BranchNeed> {
        None
    }

    fn superseded(&self, boss: &str, task_id: u64) -> bool {
        self.superseded
            .get(boss)
            .is_some_and(|tasks| tasks.contains(&task_id))
    }
}

impl Said {
    /// Whether it is still the boss's last word: none waiting to be kept, nor the one kept, says
    /// otherwise. That a run was superseded must also be what its boss, connected, says now.
    fn stands(&self, hearing: &dyn Hearing) -> Result<bool> {
        let task_id = self.word.task_id;
        // The waiting ones first: a word is kept before it stops waiting.
        let last = match hearing.waiting(&self.boss, task_id) {
            Some(word) => word == self.word,
            None => Kept::load(&self.kept_at)?.of(&self.boss, task_id) == Some(&self.word),
        };
        // The connection last, so that one lost meanwhile counts.
        let superseded = matches!(self.word.need, Need::Superseded { .. });
        Ok(last && (!superseded || hearing.superseded(&self.boss, task_id)))
    }
}

/// What a pass would remove now, the task branches it keeps and why, and what it couldn't look
/// at.
#[derive(Debug, Default)]
pub struct Plan {
    pub items: Vec<Planned>,
    /// The task branches it keeps, each with why (a dry run shows them beside what goes).
    pub kept: Vec<Item>,
    pub notes: Vec<String>,
}

impl Plan {
    pub fn items(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().map(|planned| &planned.item)
    }
}

/// A task branch (`p2p/<requester>/<task>-<time>`) of a folder shared with worktrees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskBranch {
    /// The folder whose repository has it.
    pub folder: String,
    pub name: String,
    /// Its commit, and when that was made.
    pub commit: String,
    pub committed: SystemTime,
    /// Its commit holds a task's unfinished work (see
    /// [`crate::worktree::Worktree::keep_unfinished`]).
    pub unfinished: bool,
    /// A worktree has it checked out: a task works on it.
    pub checked_out: bool,
}

/// A model session's log (`<Copilot home>/session-state/<id>/`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionLog {
    pub id: String,
    pub bytes: u64,
    /// When its newest file was last written.
    pub written: Option<SystemTime>,
    /// Its session runs now (see [`LiveSession`]).
    pub live: bool,
}

/// A numbered worktree, with the bytes it takes.
#[derive(Debug, Clone)]
pub struct MeasuredWorktree {
    pub worktree: NumberedWorktree,
    /// Bytes in its checkout, its build trees left out.
    pub checkout_bytes: u64,
    /// Bytes in its build caches: those it keeps for its next task, and the build trees in its
    /// checkout while a task works in it.
    pub cache_bytes: u64,
}

/// What an agent's work keeps on disk, item by item (see [`Housekeeping::inventory`]).
#[derive(Debug, Default)]
pub struct Inventory {
    pub worktrees: Vec<MeasuredWorktree>,
    /// Bytes in the build trees cleared before their worktrees' next task, which the next pass
    /// removes.
    pub trash: u64,
    pub branches: Vec<TaskBranch>,
    /// The model's session logs, the least recently written first.
    pub sessions: Vec<SessionLog>,
    /// What couldn't be looked at, and why.
    pub notes: Vec<String>,
}

impl Inventory {
    /// What it all takes, in numbers.
    pub fn footprint(&self) -> Footprint {
        let worktrees = self.worktrees.iter();
        Footprint {
            worktrees: count_u32(self.worktrees.len()),
            worktree_bytes: worktrees
                .clone()
                .fold(0u64, |sum, w| sum.saturating_add(w.checkout_bytes)),
            build_cache_bytes: worktrees
                .fold(self.trash, |sum, w| sum.saturating_add(w.cache_bytes)),
            task_branches: count_u32(self.branches.len()),
            session_logs: count_u32(self.sessions.len()),
            session_log_bytes: self
                .sessions
                .iter()
                .fold(0u64, |sum, s| sum.saturating_add(s.bytes)),
        }
    }
}

/// What a pass did, as the agent's profile keeps its last one (see
/// [`Profile::housekeeping_path`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// When it ran, in Unix seconds.
    pub at: u64,
    /// What it removed.
    #[serde(default)]
    pub removed: Vec<Item>,
    /// The build trees of worktrees a task works in, past their cap: cleared before their
    /// next task.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deferred: Vec<Item>,
    /// What it couldn't remove or look at, and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
}

impl Record {
    /// The bytes it freed.
    pub fn freed(&self) -> u64 {
        self.removed.iter().map(|item| item.bytes).sum()
    }

    /// The last pass `path` records, if one ran.
    pub fn load(path: &Path) -> Result<Option<Self>> {
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .with_context(|| format!("reading {}", path.display())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn save(&self, path: &Path) -> Result<()> {
        crate::store::write_atomic_private(path, &serde_json::to_vec_pretty(self)?)
    }

    /// In words, for the agent's log and feed: "Housekeeping removed 2 model session logs and
    /// 1 task branch (1.4 GiB freed)".
    pub fn summary(&self) -> String {
        let mut text = format!("Housekeeping {}", self.cleanup().removed_text());
        text += &deferred_text(self.deferred.len());
        if !self.failed.is_empty() {
            text += &format!(
                "; {} couldn't be removed or looked at: {}",
                self.failed.len(),
                self.failed.join("; ")
            );
        }
        text
    }

    /// What it removed in numbers, as the agent tells its peers: no names.
    pub fn cleanup(&self) -> Cleanup {
        let mut cleanup = Cleanup {
            at: self.at,
            deferred: count_u32(self.deferred.len()),
            failed: count_u32(self.failed.len()),
            ..Cleanup::default()
        };
        for item in &self.removed {
            let removed = match item.kind {
                Kind::SessionLog => &mut cleanup.session_logs,
                Kind::Branch => &mut cleanup.task_branches,
                Kind::IdleCaches => &mut cleanup.idle_caches,
                Kind::BuildTree => &mut cleanup.build_trees,
            };
            removed.count = removed.count.saturating_add(1);
            removed.bytes = removed.bytes.saturating_add(item.bytes);
        }
        cleanup
    }
}

/// "; 1 build tree past its cap is cleared before its worktree's next task" for `deferred`
/// such trees, or nothing.
fn deferred_text(deferred: usize) -> String {
    match deferred {
        0 => String::new(),
        1 => "; 1 build tree past its cap is cleared before its worktree's next task".to_owned(),
        n => format!(
            "; {n} build trees past their cap are cleared before their worktrees' next task"
        ),
    }
}

/// How many of one kind a pass removed, and the bytes they took.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Removed {
    pub count: u32,
    pub bytes: u64,
}

/// A pass as an agent tells its peers (see [`Report`]): when it ran, and how many of each kind
/// it removed with the bytes they took. Numbers only: never paths, branch names or session ids.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cleanup {
    /// When it ran, in Unix seconds.
    pub at: u64,
    pub session_logs: Removed,
    /// None counted in bytes: a branch's commits may be its base's.
    pub task_branches: Removed,
    pub idle_caches: Removed,
    /// Build trees of worktrees whose caches passed their cap.
    pub build_trees: Removed,
    /// Build trees past their cap it left to clear before their worktrees' next task.
    pub deferred: u32,
    /// What it couldn't remove or look at.
    pub failed: u32,
}

impl Cleanup {
    /// The bytes it freed.
    pub fn freed(&self) -> u64 {
        [
            self.session_logs,
            self.task_branches,
            self.idle_caches,
            self.build_trees,
        ]
        .iter()
        .fold(0u64, |freed, removed| freed.saturating_add(removed.bytes))
    }

    /// What it removed, in words: "removed 2 model session logs and 1 task branch (1.4 GiB
    /// freed)", or "removed nothing".
    pub fn removed_text(&self) -> String {
        let kinds = [
            (self.session_logs, "model session log", "model session logs"),
            (self.task_branches, "task branch", "task branches"),
            (
                self.idle_caches,
                "idle worktree's build caches",
                "idle worktrees' build caches",
            ),
            (
                self.build_trees,
                "build tree past its cap",
                "build trees past their cap",
            ),
        ];
        let parts: Vec<String> = kinds
            .iter()
            .filter(|(removed, _, _)| removed.count > 0)
            .map(|(removed, one, many)| plural(removed.count.into(), one, many))
            .collect();
        if parts.is_empty() {
            "removed nothing".to_owned()
        } else {
            format!(
                "removed {} ({} freed)",
                words(&parts),
                size_text(self.freed())
            )
        }
    }

    /// In words, with what it left for later and how much it couldn't remove: "removed 1 task
    /// branch (0 B freed); 2 couldn't be removed or looked at".
    pub fn summary(&self) -> String {
        let mut text = self.removed_text();
        text += &deferred_text(self.deferred as usize);
        if self.failed > 0 {
            text += &format!("; {} couldn't be removed or looked at", self.failed);
        }
        text
    }
}

/// What an agent's work keeps on disk (#1614), as `proofkin worktrees` sums it and the agent
/// tells its peers (see [`Report`]). Numbers only: never paths, branch names or session ids.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Footprint {
    /// Its numbered worktrees, and the bytes in their checkouts, their build trees left out.
    pub worktrees: u32,
    pub worktree_bytes: u64,
    /// Bytes in their build caches: those kept for their next tasks, the build trees in the
    /// checkouts tasks work in, and those cleared and waiting for the next pass.
    pub build_cache_bytes: u64,
    /// Task branches in the folders it shares with worktrees.
    pub task_branches: u32,
    /// The model's session logs, and the bytes they take.
    pub session_logs: u32,
    pub session_log_bytes: u64,
}

impl Footprint {
    /// The bytes it takes on disk: its worktrees, their build caches and the model's session
    /// logs.
    pub fn bytes(&self) -> u64 {
        self.worktree_bytes
            .saturating_add(self.build_cache_bytes)
            .saturating_add(self.session_log_bytes)
    }

    /// In words: "7.1 GiB in all: worktrees 1.5 GiB, build caches 4.2 GiB, model session logs
    /// 1.4 GiB; 2 worktrees, 3 task branches, 12 model session logs".
    pub fn summary(&self) -> String {
        format!(
            "{} in all: worktrees {}, build caches {}, model session logs {}; {}, {}, {}",
            size_text(self.bytes()),
            size_text(self.worktree_bytes),
            size_text(self.build_cache_bytes),
            size_text(self.session_log_bytes),
            plural(self.worktrees.into(), "worktree", "worktrees"),
            plural(self.task_branches.into(), "task branch", "task branches"),
            plural(
                self.session_logs.into(),
                "model session log",
                "model session logs"
            ),
        )
    }
}

/// What an agent tells its peers of its housekeeping (#1614), in its load with its machine's
/// readings (none to a peer they're withheld from): its footprint, when it measured it, and its
/// last pass. Measured after each pass and every 10 minutes between them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Report {
    /// When it measured its footprint, in Unix seconds.
    pub at: u64,
    pub footprint: Footprint,
    /// Its last pass, if one ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_cleanup: Option<Cleanup>,
}

/// What one agent cleans, and by which limits.
#[derive(Debug, Clone)]
pub struct Housekeeping {
    pub policy: Policy,
    /// The Copilot home whose session logs it cleans (`<profile>/copilot`), if any.
    pub copilot_home: Option<PathBuf>,
    /// The agent's worktrees folder: a folder of numbered worktrees for each shared folder.
    pub worktrees: PathBuf,
    /// The folders shared with worktrees whose task branches it cleans.
    pub folders: Vec<Folder>,
    /// The agent's audit log, which says how each of its tasks ended.
    pub audit: Option<PathBuf>,
    /// What the agent's bosses said their runs still need of its task branches (see
    /// [`crate::branch_needs`]).
    pub branch_needs: Option<PathBuf>,
    /// Where it records its last pass.
    pub record: PathBuf,
}

impl Housekeeping {
    /// What `profile`'s agent cleans, with its worktrees in `worktrees`, by its owner's limits.
    pub fn of(profile: &Profile, worktrees: &Path) -> Result<Self> {
        let shares = profile.shares()?;
        let repos = crate::github::RepoStore::load(&profile.repos_path())?;
        let folders = shares
            .shares
            .iter()
            .filter(|share| share.worktrees)
            .map(|share| {
                let linked = repos.repos.iter().find(|repo| repo.name == share.name);
                Folder {
                    name: share.name.clone(),
                    repo: share.path.clone(),
                    base: linked.map_or_else(
                        || checked_out_branch(&share.path),
                        |repo| Some(repo.branch.clone()),
                    ),
                }
            })
            .collect();
        Ok(Self {
            policy: profile.config.housekeeping.policy(),
            copilot_home: Some(copilot_home(profile)),
            worktrees: worktrees.to_owned(),
            folders,
            audit: Some(profile.audit_path()),
            branch_needs: Some(profile.branch_needs_path()),
            record: profile.housekeeping_path(),
        })
    }

    /// What a pass at `now` removes, keeping what `in_use` names: what a dry run shows.
    pub fn plan(&self, in_use: &InUse, now: SystemTime) -> Plan {
        let mut plan = Plan::default();
        if let Some(home) = &self.copilot_home {
            self.plan_sessions(home, in_use, now, &mut plan);
        }
        self.plan_folders(in_use, now, &mut plan);
        self.plan_caches(now, &mut plan);
        plan
    }

    /// What a pass at `now` makes of each task branch, and why: [`Housekeeping::plan`] without
    /// the session logs and build caches.
    pub fn plan_task_branches(&self, in_use: &InUse, now: SystemTime) -> Plan {
        let mut plan = Plan::default();
        self.plan_folders(in_use, now, &mut plan);
        plan
    }

    fn plan_folders(&self, in_use: &InUse, now: SystemTime, plan: &mut Plan) {
        if self.folders.is_empty() {
            return;
        }
        let audit = self.audit.as_deref();
        let entries = audit.map_or(Ok(Vec::new()), |path| AuditLog::read(path, usize::MAX));
        let unread = entries.is_err();
        let entries = entries.unwrap_or_else(|error| {
            plan.notes.push(format!(
                "couldn't read the audit log, so no branch goes for how its task ended: \
                 {error:#}"
            ));
            Vec::new()
        });
        let needs = self.branch_needs.as_deref();
        let said = needs.map_or(Ok(Kept::default()), Kept::load);
        let mut said = said.unwrap_or_else(|error| {
            plan.notes.push(format!(
                "couldn't read what bosses said of their runs' branches, so no branch goes for \
                 that: {error:#}"
            ));
            Kept::default()
        });
        for (boss, word) in &in_use.said {
            said.hear(boss, word.clone());
        }
        let tasks = Tasks {
            entries,
            unread,
            said,
            superseded: &in_use.superseded,
        };
        let mut repos = HashSet::new();
        for folder in &self.folders {
            if let Err(error) = self.plan_branches(folder, in_use, &tasks, now, &mut repos, plan) {
                plan.notes.push(format!(
                    "couldn't look at the task branches of folder '{}': {error:#}",
                    folder.name
                ));
            }
        }
    }

    /// Runs a pass: removes what [`Housekeeping::plan`] lists, keeping what `in_use` names,
    /// logs each removal with its size, notes each branch it deleted in the audit log, and
    /// records the pass. What it couldn't remove stays, named in the record. Two passes never
    /// run at once: one waits for the other, in this process or another
    /// (`proofkin worktrees --clean` beside the agent's own).
    pub fn run(&self, in_use: &InUse) -> Record {
        self.run_hearing(in_use, in_use)
    }

    /// [`Housekeeping::run`] in the agent that hears the bosses: a branch that goes by its
    /// boss's word stays when `hearing` has a newer one by the time it would be deleted, or, for
    /// a superseded run, no longer has that boss connected and saying so.
    pub(crate) fn run_hearing(&self, in_use: &InUse, hearing: &dyn Hearing) -> Record {
        let _pass = PassLock::take(&self.record)
            .inspect_err(|error| eprintln!("housekeeping: {error:#}"))
            .ok();
        let now = SystemTime::now();
        let plan = self.plan(in_use, now);
        let mut record = Record {
            at: unix_secs(now),
            ..Record::default()
        };
        for planned in plan.items {
            let item = planned.item.clone();
            match remove(&planned.target, hearing) {
                Ok(Done::Removed) => {
                    eprintln!(
                        "housekeeping: removed {} ({}): {}",
                        item.describe(),
                        size_text(item.bytes),
                        item.why
                    );
                    if let (Target::Branch { branch, folder, .. }, Some(audit)) =
                        (&planned.target, &self.audit)
                    {
                        AuditLog::new(audit.clone()).record_branch_removed(BranchRemovedRecord {
                            ts_ms: 0,
                            branch_removed: branch.clone(),
                            folder: folder.clone(),
                            why: item.why.clone(),
                        });
                    }
                    record.removed.push(item);
                }
                Ok(Done::Deferred) => {
                    eprintln!(
                        "housekeeping: {} ({}) is cleared before its worktree's next task: {}",
                        item.describe(),
                        size_text(item.bytes),
                        item.why
                    );
                    record.deferred.push(item);
                }
                Ok(Done::Kept) => {}
                Err(error) => {
                    let text = format!("couldn't remove {}: {error:#}", item.describe());
                    eprintln!("housekeeping: {text}");
                    record.failed.push(text);
                }
            }
        }
        for note in plan.notes {
            eprintln!("housekeeping: {note}");
            record.failed.push(note);
        }
        if let Err(error) = record.save(&self.record) {
            eprintln!("housekeeping: couldn't record the pass: {error:#}");
        }
        record
    }

    /// What the agent's work keeps on disk now, item by item (what `proofkin worktrees` lists):
    /// its worktrees with their build caches, its folders' task branches and the model's
    /// session logs, and what couldn't be looked at.
    pub fn inventory(&self) -> Inventory {
        let mut inventory = Inventory::default();
        let mut trash = BTreeSet::new();
        for worktree in crate::worktree::numbered_worktrees(&self.worktrees) {
            if let Some(caches) = worktree.caches.parent() {
                trash.insert(caches.join(crate::worktree::TRASH_DIR));
            }
            let (checkout_bytes, cache_bytes) = slot_bytes(&worktree);
            inventory.worktrees.push(MeasuredWorktree {
                worktree,
                checkout_bytes,
                cache_bytes,
            });
        }
        inventory.trash = trash
            .iter()
            .fold(0u64, |bytes, dir| bytes.saturating_add(folder_size(dir)));
        let mut repos = HashSet::new();
        for folder in &self.folders {
            match self.task_branches(folder, &mut repos) {
                Ok(branches) => inventory.branches.extend(branches),
                Err(error) => inventory.notes.push(format!(
                    "couldn't look at the task branches of folder '{}': {error:#}",
                    folder.name
                )),
            }
        }
        if let Some(home) = &self.copilot_home {
            let dir = home.join(SESSION_STATE);
            match fs::read_dir(&dir) {
                Ok(entries) => {
                    for entry in entries.flatten() {
                        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                            continue;
                        }
                        let Ok(id) = entry.file_name().into_string() else {
                            continue;
                        };
                        let (bytes, written) = measure(&entry.path());
                        inventory.sessions.push(SessionLog {
                            live: is_live(home, &id),
                            id,
                            bytes,
                            written,
                        });
                    }
                    inventory
                        .sessions
                        .sort_by(|a, b| a.written.cmp(&b.written).then_with(|| a.id.cmp(&b.id)));
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => inventory.notes.push(format!(
                    "couldn't list the model session logs in {}: {error}",
                    dir.display()
                )),
            }
        }
        inventory
    }

    /// What the agent tells its peers now: its footprint, measured now, and its last pass.
    pub fn report(&self) -> Report {
        let last_cleanup = match Record::load(&self.record) {
            Ok(record) => record.map(|record| record.cleanup()),
            Err(error) => {
                eprintln!("housekeeping: {error:#}");
                None
            }
        };
        Report {
            at: unix_secs(SystemTime::now()),
            footprint: self.inventory().footprint(),
            last_cleanup,
        }
    }

    fn plan_sessions(&self, home: &Path, in_use: &InUse, now: SystemTime, plan: &mut Plan) {
        let dir = home.join(SESSION_STATE);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return,
            Err(error) => {
                plan.notes.push(format!(
                    "couldn't list the model session logs in {}: {error}",
                    dir.display()
                ));
                return;
            }
        };
        let mut sessions: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
            .collect();
        sessions.sort();
        let keep = self.policy.sessions;
        for (id, path) in sessions {
            if in_use.sessions.contains(&id) || is_live(home, &id) {
                continue;
            }
            let (bytes, written) = measure(&path);
            let Some(age) = written.and_then(|at| now.duration_since(at).ok()) else {
                continue;
            };
            if age <= keep {
                continue;
            }
            plan.items.push(Planned {
                item: Item {
                    kind: Kind::SessionLog,
                    name: id.clone(),
                    bytes,
                    why: format!(
                        "last written {} ago; session logs are kept {}",
                        ago(age),
                        in_days(keep)
                    ),
                },
                target: Target::Session {
                    home: home.to_owned(),
                    id,
                    path,
                },
            });
        }
    }

    /// The hooks folder git runs with for `folder`'s repository: an empty one, so none of the
    /// repository's hooks runs.
    fn hooks(&self, folder: &Folder) -> PathBuf {
        self.worktrees.join(&folder.name).join(".no-hooks")
    }

    /// `folder`'s task branches (`p2p/...`), with whether a worktree has each checked out; none
    /// when a folder of the same repository was looked at already (`repos` has its git folder).
    fn task_branches(
        &self,
        folder: &Folder,
        repos: &mut HashSet<PathBuf>,
    ) -> Result<Vec<TaskBranch>> {
        let hooks = self.hooks(folder);
        let git = |args: &[&str]| crate::worktree::git_blocking(&folder.repo, &hooks, args);
        // A repository shared as more than one folder has its branches looked at once.
        let common = git(&["rev-parse", "--git-common-dir"])?;
        let common = folder.repo.join(common.trim());
        let common = common
            .canonicalize()
            .with_context(|| format!("resolving {}", common.display()))?;
        if !repos.insert(common) {
            return Ok(Vec::new());
        }
        let listing = git(&[
            "for-each-ref",
            "--format=%(refname:strip=2)%00%(objectname)%00%(committerdate:unix)%00%(subject)",
            "refs/heads/p2p/",
        ])?;
        let listed: Vec<Vec<&str>> = listing
            .lines()
            .map(|line| line.split('\0').collect::<Vec<_>>())
            .filter(|fields| fields.len() == 4)
            .collect();
        if listed.is_empty() {
            return Ok(Vec::new());
        }
        let checked_out: HashSet<String> = git(&["worktree", "list", "--porcelain"])?
            .lines()
            .filter_map(|line| line.strip_prefix("branch refs/heads/"))
            .map(str::to_owned)
            .collect();
        Ok(listed
            .into_iter()
            .filter_map(|fields| {
                let [name, commit, time, subject] = fields[..] else {
                    return None;
                };
                Some(TaskBranch {
                    folder: folder.name.clone(),
                    name: name.to_owned(),
                    commit: commit.to_owned(),
                    committed: UNIX_EPOCH + Duration::from_secs(time.parse().unwrap_or(0)),
                    unfinished: subject.ends_with(crate::worktree::UNFINISHED),
                    checked_out: checked_out.contains(name),
                })
            })
            .collect())
    }

    fn plan_branches(
        &self,
        folder: &Folder,
        in_use: &InUse,
        tasks: &Tasks,
        now: SystemTime,
        repos: &mut HashSet<PathBuf>,
        plan: &mut Plan,
    ) -> Result<()> {
        let branches = self.task_branches(folder, repos)?;
        if branches.is_empty() {
            return Ok(());
        }
        let hooks = self.hooks(folder);
        let git = |args: &[&str]| crate::worktree::git_blocking(&folder.repo, &hooks, args);
        let pushed: HashSet<String> = git(&[
            "for-each-ref",
            "--format=%(refname:strip=3)",
            "refs/remotes/origin/p2p/",
        ])?
        .lines()
        .map(str::to_owned)
        .collect();
        let base = folder
            .base
            .as_deref()
            .filter(|base| crate::worktree::branch_name_ok(base));
        let mut merged = HashSet::new();
        if let Some(base) = base {
            for reference in [
                format!("refs/remotes/origin/{base}"),
                format!("refs/heads/{base}"),
            ] {
                if git(&["rev-parse", "--verify", "--quiet", &reference]).is_err() {
                    continue;
                }
                let on_base = format!("--merged={reference}");
                let listing = git(&[
                    "for-each-ref",
                    &on_base,
                    "--format=%(refname:strip=2)",
                    "refs/heads/p2p/",
                ])?;
                merged.extend(listing.lines().map(str::to_owned));
            }
        }
        for branch in branches {
            let name = branch.name.as_str();
            let facts = Facts {
                checked_out: branch.checked_out,
                used: in_use.branches.get(name).map(String::as_str),
                merged_into: base.filter(|_| merged.contains(name)),
                pushed: pushed.contains(name),
                unfinished: branch.unfinished,
                committed: branch.committed,
                ending: tasks.ending(&folder.name, name),
                unread: tasks.unread,
            };
            let (goes, why) = match facts.verdict(self.policy.branches, now) {
                Verdict::Keep(why) => (false, why),
                Verdict::Delete(why) => (true, why),
            };
            let item = Item {
                kind: Kind::Branch,
                name: format!("{}: {name}", folder.name),
                bytes: 0,
                why,
            };
            if !goes {
                plan.kept.push(item);
                continue;
            }
            let said = facts.goes_by().zip(self.branch_needs.clone());
            let said = said.map(|((boss, word), kept_at)| {
                Box::new(Said {
                    kept_at,
                    boss: boss.to_owned(),
                    word: word.clone(),
                })
            });
            plan.items.push(Planned {
                item,
                target: Target::Branch {
                    folder: folder.name.clone(),
                    repo: folder.repo.clone(),
                    hooks: hooks.clone(),
                    branch: branch.name,
                    commit: branch.commit,
                    said,
                },
            });
        }
        Ok(())
    }

    fn plan_caches(&self, now: SystemTime, plan: &mut Plan) {
        let cap = self.policy.cache_cap;
        // Each peer's caches folder, with the name its slots go by (`app/boss`), for its trash.
        let mut peers: BTreeMap<PathBuf, String> = BTreeMap::new();
        for slot in crate::worktree::numbered_worktrees(&self.worktrees) {
            if let (Some(caches), Some((peer, _))) =
                (slot.caches.parent(), slot.name.rsplit_once('/'))
            {
                peers
                    .entry(caches.to_owned())
                    .or_insert_with(|| peer.to_owned());
            }
            let busy = slot.try_lock().is_none();
            if !busy
                && let Some(unused) = slot
                    .used
                    .and_then(|at| now.duration_since(at).ok())
                    .filter(|unused| *unused >= self.policy.idle_caches)
                && has_entries(&slot.caches)
            {
                plan.items.push(Planned {
                    item: Item {
                        kind: Kind::IdleCaches,
                        name: slot.name.clone(),
                        bytes: folder_size(&slot.caches),
                        why: format!(
                            "no task used it for {}; idle worktrees keep their build caches {}",
                            ago(unused),
                            in_hours(self.policy.idle_caches)
                        ),
                    },
                    target: Target::Caches(slot),
                });
                continue;
            }
            let trees = slot.build_trees(busy);
            let total: u64 = trees.iter().map(|(_, bytes)| bytes).sum();
            let mut left = total;
            for (tree, bytes) in trees {
                if left <= cap {
                    break;
                }
                left = left.saturating_sub(bytes);
                let when = if busy {
                    "a task works in it, so it is cleared before the worktree's next task"
                } else {
                    "the largest goes first"
                };
                plan.items.push(Planned {
                    item: Item {
                        kind: Kind::BuildTree,
                        name: format!("{}: {tree}/", slot.name),
                        bytes,
                        why: format!(
                            "the worktree's build caches take {}, over their cap of {}: {when}",
                            size_text(total),
                            size_text(cap)
                        ),
                    },
                    target: Target::Tree {
                        slot: slot.clone(),
                        tree,
                    },
                });
            }
        }
        for (caches, peer) in peers {
            let Ok(entries) = fs::read_dir(caches.join(crate::worktree::TRASH_DIR)) else {
                continue;
            };
            for entry in entries.flatten() {
                let file = entry.file_name().to_string_lossy().into_owned();
                let name = match trash_name(&file) {
                    Some((number, tree)) => format!("{peer}/{number}: {tree}/"),
                    None => format!("{peer}: {file}"),
                };
                let path = entry.path();
                plan.items.push(Planned {
                    item: Item {
                        kind: Kind::BuildTree,
                        name,
                        bytes: folder_size(&path),
                        why: "its worktree's build caches were over their cap: it was cleared \
                              before the worktree's next task"
                            .to_owned(),
                    },
                    target: Target::Trash(path),
                });
            }
        }
    }
}

/// What removing one planned thing came to.
enum Done {
    Removed,
    /// The slot's build tree is cleared before its next task: a task works in it.
    Deferred,
    /// Something uses it since the plan.
    Kept,
}

fn remove(target: &Target, hearing: &dyn Hearing) -> Result<Done> {
    match target {
        Target::Session { home, id, path } => {
            if is_live(home, id) {
                return Ok(Done::Kept);
            }
            fs::remove_dir_all(path).with_context(|| format!("removing {}", path.display()))?;
            let _ = fs::remove_file(live_marker(home, id));
        }
        Target::Branch {
            repo,
            hooks,
            branch,
            commit,
            said,
            ..
        } => {
            // Held until the branch is gone, so no other word is kept meanwhile.
            let mut _keeping = None;
            if let Some(said) = said {
                _keeping = Some(crate::store::FileLock::acquire(&said.kept_at)?);
                if !said.stands(hearing)? {
                    return Ok(Done::Kept);
                }
            }
            // Only while it is where the plan saw it: a task's push since keeps it.
            let reference = format!("refs/heads/{branch}");
            crate::worktree::git_blocking(repo, hooks, &["update-ref", "-d", &reference, commit])?;
        }
        Target::Caches(slot) => {
            // Holding its lock keeps a task from taking it while its caches go.
            let Some(_lock) = slot.try_lock() else {
                return Ok(Done::Kept);
            };
            if slot.last_used() != slot.used {
                return Ok(Done::Kept);
            }
            fs::remove_dir_all(&slot.caches)
                .with_context(|| format!("removing {}", slot.caches.display()))?;
            slot.forget_clearing();
        }
        Target::Tree { slot, tree } => {
            let Some(_lock) = slot.try_lock() else {
                slot.clear_before_next_task(tree)?;
                return Ok(Done::Deferred);
            };
            let path = slot.caches.join(tree);
            // Gone since the plan: nothing to remove, nor to say it freed.
            if !path.is_dir() {
                return Ok(Done::Kept);
            }
            fs::remove_dir_all(&path).with_context(|| format!("removing {}", path.display()))?;
        }
        Target::Trash(path) => {
            fs::remove_dir_all(path).with_context(|| format!("removing {}", path.display()))?;
        }
    }
    Ok(Done::Removed)
}

/// What a pass makes of a task branch.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    Keep(String),
    Delete(String),
}

/// What a pass knows of a task branch.
#[derive(Debug, Clone)]
struct Facts<'a> {
    /// A worktree has it checked out: a task works on it.
    checked_out: bool,
    /// What of the agent's running or resumable work uses it.
    used: Option<&'a str>,
    /// The folder's base branch, when its commit is on it.
    merged_into: Option<&'a str>,
    /// It is on the repository (as the clone last saw it): a pull request may be open from it.
    pushed: bool,
    /// Its commit holds a task's unfinished work (see [`crate::worktree::Worktree::keep_unfinished`]).
    unfinished: bool,
    /// When its commit was made.
    committed: SystemTime,
    /// How the task that made it ended, if the audit log says.
    ending: Option<Ending<'a>>,
    /// The audit log couldn't be read.
    unread: bool,
}

impl Facts<'_> {
    /// The boss, by endpoint id, and its word that decide whether the branch goes, when no
    /// other fact does.
    fn goes_by(&self) -> Option<(&str, &BranchNeed)> {
        let ending = self.ending.filter(Ending::left_work)?;
        let word = ending.said.filter(|_| self.merged_into.is_none())?;
        Some((ending.boss, word))
    }

    /// Whether the branch goes at `now`, with `keep` the branches' retention, and why.
    fn verdict(&self, keep: Duration, now: SystemTime) -> Verdict {
        let age = |at: SystemTime| now.duration_since(at).unwrap_or_default();
        if self.checked_out {
            return Verdict::Keep("a running task works on it".to_owned());
        }
        if let Some(used) = self.used {
            return Verdict::Keep(used.to_owned());
        }
        if self.unfinished && age(self.committed) < keep {
            return Verdict::Keep(format!(
                "it holds unfinished work from {} ago, kept {}",
                ago(age(self.committed)),
                in_days(keep)
            ));
        }
        if let Some(base) = self.merged_into {
            return Verdict::Delete(format!("its commit is on {base}"));
        }
        if self.pushed {
            return Verdict::Keep(
                "it is on the repository: an open pull request may use it".to_owned(),
            );
        }
        match self.ending {
            Some(ending) if ending.left_work() => said_verdict(&ending, keep, now),
            Some(ending) if age(ending.at) >= keep => Verdict::Delete(format!(
                "its task {} {} ago; such branches are kept {}",
                ending.words(),
                ago(age(ending.at)),
                in_days(keep)
            )),
            Some(ending) => Verdict::Keep(format!(
                "its task {} {} ago, kept {}",
                ending.words(),
                ago(age(ending.at)),
                in_days(keep)
            )),
            None if self.unread => Verdict::Keep(
                "the audit log can't be read, so nothing says how its task ended".to_owned(),
            ),
            None if self.unfinished => Verdict::Delete(format!(
                "it holds unfinished work from {} ago; such branches are kept {}",
                ago(age(self.committed)),
                in_days(keep)
            )),
            None => Verdict::Keep("nothing says its work is no longer needed".to_owned()),
        }
    }
}

/// Whether the branch of a task that ended as `ending`, done or cut short, goes at `now`, by
/// what its boss said of it: once its run no longer needs it, `keep` after the merge or the
/// supersession that says so, or after a task cut short ended. A superseded run may be resumed,
/// so that word counts only while its boss is connected and has said it again since it connected.
fn said_verdict(ending: &Ending<'_>, keep: Duration, now: SystemTime) -> Verdict {
    let Some(BranchNeed { run, need, .. }) = ending.said else {
        return Verdict::Keep(
            if ending.outcome == Outcome::Done {
                "its task's work is done and not merged, and its boss hasn't said its run no \
                 longer needs it"
            } else {
                "its step's timeout stopped it, and its boss hasn't said its run no longer needs \
                 its unfinished work"
            }
            .to_owned(),
        );
    };
    let released = |why: String| {
        let age = now.duration_since(ending.at).unwrap_or_default();
        let (since, limit) = (ago(age), in_days(keep));
        let ended = format!("{why}, and its task ended {since} ago");
        if age < keep {
            Verdict::Keep(format!("{ended}, kept {limit}"))
        } else {
            Verdict::Delete(format!("{ended}; such branches are kept {limit}"))
        }
    };
    let (landed, at) = match need {
        Need::StepPassed => return released(format!("its step passed since in run {run}")),
        Need::Replaced => {
            return released("a later attempt's unfinished work replaced it".to_owned());
        }
        Need::NotResumable => return released(format!("run {run} can't be resumed any more")),
        Need::Merged { pulls } => {
            let numbers: Vec<String> = pulls.iter().map(|p| format!("#{}", p.number)).collect();
            let s = if pulls.len() == 1 { "" } else { "s" };
            (
                format!("its plan's pull request{s} {} merged", words(&numbers)),
                pulls.iter().map(|p| p.at).max().unwrap_or_default(),
            )
        }
        Need::Superseded { run: later, at } => (
            format!("its plan's run {run} was superseded by run {later}"),
            *at,
        ),
        Need::Going => return Verdict::Keep(format!("run {run} hasn't ended")),
        Need::MayResume {
            stopped,
            patch_not_kept,
            strict,
        } => {
            let ended = if *stopped { "stopped" } else { "failed" };
            let mut why = format!("run {run} {ended} and may be resumed");
            if *patch_not_kept {
                why += ", and it didn't keep this step's patch";
            }
            if *strict {
                why += ", and only this worker may ship this step (pin=strict)";
            }
            return Verdict::Keep(why);
        }
        Need::NotMerged => {
            return Verdict::Keep(format!("run {run} ended without its work merged"));
        }
        Need::Unknown => {
            return Verdict::Keep(format!(
                "its boss says run {run} needs it, for a reason only a newer release knows"
            ));
        }
    };
    if at == 0 {
        return Verdict::Keep(format!("{landed}, and its boss doesn't know when"));
    }
    let landed_at = UNIX_EPOCH.checked_add(Duration::from_secs(at));
    let age = landed_at
        .and_then(|at| now.duration_since(at).ok())
        .unwrap_or_default();
    let (since, limit) = (ago(age), in_days(keep));
    if age < keep {
        Verdict::Keep(format!("{landed} {since} ago, kept {limit}"))
    } else if matches!(need, Need::Superseded { .. }) && !ending.said_again {
        Verdict::Keep(format!(
            "{landed} {since} ago, and stays until its boss connects and says so again"
        ))
    } else {
        Verdict::Delete(format!(
            "{landed} {since} ago; such branches are kept {limit}"
        ))
    }
}

/// How the task that made a branch ended, as the agent's audit log says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ending<'a> {
    outcome: Outcome,
    at: SystemTime,
    /// A later task did the same plan step again.
    superseded: bool,
    /// It was a plan step of a run, and no later task finished that step in that run.
    step_left: bool,
    /// Its boss stopped it as its step reached its timeout.
    timed_out: bool,
    /// Its boss, by endpoint id.
    boss: &'a str,
    /// What its boss last said its runs need of the branch.
    said: Option<&'a BranchNeed>,
    /// Its boss, connected now, said on this connection that its run was superseded.
    said_again: bool,
}

impl Ending<'_> {
    /// Whether the task left work its plan's run may still use, so its boss's word decides. Of
    /// the stopped ones, that is a step its timeout cut short: a resume may go on from it, which
    /// only its boss knows (#4837).
    fn left_work(&self) -> bool {
        self.said.is_some_and(BranchNeed::of_cut_work)
            || match self.outcome {
                Outcome::Done => !self.superseded,
                Outcome::Cancelled => self.step_left && self.timed_out,
                Outcome::Failed | Outcome::Refused => false,
            }
    }

    /// What became of the task, in words: "failed", "was stopped".
    fn words(&self) -> &'static str {
        if self.superseded {
            return "was done again by a later task";
        }
        match self.outcome {
            Outcome::Done => "is done",
            Outcome::Failed => "failed",
            Outcome::Cancelled => "was stopped",
            Outcome::Refused => "was refused",
        }
    }
}

/// The tasks of the agent's audit log, to tell how the task that made a branch ended, and what
/// their bosses said of their branches.
struct Tasks<'a> {
    entries: Vec<AuditEntry>,
    /// The audit log couldn't be read, so how a task ended isn't known.
    unread: bool,
    said: Kept,
    /// See [`InUse::superseded`].
    superseded: &'a BTreeMap<String, BTreeSet<u64>>,
}

impl Tasks<'_> {
    /// How the task that made branch `branch` in folder `folder` ended, if the log says: the
    /// task its name gives (`p2p/<requester>/<task>-<time>`), from that requester, in that
    /// folder, that ran when the branch was made. It was superseded when the same requester
    /// had this agent do the same plan step again later.
    fn ending(&self, folder: &str, branch: &str) -> Option<Ending<'_>> {
        let (peer, task, made) = task_of(branch)?;
        let entry = self
            .entries
            .iter()
            .filter(|entry| {
                entry.task_id == task
                    && entry.share == folder
                    && crate::worktree::branch_part(&entry.peer) == peer
                    && entry.ts_ms / 1000 <= made + 1
                    && made <= (entry.ts_ms + entry.duration_ms) / 1000 + 1
            })
            .max_by_key(|entry| entry.ts_ms)?;
        // Only a step of a run names one step: "step fix" alone may be any plan's.
        let step = entry.origin.as_deref().and_then(step_of);
        let later = || {
            self.entries.iter().filter(|later| {
                step.is_some()
                    && later.peer == entry.peer
                    && later.origin == entry.origin
                    && later.ts_ms > entry.ts_ms
            })
        };
        let superseded = later().any(|later| later.outcome != Outcome::Refused);
        let step_left = step.is_some() && !later().any(|later| later.outcome == Outcome::Done);
        // A word on another task of the same id, should the boss's ids have started again, says
        // nothing of this one: the end it names must be within this task's time.
        let ran = entry.ts_ms / 1000..=(entry.ts_ms + entry.duration_ms) / 1000 + 1;
        let said = self
            .said
            .of(&entry.peer_id, entry.task_id)
            .filter(|word| ran.contains(&word.ended))
            .or_else(|| self.of_cut_work(entry))
            .or_else(|| {
                // An attempt the boss gave more time to has no word of its own: what frees a
                // later attempt's branch frees its too.
                later()
                    .filter(|_| entry.outcome == Outcome::Cancelled)
                    .filter(|later| later.peer_id == entry.peer_id)
                    .filter_map(|later| self.of_cut_work(later))
                    .find(|word| !word.needed())
            });
        Some(Ending {
            outcome: entry.outcome,
            at: UNIX_EPOCH + Duration::from_millis(entry.ts_ms + entry.duration_ms),
            superseded,
            step_left,
            timed_out: entry.timed_out,
            boss: &entry.peer_id,
            said,
            said_again: self
                .superseded
                .get(&entry.peer_id)
                .is_some_and(|tasks| tasks.contains(&entry.task_id)),
        })
    }

    /// What the boss of `entry`'s task said of it as one a timeout cut short. That word names no
    /// end, so it must be on the same step, and may free the branch only when that boss gave no
    /// other task this id.
    fn of_cut_work(&self, entry: &AuditEntry) -> Option<&BranchNeed> {
        let step = entry.origin.as_deref().and_then(step_of)?;
        let word = self.said.of(&entry.peer_id, entry.task_id)?;
        let only = || {
            let same = |other: &&AuditEntry| {
                other.peer_id == entry.peer_id && other.task_id == entry.task_id
            };
            self.entries.iter().filter(same).count() == 1
        };
        (word.of_cut_work() && word.step == step && (word.needed() || only())).then_some(word)
    }
}

/// The plan step an audited task's origin names, if it is one of a run ("step fix of run r1").
fn step_of(origin: &str) -> Option<&str> {
    let (step, _run) = origin.strip_prefix("step ")?.split_once(" of run ")?;
    Some(step)
}

/// The requester, task id and start (Unix seconds) a task branch's name gives:
/// `p2p/<requester>/<task>-<time>`, with `-<n>` after when an earlier task had the name. A
/// branch that keeps what couldn't go on the task's own has that one's name with `-left` after
/// (see [`crate::worktree::LEFT`]), and `-<n>` again when that is taken.
fn task_of(branch: &str) -> Option<(&str, u64, u64)> {
    let (peer, rest) = branch.strip_prefix("p2p/")?.split_once('/')?;
    let numbered = |n: &str| {
        n.strip_prefix('-')
            .is_some_and(|n| n.parse::<u32>().is_ok())
    };
    let rest = match rest.split_once(crate::worktree::LEFT) {
        Some((task, n)) if n.is_empty() || numbered(n) => task,
        Some(_) => return None,
        None => rest,
    };
    let mut parts = rest.split('-');
    let task = parts.next()?.parse().ok()?;
    let made = parts.next()?.parse().ok()?;
    match (parts.next(), parts.next()) {
        (None, _) => {}
        (Some(n), None) if n.parse::<u32>().is_ok() => {}
        _ => return None,
    }
    Some((peer, task, made))
}

/// The slot number and build tree a trash entry's name gives: `<n>-<tree>-<time>`.
fn trash_name(name: &str) -> Option<(&str, &str)> {
    let (number, rest) = name.split_once('-')?;
    let (tree, _) = rest.rsplit_once('-')?;
    Some((number, tree))
}

/// The branch the checkout at `dir` is on, if it is on one.
fn checked_out_branch(dir: &Path) -> Option<String> {
    let hooks = dir.join(".no-hooks");
    let branch =
        crate::worktree::git_blocking(dir, &hooks, &["symbolic-ref", "-q", "--short", "HEAD"])
            .ok()?;
    Some(branch.trim().to_owned()).filter(|branch| !branch.is_empty())
}

/// The bytes in the files under `dir`, and when the newest was last written (the folder itself
/// when it has none), in one walk that doesn't follow links.
fn measure(dir: &Path) -> (u64, Option<SystemTime>) {
    let mut bytes = 0u64;
    let mut newest: Option<SystemTime> = None;
    let mut folders = vec![dir.to_owned()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            // A directory entry's metadata is the link's own, so links aren't followed.
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                folders.push(entry.path());
                continue;
            }
            if meta.is_file() {
                bytes = bytes.saturating_add(meta.len());
            }
            if let Ok(written) = meta.modified() {
                newest = newest.max(Some(written));
            }
        }
    }
    let written = newest.or_else(|| fs::metadata(dir).and_then(|meta| meta.modified()).ok());
    (bytes, written)
}

/// Bytes in worktree `slot`'s checkout, its build trees left out, and in its build caches:
/// those it keeps for its next task, and the build trees in its checkout while a task works in
/// it.
fn slot_bytes(slot: &NumberedWorktree) -> (u64, u64) {
    let mut checkout = 0u64;
    let mut caches = folder_size(&slot.caches);
    for entry in fs::read_dir(&slot.checkout).into_iter().flatten().flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            let bytes = folder_size(&entry.path());
            let name = entry.file_name();
            if name.to_str().is_some_and(crate::worktree::is_build_tree) {
                caches = caches.saturating_add(bytes);
            } else {
                checkout = checkout.saturating_add(bytes);
            }
        } else if meta.is_file() {
            checkout = checkout.saturating_add(meta.len());
        }
    }
    (checkout, caches)
}

/// Held while a pass runs: another pass, in this process or another, waits for it.
struct PassLock(File);

impl PassLock {
    /// Waits for the lock of the passes recorded at `record`.
    fn take(record: &Path) -> Result<Self> {
        let path = record.with_extension("lock");
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        file.lock()
            .with_context(|| format!("locking {}", path.display()))?;
        Ok(Self(file))
    }
}

impl Drop for PassLock {
    fn drop(&mut self) {
        // Unlocked before it closes: a child process started meanwhile may hold a copy.
        let _ = self.0.unlock();
    }
}

fn has_entries(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
}

fn unix_secs(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn days(n: u32) -> Duration {
    Duration::from_secs(u64::from(n) * DAY)
}

fn hours(n: u32) -> Duration {
    Duration::from_secs(u64::from(n) * HOUR)
}

fn count(n: u64, unit: &str) -> String {
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

/// `n` of a thing, in words: "1 task branch", "3 task branches".
fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// `n` as a report counts it.
fn count_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn in_days(time: Duration) -> String {
    count(time.as_secs() / DAY, "day")
}

fn in_hours(time: Duration) -> String {
    count(time.as_secs() / HOUR, "hour")
}

/// How long ago, in the unit that fits: "8 days", "5 hours", "12 minutes".
fn ago(time: Duration) -> String {
    let secs = time.as_secs();
    if secs >= 2 * DAY {
        count(secs / DAY, "day")
    } else if secs >= 2 * HOUR {
        count(secs / HOUR, "hour")
    } else {
        count(secs / 60, "minute")
    }
}

/// `parts` in a sentence: "a", "a and b", "a, b and c".
fn words(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// `bytes` in the largest unit it is at least one of, to a tenth, rounded down: "512 B",
/// "1.5 KiB", "40 GiB".
pub fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut unit = 0;
    let mut scale: u128 = 1024;
    while unit + 1 < UNITS.len() && u128::from(bytes) >= scale * 1024 {
        unit += 1;
        scale *= 1024;
    }
    let tenths = u128::from(bytes) * 10 / scale;
    match tenths % 10 {
        0 => format!("{} {}", tenths / 10, UNITS[unit]),
        tenth => format!("{}.{tenth} {}", tenths / 10, UNITS[unit]),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::branch_needs::MergedPull;
    use crate::worktree::Worktree;

    const NOW_SLACK: Duration = Duration::from_secs(60);
    const NO_WORD: &str = "its task's work is done and not merged, and its boss hasn't said its \
                           run no longer needs it";

    fn write(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![b'x'; bytes]).unwrap();
    }

    fn written_at(path: &Path, at: SystemTime) {
        OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    fn ago_days(now: SystemTime, days: u64) -> SystemTime {
        now - Duration::from_secs(days * DAY)
    }

    pub(crate) fn keeper(home: &Path) -> Housekeeping {
        Housekeeping {
            policy: Policy::default(),
            copilot_home: None,
            worktrees: home.join("worktrees"),
            folders: Vec::new(),
            audit: None,
            branch_needs: None,
            record: home.join("housekeeping.json"),
        }
    }

    fn names(plan: &Plan) -> Vec<String> {
        plan.items().map(|item| item.name.clone()).collect()
    }

    #[test]
    fn session_logs_older_than_the_retention_go_and_newer_ones_and_a_running_tasks_stay() {
        let home = tempfile::tempdir().unwrap();
        let copilot = home.path().join("copilot");
        let now = SystemTime::now();
        for (id, days) in [("old", 8), ("new", 6), ("running", 30), ("resumable", 30)] {
            let events = copilot.join(SESSION_STATE).join(id).join("events.jsonl");
            write(&events, 2048);
            written_at(&events, ago_days(now, days));
        }
        let keeper = Housekeeping {
            copilot_home: Some(copilot.clone()),
            ..keeper(home.path())
        };
        // A running task's session is marked as running, whatever its age; a task whose result
        // waits for its requester keeps its sessions through the agent.
        let running = LiveSession::hold(&copilot, "running").unwrap();
        let in_use = InUse {
            sessions: BTreeSet::from(["resumable".to_owned()]),
            ..InUse::default()
        };

        let plan = keeper.plan(&in_use, now);
        assert_eq!(names(&plan), ["old"]);
        assert_eq!(
            plan.items[0].item.why,
            "last written 8 days ago; session logs are kept 7 days"
        );
        let record = keeper.run(&in_use);
        assert_eq!(record.removed.len(), 1);
        assert_eq!(
            (record.removed[0].kind, record.removed[0].bytes),
            (Kind::SessionLog, 2048)
        );
        let left = |id: &str| copilot.join(SESSION_STATE).join(id).exists();
        assert!(!left("old"));
        assert!(left("new") && left("running") && left("resumable"));
        assert_eq!(
            Record::load(&keeper.record).unwrap().as_ref(),
            Some(&record),
            "the pass is recorded with what it removed"
        );
        assert!(record.at.abs_diff(unix_secs(now)) <= NOW_SLACK.as_secs());

        // Once its task ends, the old session goes too.
        drop(running);
        assert_eq!(names(&keeper.plan(&in_use, now)), ["running"]);
        let shorter = Limits {
            session_days: Some(5),
            ..Limits::default()
        };
        let keeper = Housekeeping {
            policy: shorter.policy(),
            ..keeper
        };
        assert_eq!(names(&keeper.plan(&in_use, now)), ["new", "running"]);
    }

    /// A task branch made as a task makes it (`p2p/boss/<task>-<time>`, from the base), with a
    /// commit of its own whose subject is `subject`; its commit.
    pub(crate) fn task_branch(repo: &Path, name: &str, subject: &str) -> String {
        let hooks = repo.join("hooks");
        let git = |args: &[&str]| crate::worktree::git_blocking(repo, &hooks, args).unwrap();
        let tree = git(&["rev-parse", "HEAD^{tree}"]);
        let commit = git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit-tree",
            tree.trim(),
            "-p",
            "HEAD",
            "-m",
            subject,
        ]);
        let commit = commit.trim().to_owned();
        git(&["update-ref", &format!("refs/heads/{name}"), &commit]);
        commit
    }

    /// Records in `audit` that task `task` from boss, made at `made`, ended with `outcome` a
    /// minute later, from `origin` ("step draft of run 20261201-1") if one is given.
    fn audited(audit: &Path, task: u64, made: u64, outcome: Outcome, origin: Option<&str>) {
        let peer = iroh::SecretKey::generate().public();
        audited_from(peer, audit, task, made, outcome, origin);
    }

    /// As [`audited`], from the boss whose key is `peer`.
    fn audited_from(
        peer: iroh::EndpointId,
        audit: &Path,
        task: u64,
        made: u64,
        outcome: Outcome,
        origin: Option<&str>,
    ) {
        audited_as(peer, audit, (task, made), outcome, false, origin);
    }

    /// As [`audited_from`], stopped by its step's timeout if `timed_out`.
    fn audited_as(
        peer: iroh::EndpointId,
        audit: &Path,
        (task, made): (u64, u64),
        outcome: Outcome,
        timed_out: bool,
        origin: Option<&str>,
    ) {
        let asked = crate::llm::LlmTask::new(crate::llm::Provider::Copilot, "do it");
        let mut entry = AuditEntry::new(
            "boss",
            &peer,
            task,
            &asked,
            Some(crate::llm::Access::WorkspaceWrite),
            &Ok(String::new()),
            SystemTime::now(),
        );
        entry.ts_ms = (made - 5) * 1000;
        entry.duration_ms = 60_000;
        entry.outcome = outcome;
        entry.timed_out = timed_out;
        entry.share = "app".into();
        entry.origin = origin.map(str::to_owned);
        AuditLog::new(audit.to_owned()).record(&entry);
    }

    #[tokio::test]
    async fn a_merged_branch_goes_and_one_an_open_pull_request_a_resumable_step_or_young_unfinished_work_needs_stays()
     {
        let repo = crate::worktree::tests::repo().await;
        let home = tempfile::tempdir().unwrap();
        let hooks = repo.path().join("hooks");
        let git = |args: &[&str]| crate::worktree::git_blocking(repo.path(), &hooks, args);
        let base = git(&["symbolic-ref", "--short", "HEAD"]).unwrap();
        let base = base.trim().to_owned();
        let audit = home.path().join("audit.jsonl");
        let now = SystemTime::now();
        // Made two minutes past the day, so its task ended a whole number of days ago.
        let made = |days: u64| unix_secs(now) - days * DAY - 120;
        let name = |task: u64, days: u64| format!("p2p/boss/{task}-{}", made(days));

        // Merged: its pull request's merge put its commit on the base branch.
        let merged = name(1, 30);
        let commit = task_branch(repo.path(), &merged, "Add the page");
        git(&["update-ref", &format!("refs/heads/{base}"), &commit]).unwrap();
        audited(&audit, 1, made(30), Outcome::Done, None);
        // Failed long ago, but on the repository: an open pull request may use it.
        let pulled = name(2, 30);
        let commit = task_branch(repo.path(), &pulled, "Fix the form");
        git(&[
            "update-ref",
            &format!("refs/remotes/origin/{pulled}"),
            &commit,
        ])
        .unwrap();
        audited(&audit, 2, made(30), Outcome::Failed, None);
        // Failed long ago, and a resumable step's result names it.
        let resumable = name(3, 30);
        task_branch(repo.path(), &resumable, "Tune the query");
        audited(&audit, 3, made(30), Outcome::Failed, None);
        // Stopped just now: its unfinished work stays for 14 days.
        let unfinished = name(4, 0);
        task_branch(repo.path(), &unfinished, "Port the API (unfinished)");
        audited(&audit, 4, made(0), Outcome::Cancelled, None);
        // Failed 20 days ago, and nothing uses it.
        let failed = name(5, 20);
        task_branch(repo.path(), &failed, "Try the cache");
        audited(&audit, 5, made(20), Outcome::Failed, None);
        // Done 30 days ago and not merged: its work is needed.
        let done = name(6, 30);
        task_branch(repo.path(), &done, "Write the docs");
        audited(&audit, 6, made(30), Outcome::Done, None);
        // Done 20 days ago, then the same step was done again by a later task.
        let superseded = name(7, 20);
        task_branch(repo.path(), &superseded, "Draft the plan");
        let step = Some("step draft of run 20261201-1");
        audited(&audit, 7, made(20), Outcome::Done, step);
        audited(&audit, 8, made(19), Outcome::Done, step);
        // Done 20 days ago as a step of no run, then another plan's step of that name: its
        // work is needed still.
        let renamed = name(10, 20);
        task_branch(repo.path(), &renamed, "Write the guide");
        audited(&audit, 10, made(20), Outcome::Done, Some("step docs"));
        audited(&audit, 11, made(19), Outcome::Done, Some("step docs"));
        // A running task's branch, still on the base's commit.
        let root = home.path().join("worktrees").join("app");
        let running = Worktree::create(repo.path(), &root, &name(9, 0))
            .await
            .unwrap();

        let keeper = Housekeeping {
            folders: vec![Folder {
                name: "app".into(),
                repo: repo.path().to_owned(),
                base: Some(base.clone()),
            }],
            audit: Some(audit.clone()),
            ..keeper(home.path())
        };
        let in_use = InUse {
            branches: BTreeMap::from([(
                resumable.clone(),
                "a resumable step's result names it".to_owned(),
            )]),
            ..InUse::default()
        };
        let plan = keeper.plan(&in_use, now);
        let kept: BTreeMap<String, String> = plan
            .kept
            .iter()
            .map(|item| (item.name.clone(), item.why.clone()))
            .collect();
        let why_kept = |branch: &str| kept[&format!("app: {branch}")].clone();
        assert_eq!(
            why_kept(&pulled),
            "it is on the repository: an open pull request may use it"
        );
        assert_eq!(why_kept(&resumable), "a resumable step's result names it");
        assert_eq!(
            why_kept(&unfinished),
            "it holds unfinished work from 0 minutes ago, kept 14 days"
        );
        assert_eq!(why_kept(&done), NO_WORD);
        assert_eq!(why_kept(&renamed), NO_WORD);
        assert_eq!(why_kept(&running.branch), "a running task works on it");
        let gone: Vec<(String, String)> = plan
            .items()
            .map(|item| (item.name.clone(), item.why.clone()))
            .collect();
        assert_eq!(
            gone,
            [
                (format!("app: {merged}"), format!("its commit is on {base}")),
                (
                    format!("app: {failed}"),
                    "its task failed 20 days ago; such branches are kept 14 days".to_owned()
                ),
                (
                    format!("app: {superseded}"),
                    "its task was done again by a later task 20 days ago; such branches are \
                     kept 14 days"
                        .to_owned()
                ),
            ]
        );
        let record = keeper.run(&in_use);
        assert_eq!(record.removed.len(), 3, "{record:?}");
        let exists = |branch: &str| {
            git(&[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ])
            .is_ok()
        };
        for branch in [&merged, &failed, &superseded] {
            assert!(!exists(branch), "{branch} is deleted");
        }
        for branch in [
            &pulled,
            &resumable,
            &unfinished,
            &done,
            &renamed,
            &running.branch,
        ] {
            assert!(exists(branch), "{branch} stays");
        }

        // Once its retention ends, the unfinished work goes; the others still stay.
        let later = now + Duration::from_secs(15 * DAY);
        assert_eq!(
            names(&keeper.plan(&in_use, later)),
            [format!("app: {unfinished}")]
        );
        drop(running);
    }

    /// A worker whose folder `app` has the branches of plan steps that boss gave it, each done
    /// 30 days ago and not on the base branch, and what boss said of them.
    struct DoneSteps {
        repo: tempfile::TempDir,
        _home: tempfile::TempDir,
        profile: Profile,
        boss: iroh::EndpointId,
        keeper: Housekeeping,
        now: SystemTime,
    }

    impl DoneSteps {
        async fn new() -> Self {
            let repo = crate::worktree::tests::repo().await;
            let home = tempfile::tempdir().unwrap();
            let profile = Profile::open_in(home.path(), "worker").unwrap();
            let keeper = Housekeeping {
                folders: vec![Folder {
                    name: "app".into(),
                    repo: repo.path().to_owned(),
                    base: checked_out_branch(repo.path()),
                }],
                audit: Some(profile.audit_path()),
                branch_needs: Some(profile.branch_needs_path()),
                ..keeper(home.path())
            };
            Self {
                repo,
                _home: home,
                profile,
                boss: iroh::SecretKey::generate().public(),
                keeper,
                now: SystemTime::now(),
            }
        }

        fn made(&self) -> u64 {
            self.days_ago(30)
        }

        fn days_ago(&self, days: u64) -> u64 {
            unix_secs(self.now) - days * DAY
        }

        fn name(&self, task: u64) -> String {
            format!("p2p/boss/{task}-{}", self.made())
        }

        fn audited(&self, task: u64) {
            let audit = self.profile.audit_path();
            let origin = format!("step s{task} of run r1");
            let origin = Some(origin.as_str());
            audited_from(self.boss, &audit, task, self.made(), Outcome::Done, origin);
        }

        /// The branch step task `task` left, with a commit whose subject is `subject`.
        fn branch(&self, task: u64, subject: &str) -> String {
            let name = self.name(task);
            task_branch(self.repo.path(), &name, subject);
            self.audited(task);
            name
        }

        /// Boss's word `need` on the branch of its task `task`, in run r1.
        fn word(&self, task: u64, need: Need) -> BranchNeed {
            BranchNeed {
                task_id: task,
                run: "r1".into(),
                step: format!("s{task}"),
                ended: self.made() + 30,
                need,
            }
        }

        /// What the agent uses while boss is connected and said again of each of its tasks here
        /// that its run was superseded.
        fn in_use(&self) -> InUse {
            InUse {
                superseded: BTreeMap::from([(self.boss.to_string(), (1..=30).collect())]),
                ..InUse::default()
            }
        }

        /// As [`DoneSteps::in_use`], while boss's word `need` on its task `task` waits to be kept.
        fn waiting(&self, task: u64, need: Need) -> InUse {
            InUse {
                said: vec![(self.boss.to_string(), self.word(task, need))],
                ..self.in_use()
            }
        }

        /// Keeps that boss said `need` of the branch of its task `task`, in run r1.
        fn say(&self, task: u64, need: Need) {
            self.say_of(task, self.made() + 30, need);
        }

        /// As [`DoneSteps::say`], of a task `task` that ended at `ended`.
        fn say_of(&self, task: u64, ended: u64, need: Need) {
            let word = BranchNeed {
                ended,
                ..self.word(task, need)
            };
            let boss = self.boss.to_string();
            let kept = crate::branch_needs::keep(&self.profile, &boss, vec![word]).unwrap();
            assert_eq!(kept, 1);
        }

        fn git(&self, args: &[&str]) -> Result<String> {
            let hooks = self.repo.path().join("hooks");
            crate::worktree::git_blocking(self.repo.path(), &hooks, args)
        }

        fn has(&self, branch: &str) -> bool {
            let reference = format!("refs/heads/{branch}");
            self.git(&["rev-parse", "--verify", "--quiet", &reference])
                .is_ok()
        }

        /// What a dry run says of `branch`: whether it goes, and why.
        fn verdict(&self, in_use: &InUse, branch: &str) -> (bool, String) {
            let plan = self.keeper.plan(in_use, self.now);
            assert!(plan.notes.is_empty(), "{:?}", plan.notes);
            let name = format!("app: {branch}");
            let why = |item: &Item| (item.name == name).then(|| item.why.clone());
            plan.items()
                .find_map(why)
                .map(|why| (true, why))
                .or_else(|| plan.kept.iter().find_map(why).map(|why| (false, why)))
                .unwrap()
        }

        fn stays(&self, branch: &str, why: &str) {
            let verdict = self.verdict(&self.in_use(), branch);
            assert_eq!(verdict, (false, why.to_owned()));
        }

        fn goes(&self, branch: &str, why: &str) {
            let verdict = self.verdict(&self.in_use(), branch);
            assert_eq!(verdict, (true, why.to_owned()));
        }

        /// The removals the audit log has, in its words.
        fn removals(&self) -> Vec<String> {
            crate::audit::AuditLog::read_records(&self.profile.audit_path(), usize::MAX)
                .unwrap()
                .iter()
                .filter(|record| record.kind() == crate::audit::search::Kind::BranchRemoved)
                .map(crate::audit::AuditRecord::words)
                .collect()
        }
    }

    fn landed(number: u64, at: u64) -> Need {
        Need::Merged {
            pulls: vec![MergedPull { number, at }],
        }
    }

    fn superseded(at: u64) -> Need {
        let run = "r2".to_owned();
        Need::Superseded { run, at }
    }

    /// Issue #4182: a done step's branch stays until its owner's limit after its run's pull
    /// request merged, or after a later run superseded its run, then goes; a dry run says which
    /// pull request or run and removes nothing, and the audit log has the removal with the same
    /// reason.
    #[tokio::test]
    async fn a_done_steps_branch_goes_the_limit_after_its_run_merged_or_was_superseded() {
        type Said = fn(u64) -> Need;
        let cases: [(Said, &str); 2] = [
            (|at| landed(9, at), "its plan's pull request #9 merged"),
            (superseded, "its plan's run r1 was superseded by run r2"),
        ];
        for (said, landed) in cases {
            let steps = DoneSteps::new().await;
            let branch = steps.branch(1, "Fix the form");
            steps.say(1, said(steps.days_ago(14) + HOUR));
            steps.stays(&branch, &format!("{landed} 13 days ago, kept 14 days"));
            assert!(steps.keeper.run(&steps.in_use()).removed.is_empty());
            assert!(steps.has(&branch));

            steps.say(1, said(steps.days_ago(14)));
            let why = format!("{landed} 14 days ago; such branches are kept 14 days");
            steps.goes(&branch, &why);
            steps.say(1, said(steps.days_ago(15)));
            let why = format!("{landed} 15 days ago; such branches are kept 14 days");
            steps.goes(&branch, &why);
            assert!(steps.has(&branch), "a dry run removes nothing");
            assert_eq!(steps.removals(), Vec::<String>::new());

            let record = steps.keeper.run(&steps.in_use());
            assert_eq!(record.removed.len(), 1, "{record:?}");
            assert_eq!(record.removed[0].why, why);
            assert!(!steps.has(&branch));
            let noted = format!("Housekeeping removed task branch {branch} of folder app: {why}");
            assert_eq!(steps.removals(), [noted]);
        }
    }

    /// Issue #4182: the limit is the owner's, and counts from the last of a run's merges.
    #[tokio::test]
    async fn a_done_steps_branch_is_kept_the_owners_limit_from_its_runs_last_merge() {
        let mut steps = DoneSteps::new().await;
        let branch = steps.branch(1, "Fix the form");
        let pulls = [(9, 20), (12, 13)].map(|(number, days)| MergedPull {
            number,
            at: steps.days_ago(days),
        });
        let pulls = pulls.to_vec();
        steps.say(1, Need::Merged { pulls });
        let landed = "its plan's pull requests #9 and #12 merged 13 days ago";
        steps.stays(&branch, &format!("{landed}, kept 14 days"));
        let shorter = Limits {
            branch_days: Some(5),
            ..Limits::default()
        };
        steps.keeper.policy = shorter.policy();
        steps.goes(&branch, &format!("{landed}; such branches are kept 5 days"));
    }

    /// Issue #4182: the branch of a `pin=strict` step, and of one whose patch its run didn't
    /// keep, stays with its reason while the run failed or stopped and may be resumed, and goes
    /// the limit after the work merged or was superseded, as any other step's.
    #[tokio::test]
    async fn a_strict_steps_branch_and_an_unkept_patchs_stay_only_while_their_run_may_be_resumed() {
        let steps = DoneSteps::new().await;
        let strict = steps.branch(1, "Sign the build");
        let unkept = steps.branch(2, "Add the fonts");
        for (stopped, ended) in [(false, "failed"), (true, "stopped")] {
            let may_resume = |patch_not_kept, strict| Need::MayResume {
                stopped,
                patch_not_kept,
                strict,
            };
            steps.say(1, may_resume(false, true));
            steps.say(2, may_resume(true, false));
            let run = format!("run r1 {ended} and may be resumed");
            steps.stays(
                &strict,
                &format!("{run}, and only this worker may ship this step (pin=strict)"),
            );
            steps.stays(
                &unkept,
                &format!("{run}, and it didn't keep this step's patch"),
            );
            assert!(steps.keeper.run(&steps.in_use()).removed.is_empty());
        }

        steps.say(1, landed(9, steps.days_ago(13)));
        steps.say(2, superseded(steps.days_ago(13)));
        assert!(steps.keeper.run(&steps.in_use()).removed.is_empty());
        steps.say(1, landed(9, steps.days_ago(15)));
        steps.say(2, superseded(steps.days_ago(15)));
        let record = steps.keeper.run(&steps.in_use());
        assert_eq!(record.removed.len(), 2, "{record:?}");
        assert!(!steps.has(&strict) && !steps.has(&unkept));
    }

    /// Issue #4182: a done step's branch stays, with its reason, while its run goes on, failed
    /// or stopped, when it ended without merging, and when the boss gave no word on that very
    /// task, or one that doesn't say since when; and when the words can't be read.
    #[tokio::test]
    async fn a_done_steps_branch_stays_with_its_reason_unless_its_boss_said_it_isnt_needed() {
        let steps = DoneSteps::new().await;
        let may_resume = |stopped| Need::MayResume {
            stopped,
            patch_not_kept: false,
            strict: false,
        };
        let cases = [
            (may_resume(false), "run r1 failed and may be resumed"),
            (may_resume(true), "run r1 stopped and may be resumed"),
            (Need::Going, "run r1 hasn't ended"),
            (Need::NotMerged, "run r1 ended without its work merged"),
            (
                Need::Unknown,
                "its boss says run r1 needs it, for a reason only a newer release knows",
            ),
            (
                superseded(0),
                "its plan's run r1 was superseded by run r2, and its boss doesn't know when",
            ),
        ];
        let mut branches = Vec::new();
        for (task, (need, why)) in (1..).zip(cases) {
            let branch = steps.branch(task, "Fix the form");
            steps.say(task, need);
            steps.stays(&branch, why);
            branches.push(branch);
        }
        let unsaid = steps.branch(20, "Fix the form");
        steps.stays(&unsaid, NO_WORD);
        // Said of another task of the same id, which ended 5 days later.
        let reused = steps.branch(21, "Fix the form");
        let merged = landed(9, steps.days_ago(20));
        steps.say_of(21, steps.days_ago(25), merged);
        steps.stays(&reused, NO_WORD);
        branches.extend([unsaid, reused]);
        assert!(steps.keeper.run(&steps.in_use()).removed.is_empty());
        assert!(branches.iter().all(|branch| steps.has(branch)));

        let last = steps.branch(22, "Fix the form");
        steps.say(22, landed(9, steps.days_ago(20)));
        assert!(steps.verdict(&steps.in_use(), &last).0);
        fs::write(steps.profile.branch_needs_path(), "{").unwrap();
        let record = steps.keeper.run(&steps.in_use());
        assert!(record.removed.is_empty(), "{record:?}");
        assert!(steps.has(&last));
        assert!(
            record.failed[0].starts_with("couldn't read what bosses said"),
            "{record:?}"
        );
    }

    /// Issue #4182: a boss's word the agent heard and hasn't kept yet counts over the older one
    /// it kept: that its run goes on again, or that it was superseded only lately.
    #[tokio::test]
    async fn a_bosss_word_waiting_to_be_kept_counts_over_the_one_kept() {
        let steps = DoneSteps::new().await;
        let branch = steps.branch(1, "Fix the form");
        steps.say(1, superseded(steps.days_ago(20)));
        assert!(steps.verdict(&steps.in_use(), &branch).0);
        let lately = superseded(steps.days_ago(3));
        for (need, why) in [
            (Need::Going, "run r1 hasn't ended"),
            (
                lately,
                "its plan's run r1 was superseded by run r2 3 days ago, kept 14 days",
            ),
        ] {
            let in_use = steps.waiting(1, need);
            assert_eq!(steps.verdict(&in_use, &branch), (false, why.to_owned()));
            assert!(steps.keeper.run(&in_use).removed.is_empty());
        }
        assert!(steps.has(&branch));
    }

    /// Issue #4182: a word that its run needs a branch again, come after a pass planned to
    /// delete it, keeps it: whether that word still waits to be kept or was kept meanwhile.
    #[tokio::test]
    async fn a_bosss_word_that_comes_after_a_pass_planned_its_branchs_removal_keeps_it() {
        let steps = DoneSteps::new().await;
        let branch = steps.branch(1, "Fix the form");
        let expired = superseded(steps.days_ago(20));
        steps.say(1, expired.clone());
        struct Newer(String, BranchNeed);
        impl Hearing for Newer {
            fn waiting(&self, boss: &str, task_id: u64) -> Option<BranchNeed> {
                (boss == self.0 && task_id == self.1.task_id).then(|| self.1.clone())
            }

            fn superseded(&self, _boss: &str, _task_id: u64) -> bool {
                true
            }
        }
        let going = Newer(steps.boss.to_string(), steps.word(1, Need::Going));
        let record = steps.keeper.run_hearing(&steps.in_use(), &going);
        assert!(record.removed.is_empty(), "{record:?}");
        assert!(steps.has(&branch));

        // The pass planned with the older word, which waited then; the newer one is kept now.
        steps.say(1, Need::Going);
        let planned = steps.waiting(1, expired.clone());
        assert!(steps.verdict(&planned, &branch).0);
        let record = steps.keeper.run(&planned);
        assert!(record.removed.is_empty(), "{record:?}");
        assert!(steps.has(&branch));

        steps.say(1, expired);
        let record = steps.keeper.run(&steps.in_use());
        assert_eq!(record.removed.len(), 1, "{record:?}");
        assert!(!steps.has(&branch));
    }

    /// Records that step `step` of run r1, which boss gave as its task `task`, ended with
    /// `outcome` `days` days ago, by its timeout if that is `Cancelled`, and leaves its
    /// unfinished work on the branch it returns.
    fn unfinished_step(
        steps: &DoneSteps,
        (task, step): (u64, &str),
        days: u64,
        outcome: Outcome,
    ) -> String {
        let timed_out = outcome == Outcome::Cancelled;
        stopped_step(steps, (task, step), days, outcome, timed_out)
    }

    fn stopped_step(
        steps: &DoneSteps,
        (task, step): (u64, &str),
        days: u64,
        outcome: Outcome,
        timed_out: bool,
    ) -> String {
        let (audit, made) = (steps.profile.audit_path(), steps.days_ago(days));
        let origin = format!("step {step} of run r1");
        let origin = Some(origin.as_str());
        audited_as(steps.boss, &audit, (task, made), outcome, timed_out, origin);
        let name = format!("p2p/boss/{task}-{made}");
        task_branch(steps.repo.path(), &name, "Fix the form (unfinished)");
        name
    }

    const NOTHING_SAID: &str = "its step's timeout stopped it, and its boss hasn't said its run \
                                no longer needs its unfinished work";

    /// Issue #4837: a step its worker or its owner stopped, not its timeout, left nothing a
    /// resume goes on from. Its boss says nothing of it, so its branch goes by the limit, such as
    /// one an upgrade stopped here and another worker did since.
    #[tokio::test]
    async fn a_step_stopped_by_no_timeout_leaves_a_branch_that_goes_by_the_limit() {
        let mut steps = DoneSteps::new().await;
        let branch = stopped_step(&steps, (1, "s1"), 30, Outcome::Cancelled, false);
        steps.stays(
            &branch,
            "it holds unfinished work from 0 minutes ago, kept 14 days",
        );
        steps.keeper.policy.branches = Duration::ZERO;
        let record = steps.keeper.run(&steps.in_use());
        assert_eq!(record.removed.len(), 1, "{record:?}");
        assert!(!steps.has(&branch));
    }

    /// Issue #4892: a branch that keeps what couldn't go on a task's own goes when that one
    /// does, by how the task ended. One whose name only starts so is no task's.
    #[tokio::test]
    async fn a_branch_left_next_to_a_tasks_goes_as_the_tasks_own_does() {
        let steps = DoneSteps::new().await;
        let (audit, made) = (steps.profile.audit_path(), steps.made());
        let origin = Some("step s1 of run r1");
        audited_from(steps.boss, &audit, 1, made, Outcome::Failed, origin);
        let own = steps.name(1);
        let named = |after: &str| {
            let name = format!("{own}{after}");
            task_branch(steps.repo.path(), &name, "Add the page");
            name
        };
        named("");
        let (goes, why) = steps.verdict(&steps.in_use(), &own);
        assert!(goes, "{why}");
        for after in ["-left", "-left-2"] {
            steps.goes(&named(after), &why);
        }
        for after in ["-leftover", "-left-over"] {
            steps.stays(&named(after), "nothing says its work is no longer needed");
        }
    }

    /// Issue #4837: the branch a timed-out step left stays past the limit while its boss says a
    /// resume may need it, and while the worker can't learn whether one does: its boss said
    /// nothing, spoke of another step's task of the same id, or gave two tasks that id, or the
    /// audit log can't be read. A stopped task that was no step of a run goes as before.
    #[tokio::test]
    async fn a_stopped_steps_unfinished_work_stays_unless_its_boss_said_no_resume_needs_it() {
        let mut steps = DoneSteps::new().await;
        let branch = unfinished_step(&steps, (1, "s1"), 30, Outcome::Cancelled);
        steps.stays(
            &branch,
            "it holds unfinished work from 0 minutes ago, kept 14 days",
        );
        steps.keeper.policy.branches = Duration::ZERO;
        steps.stays(&branch, NOTHING_SAID);
        let may_resume = Need::MayResume {
            stopped: false,
            patch_not_kept: true,
            strict: false,
        };
        for (need, why) in [
            (Need::Going, "run r1 hasn't ended"),
            (
                may_resume,
                "run r1 failed and may be resumed, and it didn't keep this step's patch",
            ),
            (
                Need::Unknown,
                "its boss says run r1 needs it, for a reason only a newer release knows",
            ),
        ] {
            steps.say_of(1, 0, need);
            steps.stays(&branch, why);
        }

        let other_step = unfinished_step(&steps, (2, "elsewhere"), 30, Outcome::Cancelled);
        let reused = unfinished_step(&steps, (3, "s3"), 30, Outcome::Cancelled);
        let again = unfinished_step(&steps, (3, "s3"), 20, Outcome::Failed);
        for task in [2, 3] {
            steps.say_of(task, 0, Need::StepPassed);
        }
        steps.stays(&other_step, NOTHING_SAID);
        steps.stays(&reused, NOTHING_SAID);
        steps.git(&["branch", "-D", &again]).unwrap();
        let no_step = format!("p2p/boss/4-{}", steps.made());
        task_branch(steps.repo.path(), &no_step, "Try it (unfinished)");
        let (audit, made) = (steps.profile.audit_path(), steps.made());
        let origin = Some("task #4");
        audited_from(steps.boss, &audit, 4, made, Outcome::Cancelled, origin);
        let record = steps.keeper.run(&steps.in_use());
        assert_eq!(record.removed.len(), 1, "{record:?}");
        assert!(!steps.has(&no_step));

        fs::remove_file(&audit).unwrap();
        fs::create_dir(&audit).unwrap();
        let plan = steps.keeper.plan(&steps.in_use(), steps.now);
        assert_eq!(plan.items().count(), 0, "{plan:?}");
        for branch in [&branch, &other_step, &reused] {
            assert!(steps.has(branch), "{branch} stays");
        }
    }

    /// Issue #4837: a timed-out step's branch goes the limit after its task ended once its boss
    /// says its step passed, newer kept work replaced it, or its run can't be resumed. A word
    /// come since the pass planned that, which says a resume needs it, keeps it.
    #[tokio::test]
    async fn a_timed_out_steps_branch_goes_once_its_boss_said_no_resume_needs_it() {
        for (need, why) in [
            (Need::StepPassed, "its step passed since in run r1"),
            (
                Need::Replaced,
                "a later attempt's unfinished work replaced it",
            ),
            (Need::NotResumable, "run r1 can't be resumed any more"),
        ] {
            let mut steps = DoneSteps::new().await;
            let branch = unfinished_step(&steps, (1, "s1"), 1, Outcome::Cancelled);
            steps.say_of(1, 0, need.clone());
            // Its commit, made now, is past the limit 15 days from now.
            let now = steps.now;
            steps.now = now + Duration::from_secs(15 * DAY);
            let ended = format!("{why}, and its task ended 15 days ago");
            steps.goes(&branch, &format!("{ended}; such branches are kept 14 days"));
            steps.now = now;

            steps.keeper.policy.branches = Duration::ZERO;
            let word = BranchNeed {
                ended: 0,
                ..steps.word(1, need.clone())
            };
            let planned = InUse {
                said: vec![(steps.boss.to_string(), word)],
                ..steps.in_use()
            };
            steps.say_of(1, 0, Need::Going);
            assert!(steps.verdict(&planned, &branch).0);
            assert!(steps.keeper.run(&planned).removed.is_empty());
            assert!(steps.has(&branch), "a newer word needs it");

            steps.say_of(1, 0, need);
            let record = steps.keeper.run(&steps.in_use());
            assert_eq!(record.removed.len(), 1, "{record:?}");
            assert!(!steps.has(&branch));
        }
    }

    /// Issue #4837: an attempt its boss gave more time to has no word of its own. Its branch
    /// stays while a later attempt of the step in its run was stopped too, and goes once what
    /// the boss says of that one frees it, or once a later attempt finished the step.
    #[tokio::test]
    async fn an_earlier_attempts_unfinished_work_goes_by_the_later_attempt_of_its_step() {
        let mut steps = DoneSteps::new().await;
        steps.keeper.policy.branches = Duration::ZERO;
        let earlier = unfinished_step(&steps, (1, "s2"), 30, Outcome::Cancelled);
        unfinished_step(&steps, (2, "s2"), 29, Outcome::Cancelled);
        steps.say_of(2, 0, Need::Going);
        steps.stays(&earlier, NOTHING_SAID);
        steps.say_of(2, 0, Need::StepPassed);
        assert!(steps.verdict(&steps.in_use(), &earlier).0);

        let redone = unfinished_step(&steps, (3, "s4"), 30, Outcome::Cancelled);
        steps.stays(&redone, NOTHING_SAID);
        unfinished_step(&steps, (4, "s4"), 29, Outcome::Done);
        assert!(steps.verdict(&steps.in_use(), &redone).0);
    }

    /// Issue #4182: a superseded run may be resumed while its boss is away from the worker, so
    /// that word frees a branch only once that boss, connected, has said it again of that very
    /// task. A merged run's branch needs no such word.
    #[tokio::test]
    async fn a_superseded_runs_branch_goes_only_once_its_connected_boss_said_so_again() {
        let steps = DoneSteps::new().await;
        let branch = steps.branch(1, "Fix the form");
        let shipped = steps.branch(2, "Add the page");
        steps.say(1, superseded(steps.days_ago(20)));
        steps.say(2, landed(9, steps.days_ago(20)));
        let said = |boss: iroh::EndpointId, task| InUse {
            superseded: BTreeMap::from([(boss.to_string(), BTreeSet::from([task]))]),
            ..InUse::default()
        };
        let other = iroh::SecretKey::generate().public();
        let why = "its plan's run r1 was superseded by run r2 20 days ago, and stays until its \
                   boss connects and says so again";
        for in_use in [InUse::default(), said(steps.boss, 2), said(other, 1)] {
            assert_eq!(steps.verdict(&in_use, &branch), (false, why.to_owned()));
        }
        let record = steps.keeper.run(&InUse::default());
        assert_eq!(record.removed.len(), 1, "{record:?}");
        assert!(steps.has(&branch) && !steps.has(&shipped));

        let record = steps.keeper.run(&said(steps.boss, 1));
        assert_eq!(record.removed.len(), 1, "{record:?}");
        assert!(!steps.has(&branch));
    }

    /// Issue #4182: a branch on the repository stays whatever the boss said, and a pass that
    /// removes a merged one here leaves the repository's.
    #[tokio::test]
    async fn a_pass_never_removes_a_done_steps_branch_from_the_repository() {
        let steps = DoneSteps::new().await;
        let remote = tempfile::tempdir().unwrap();
        let there = remote.path().to_str().unwrap();
        steps.git(&["init", "-q", "--bare", there]).unwrap();
        steps.git(&["remote", "add", "origin", there]).unwrap();
        let open = steps.branch(1, "Fix the form");
        let on_base = steps.branch(2, "Add the page");
        for (task, branch) in [(1, &open), (2, &on_base)] {
            steps.git(&["push", "-q", "origin", branch]).unwrap();
            steps.say(task, landed(9, steps.days_ago(20)));
        }
        let base = steps.keeper.folders[0].base.clone().unwrap();
        let base = format!("refs/heads/{base}");
        steps.git(&["update-ref", &base, &on_base]).unwrap();

        steps.stays(
            &open,
            "it is on the repository: an open pull request may use it",
        );
        let record = steps.keeper.run(&InUse::default());
        assert_eq!(record.removed.len(), 1, "{record:?}");
        assert!(steps.has(&open) && !steps.has(&on_base));
        for branch in [&open, &on_base] {
            let reference = format!("refs/heads/{branch}");
            let args = [
                "--git-dir",
                there,
                "rev-parse",
                "--verify",
                "--quiet",
                &reference,
            ];
            assert!(steps.git(&args).is_ok(), "{branch} stays on the repository");
        }
    }

    /// Issue #4182: a branch a task works on, one a resumable step's result names and one with
    /// young unfinished work stay though the boss said their run no longer needs them.
    #[tokio::test]
    async fn a_branch_in_use_or_with_unfinished_work_stays_though_its_boss_said_it_isnt_needed() {
        let steps = DoneSteps::new().await;
        let named = steps.branch(1, "Fix the form");
        let unfinished = steps.branch(2, "Port the API (unfinished)");
        let root = steps.keeper.worktrees.join("app");
        let running = Worktree::create(steps.repo.path(), &root, &steps.name(3))
            .await
            .unwrap();
        steps.audited(3);
        for task in 1..=3 {
            steps.say(task, landed(9, steps.days_ago(20)));
        }
        let names_it = "a resumable step's result names it";
        let in_use = InUse {
            branches: BTreeMap::from([(named.clone(), names_it.to_owned())]),
            ..InUse::default()
        };
        for (branch, why) in [
            (&named, names_it),
            (
                &unfinished,
                "it holds unfinished work from 0 minutes ago, kept 14 days",
            ),
            (&running.branch, "a running task works on it"),
        ] {
            assert_eq!(steps.verdict(&in_use, branch), (false, why.to_owned()));
        }
        assert!(steps.keeper.run(&in_use).removed.is_empty());
        for branch in [&named, &unfinished, &running.branch] {
            assert!(steps.has(branch), "{branch} stays");
        }
        drop(running);
    }

    #[tokio::test]
    async fn an_idle_slots_caches_go_after_48_hours_and_one_over_its_cap_is_cleared_before_its_next_task_not_while_one_uses_it()
     {
        let repo = crate::worktree::tests::repo().await;
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("worktrees").join("app");
        let peer = root.join("boss");
        let keeper = Housekeeping {
            policy: Policy {
                cache_cap: 4000,
                ..Policy::default()
            },
            ..keeper(home.path())
        };
        let lock = |n: u32| peer.join(format!(".cache/{n}.lock"));

        // Slot 1: a task left 3 KB of build caches.
        let first = Worktree::create(repo.path(), &root, "p2p/boss/1-1")
            .await
            .unwrap();
        write(&first.path.join("target/debug/app"), 3000);
        // Slot 2: a task at work there grows its build past the cap.
        let busy = Worktree::create(repo.path(), &root, "p2p/boss/2-1")
            .await
            .unwrap();
        write(&busy.path.join("target/debug/big"), 5000);
        write(&busy.path.join("node_modules/x/index.js"), 100);
        drop(first);

        // Idle for 47 hours and under the cap: slot 1 keeps its caches. Slot 2's task keeps
        // working with its build: it is cleared before the slot's next task.
        written_at(&lock(1), SystemTime::now() - Duration::from_secs(47 * HOUR));
        let record = keeper.run(&InUse::default());
        assert!(record.removed.is_empty(), "{record:?}");
        assert_eq!(
            record
                .deferred
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            ["app/boss/2: target/"]
        );
        assert!(peer.join(".cache/1/target/debug/app").is_file());
        assert!(
            busy.path.join("target/debug/big").is_file(),
            "not while a task uses it"
        );

        // Idle for 49 hours: slot 1's caches go.
        written_at(&lock(1), SystemTime::now() - Duration::from_secs(49 * HOUR));
        let record = keeper.run(&InUse::default());
        assert_eq!(
            record
                .removed
                .iter()
                .map(|item| (item.kind, item.name.as_str(), item.bytes))
                .collect::<Vec<_>>(),
            [(Kind::IdleCaches, "app/boss/1", 3000)]
        );
        assert!(!peer.join(".cache/1").exists());
        assert!(busy.path.join("target/debug/big").is_file());

        // Slot 2's task ends; the next task to take slot 2 starts without its build tree, and
        // keeps its other caches.
        drop(busy);
        let other = Worktree::create(repo.path(), &root, "p2p/boss/3-1")
            .await
            .unwrap();
        let next = Worktree::create(repo.path(), &root, "p2p/boss/4-1")
            .await
            .unwrap();
        assert_eq!(next.path, peer.join("2"));
        assert!(
            !next.path.join("target").exists(),
            "cleared before its next task"
        );
        assert!(next.path.join("node_modules/x/index.js").is_file());

        // The cleared tree waits in the trash for the next pass, which removes it.
        let record = keeper.run(&InUse::default());
        assert_eq!(
            record
                .removed
                .iter()
                .map(|item| (item.kind, item.name.as_str(), item.bytes))
                .collect::<Vec<_>>(),
            [(Kind::BuildTree, "app/boss/2: target/", 5000)]
        );
        assert!(!has_entries(
            &peer.join(".cache").join(crate::worktree::TRASH_DIR)
        ));
        drop((other, next));
    }

    /// A checkout a stopped agent left behind stays as it is, its build trees included: they
    /// don't count against its slot's cap, and no pass says it removed them.
    #[test]
    fn a_pass_leaves_the_build_trees_of_a_checkout_a_stopped_agent_left_behind() {
        let home = tempfile::tempdir().unwrap();
        let peer = home.path().join("worktrees").join("app").join("boss");
        // Slot 1 is free, its checkout left behind with a build past the cap.
        write(&peer.join(".cache/1.lock"), 0);
        write(&peer.join("1/target/debug/big"), 5000);
        let keeper = Housekeeping {
            policy: Policy {
                cache_cap: 4000,
                ..Policy::default()
            },
            ..keeper(home.path())
        };

        assert!(names(&keeper.plan(&InUse::default(), SystemTime::now())).is_empty());
        let record = keeper.run(&InUse::default());
        assert!(record.removed.is_empty(), "{record:?}");
        assert!(peer.join("1/target/debug/big").is_file());
    }

    /// Issue #1614: an agent's footprint counts its worktrees' checkouts, their build caches
    /// (those kept for the next task, the build trees in a checkout a task works in, and the
    /// cleared ones waiting for the next pass), its folders' task branches and the model's
    /// session logs, which its disk use counts too. What it tells its peers gives its last pass
    /// in numbers.
    #[tokio::test]
    async fn the_footprint_counts_worktrees_build_caches_task_branches_and_session_logs() {
        let repo = crate::worktree::tests::repo().await;
        let home = tempfile::tempdir().unwrap();
        let peer = home.path().join("worktrees").join("app").join("boss");
        let now = SystemTime::now();
        // Slot 1 is idle: its checkout, and the build caches it keeps for its next task.
        write(&peer.join(".cache/1.lock"), 0);
        write(&peer.join("1/src/main.rs"), 100);
        write(&peer.join(".cache/1/node_modules/x/index.js"), 3000);
        // A task works in slot 2, with its build in the checkout.
        write(&peer.join(".cache/2.lock"), 0);
        let task = OpenOptions::new()
            .write(true)
            .open(peer.join(".cache/2.lock"))
            .unwrap();
        task.lock().unwrap();
        write(&peer.join("2/README.md"), 50);
        write(&peer.join("2/target/debug/big"), 5000);
        // A build tree cleared before its slot's next task, waiting for the next pass.
        write(&peer.join(".cache/.trash/1-target-1/debug/old"), 700);
        task_branch(repo.path(), "p2p/boss/1-1796000000", "Add the page");
        task_branch(
            repo.path(),
            "p2p/boss/2-1796000000",
            "Port the API (unfinished)",
        );
        let copilot = home.path().join("copilot");
        for (id, bytes, days) in [("9e1d4c", 2048, 2), ("1a2b3c", 1024, 0)] {
            let events = copilot.join(SESSION_STATE).join(id).join("events.jsonl");
            write(&events, bytes);
            written_at(&events, ago_days(now, days));
        }
        let keeper = Housekeeping {
            copilot_home: Some(copilot),
            folders: vec![Folder {
                name: "app".into(),
                repo: repo.path().to_owned(),
                base: None,
            }],
            ..keeper(home.path())
        };

        let inventory = keeper.inventory();
        let footprint = inventory.footprint();
        assert_eq!(
            footprint,
            Footprint {
                worktrees: 2,
                worktree_bytes: 150,
                build_cache_bytes: 3000 + 5000 + 700,
                task_branches: 2,
                session_logs: 2,
                session_log_bytes: 2048 + 1024,
            }
        );
        assert_eq!(footprint.bytes(), 150 + 8700 + 3072);
        let branches: Vec<(&str, bool)> = inventory
            .branches
            .iter()
            .map(|branch| (branch.name.as_str(), branch.unfinished))
            .collect();
        assert_eq!(
            branches,
            [
                ("p2p/boss/1-1796000000", false),
                ("p2p/boss/2-1796000000", true)
            ]
        );
        let sessions: Vec<&str> = inventory.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            sessions,
            ["9e1d4c", "1a2b3c"],
            "the least recently written first"
        );

        // What it tells its peers: its last pass in numbers, here the cleared tree it removed.
        assert_eq!(keeper.report().last_cleanup, None, "no pass yet");
        let record = keeper.run(&InUse::default());
        let report = keeper.report();
        assert_eq!(
            report.last_cleanup,
            Some(Cleanup {
                at: record.at,
                build_trees: Removed {
                    count: 1,
                    bytes: 700
                },
                ..Cleanup::default()
            })
        );
        assert_eq!(report.footprint.build_cache_bytes, 8000);
        drop(task);
    }
}
