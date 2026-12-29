//! The factory's store in a profile (`<profile>/factory/`, private to its owner):
//!
//! ```text
//! factory/
//!   drafts/<name>.json          an agent's draft: its blueprint, as written or edited, and how it was first written
//!   drafts/<name>.status        an unfinished web draft, or why it failed (never the description)
//!   agents/<name>/state.json    its lifecycle: state, active version, deployments, and the history of every change
//!   agents/<name>/monitoring.json  whether its real failures are watched, and what was observed of them (see crate::factory::observe)
//!   agents/<name>/fixtures/     files its eval cases work on
//!   agents/<name>/builds/<hash>/  its builds, by hash (see crate::factory::build)
//!   agents/<name>/evaluations/<id>.json  its evaluations: each one's journal while it runs, its signed report when it ends
//!   agents/<name>/releases/<version>/    its releases: the build's files, its report and the signed manifest (see crate::factory::release)
//!   evaluation/                 the evaluation that runs (one at a time): its folder, and the one next to it
//!   trash/<id>/                 an unreleased agent deleted less than UNDO_MS ago: trashed.json (who, when),
//!                               draft.json, agent/ (its folder above) and bundles/ (an import's)
//!   audit.jsonl                 every lifecycle change of every agent, one line each
//! ```
//!
//! Files are written atomically, and changes to an agent hold its lock
//! ([`crate::store`]), so the CLI, the web UI and an agent can work at once without
//! losing a change. A file that can't be read is reported with its path and left as it
//! is, never replaced.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::factory::build::Build;
use crate::factory::report::{self, Evaluation};
use crate::llm::{Access, Provider};
use crate::mcp::McpServer;
use crate::profile::{Profile, validate_name};
use crate::store::{FileLock, write_atomic};

/// The lock of the evaluation that runs (see [`FactoryStore::lock_evaluation`]).
///
/// Dropping it unlocks the file before closing it: a child process that another thread
/// is starting has a copy of every open file until it runs its program, and on Unix that
/// copy would keep the lock held after ours is closed.
#[derive(Debug)]
pub struct EvaluationLock {
    file: std::fs::File,
}

impl Drop for EvaluationLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// An agent's draft: its blueprint, which may still have problems, and how it was
/// first written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    /// The blueprint, as written or last edited (JSON, checked when it is shown or used).
    pub blueprint: Value,
    pub provenance: Provenance,
    /// How many tries the model needed (0: no model wrote it).
    #[serde(default)]
    pub tries: u32,
}

/// A web draft's status. Once ready, the draft itself replaces the status file.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub(crate) enum DraftStatus {
    Drafting,
    Failed { reason: String },
    Ready,
}

/// The last web improvement. Keep references, not another copy of the proposal or report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum ImprovementStatus {
    Improving,
    Failed {
        reason: String,
    },
    Ready {
        proposal_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        evaluation_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        evaluation_error: Option<String>,
    },
}

/// How a draft was first written: from a template, by a model, or from a file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    /// `template`, `model` or `file`.
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The SHA-256 of the description the model was given; never its text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description_sha256: Option<String>,
    /// When (RFC 3339, UTC).
    pub at: String,
}

/// Where an agent is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lifecycle {
    /// Not released yet.
    Draft,
    /// Released: plans and deployments use its active version.
    Active,
    /// Plans are warned and pointed to its replacement.
    Deprecated,
    /// Plans refuse it; its releases are kept for audit.
    Retired,
    /// Published by a peer, not yet evaluated here.
    Imported,
}

impl std::fmt::Display for Lifecycle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(match self {
            Lifecycle::Draft => "draft",
            Lifecycle::Active => "active",
            Lifecycle::Deprecated => "deprecated",
            Lifecycle::Retired => "retired",
            Lifecycle::Imported => "imported",
        })
    }
}

/// An agent's lifecycle and history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentState {
    pub name: String,
    pub state: Lifecycle,
    /// Only web jobs belong to the boss. CLI evaluations and canaries can resume separately.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_evaluation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub improvement: Option<ImprovementStatus>,
    /// The release `agent=name` uses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_version: Option<String>,
    /// Its releases, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub versions: Vec<String>,
    /// The digital workers that run it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deployments: Vec<DeploymentRecord>,
    /// The agent plans are pointed to, once it is deprecated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement: Option<String>,
    /// Once retired with `--purge`: when its releases, reports and builds may go.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purge_after: Option<String>,
    /// Its drift watch: its active release evaluated on its deployment on a schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<DriftWatch>,
    /// The releases its owner publishes to the peers granted it (see
    /// [`crate::factory::catalog`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publication: Option<Publication>,
    /// For an agent imported from a peer: whose it is, and the versions imported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported: Option<ImportOrigin>,
    /// Every change, oldest first.
    #[serde(default)]
    pub history: Vec<Change>,
}

impl AgentState {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            state: Lifecycle::Draft,
            web_evaluation: None,
            improvement: None,
            active_version: None,
            versions: Vec::new(),
            deployments: Vec::new(),
            replacement: None,
            purge_after: None,
            watch: None,
            publication: None,
            imported: None,
            history: Vec::new(),
        }
    }

    /// Its deployment on worker `worker`, if it has one.
    pub fn deployment(&self, worker: &str) -> Option<&DeploymentRecord> {
        self.deployments.iter().find(|d| d.worker == worker)
    }

    pub(crate) fn check_idle(&self) -> Result<()> {
        if let Some(id) = &self.web_evaluation {
            return Err(crate::factory::conflict(format!(
                "the factory is already evaluating '{}' ({id})",
                self.name
            )));
        }
        self.check_not_improving()
    }

    pub(crate) fn check_not_improving(&self) -> Result<()> {
        if matches!(self.improvement, Some(ImprovementStatus::Improving)) {
            return Err(crate::factory::conflict(format!(
                "the factory is already improving '{}'",
                self.name
            )));
        }
        Ok(())
    }

    /// Clears the marker of web evaluation `id`, unless another one holds it.
    pub(crate) fn evaluation_ended(&mut self, id: &str) {
        if self.web_evaluation.as_deref() == Some(id) {
            self.web_evaluation = None;
        }
    }

    pub fn deployment_mut(&mut self, worker: &str) -> Option<&mut DeploymentRecord> {
        self.deployments.iter_mut().find(|d| d.worker == worker)
    }

    /// Records a change: who, what and why, now.
    pub fn changed(&mut self, by: &str, what: impl Into<String>, why: Option<&str>) {
        self.history.push(Change {
            at: now(),
            by: by.to_owned(),
            what: what.into(),
            why: why.map(str::to_owned),
        });
    }
}

/// Where a deployment is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeployState {
    /// Made, its worker not started yet.
    Starting,
    /// Its worker runs the release's smoke cases before it takes work.
    Canary,
    /// It takes work.
    Running,
    /// Its canary failed: it went back to the release before.
    RolledBack,
    /// Its worker is stopped: its canary failed with no release to go back to, or the
    /// agent was retired.
    Stopped,
}

impl std::fmt::Display for DeployState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(match self {
            DeployState::Starting => "starting",
            DeployState::Canary => "canary",
            DeployState::Running => "running",
            DeployState::RolledBack => "rolled-back",
            DeployState::Stopped => "stopped",
        })
    }
}

/// What a deployment's canary found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Canary {
    pub passed: bool,
    /// How many smoke cases it ran.
    pub cases: usize,
    /// The smoke cases that failed, each with why.
    #[serde(default)]
    pub failed: Vec<String>,
    /// The evaluation that ran them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluation: Option<String>,
}

/// A digital worker that runs a release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeploymentRecord {
    pub worker: String,
    pub version: String,
    pub state: DeployState,
    /// The release it ran before this one, which a failed canary goes back to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canary: Option<Canary>,
    /// The shared folders it works in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    /// How its folders followed its owner's since, oldest first (#4327): a later upgrade or
    /// rollback gives back none of it. A folder given again starts over.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub followed: Vec<FolderChange>,
    /// Its budgets, where its owner changed the release's (see [`crate::factory::deploy`]).
    #[serde(
        default,
        skip_serializing_if = "crate::factory::blueprint::Budgets::is_empty"
    )]
    pub budgets: crate::factory::blueprint::Budgets,
    /// Why its last change happened (a rollback's reason, a failed canary's cases).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// When it last changed.
    #[serde(default)]
    pub at: String,
}

impl DeploymentRecord {
    /// Whether `folder` went from it, and wasn't given again since.
    pub fn lost(&self, folder: &str) -> bool {
        !self.folders.iter().any(|f| f == folder)
            && self
                .followed
                .iter()
                .any(|c| c.folder == folder && c.how == FolderHow::Removed)
    }

    /// The most access it keeps in `folder` since its owner's was lowered there, if it was.
    pub fn most_access(&self, folder: &str) -> Option<Access> {
        self.followed
            .iter()
            .filter(|c| c.folder == folder)
            .filter_map(|c| c.access)
            .min()
    }

    /// What it gets of MCP server `name` in `folder`, which its owner's folder offers as `offer`
    /// now: without what it lost there since, even when that is offered again. None when nothing
    /// is left.
    pub fn left_of(&self, folder: &str, name: &str, mut offer: McpServer) -> Option<McpServer> {
        use crate::workiq::changes::TOOLS;
        let changes = self
            .followed
            .iter()
            .filter(|c| c.folder == folder && c.server.as_deref() == Some(name));
        for change in changes {
            let ToolsLost { lost, left } = change.tools.as_ref()?;
            if !offer.tools.is_empty() {
                offer.tools.retain(|tool| match lost.is_empty() {
                    true => left.contains(tool),
                    false => !lost.contains(tool),
                });
                // A server that lists no tools offers all it has.
                if offer.tools.is_empty() {
                    return None;
                }
            } else if left.is_empty() {
                offer.changes = false;
            } else {
                offer.tools = left.clone();
            }
        }
        if !offer.tools.is_empty() {
            let tools = &offer.tools;
            offer
                .arg_rules
                .retain(|rule| tools.iter().any(|tool| tool == rule.tool()));
            offer.changes &= tools.iter().any(|tool| TOOLS.contains(&tool.as_str()));
        }
        Some(offer)
    }

    /// Records `changes` of its folders, and returns those it took: not one of a folder it
    /// doesn't have.
    pub fn follow(&mut self, changes: &[FolderChange]) -> Vec<FolderChange> {
        let mut made = Vec::new();
        for change in changes {
            if !self.folders.contains(&change.folder) {
                continue;
            }
            if change.how == FolderHow::Removed {
                self.folders.retain(|f| *f != change.folder);
            }
            self.at = change.at.clone();
            self.followed.push(change.clone());
            made.push(change.clone());
        }
        made
    }
}

/// How a deployment's folder changed after its owner's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FolderHow {
    /// It isn't the deployment's any more.
    Removed,
    /// It is at another path.
    Moved,
    /// Its tasks may do less there.
    Narrowed,
}

/// A deployment's folder that changed after its owner's (see [`crate::workers::follow`]), or
/// was taken off its worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderChange {
    pub folder: String,
    pub how: FolderHow,
    /// What changed, in words. It never names a path.
    pub what: String,
    /// The most access its tasks have there since, when that was lowered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<Access>,
    /// The MCP server its tasks lost there, or lost tools of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// The tools of `server` they lost, when they keep others: without it, they lost the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<ToolsLost>,
    pub at: String,
}

/// The tools of an MCP server that a deployment lost in a folder (see
/// [`DeploymentRecord::left_of`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolsLost {
    /// Empty when it had all of the server's: it lost those not in `left`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lost: Vec<String>,
    /// Empty when it still has all but `lost`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<String>,
}

impl FolderChange {
    pub fn new(folder: &str, how: FolderHow, what: impl Into<String>) -> Self {
        Self {
            folder: folder.to_owned(),
            how,
            what: what.into(),
            access: None,
            server: None,
            tools: None,
            at: now(),
        }
    }
}

/// A change to an agent: who, when, what and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub at: String,
    pub by: String,
    pub what: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// A drift watch (see [`crate::factory::drift`]): when its evaluations run, how many failed
/// runs in a row open an incident, and where it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriftWatch {
    /// When its evaluations run, as schedules say it (`daily 03:00`, `every 6h`).
    pub when: String,
    /// Failed runs in a row that open an incident, 1 to 10.
    pub fail_after: u32,
    /// A paused watch runs nothing.
    pub enabled: bool,
    /// When its schedule counts from (it was set or resumed), unless it ran later.
    pub since: String,
    /// Its last run: passed, failed, or why it was skipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<DriftRun>,
    /// Failed runs in a row.
    #[serde(default)]
    pub failures: u32,
    /// The ops incident it opened, while it is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incident: Option<u64>,
    /// A due run that couldn't start (another evaluation ran): when it is tried again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<String>,
}

/// How a drift watch's run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DriftOutcome {
    /// Its evaluation passed the release's gate.
    Passed,
    /// It didn't.
    Failed,
    /// It didn't run (no deployment runs the active release, its budget is spent...).
    Skipped,
}

impl std::fmt::Display for DriftOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(match self {
            DriftOutcome::Passed => "passed",
            DriftOutcome::Failed => "failed",
            DriftOutcome::Skipped => "skipped",
        })
    }
}

/// One run of a drift watch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriftRun {
    pub at: String,
    /// The release it evaluated, and the worker it ran on.
    pub version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub worker: String,
    pub outcome: DriftOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluation: Option<String>,
    /// The runs of the agent's own cases that passed, and of the built-in attacks.
    #[serde(default)]
    pub own: report::Tally,
    #[serde(default)]
    pub adversarial: report::Tally,
    /// The cases that failed, each with why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
    /// Why it was skipped, or what its gate missed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The releases an agent's owner publishes: the peers granted the agent on the allowlist
/// see these versions in their catalog, and may import them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Publication {
    /// Released versions, newest first.
    pub versions: Vec<String>,
    pub at: String,
}

/// Where an imported agent comes from: its publisher, as this profile's allowlist names it
/// and by key, and each version imported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportOrigin {
    pub publisher: String,
    pub publisher_id: String,
    /// Newest first.
    pub versions: Vec<ImportedVersion>,
}

/// A version imported: the bundle kept under `factory/imported/`, verified.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedVersion {
    pub version: String,
    /// The publisher's manifest hash: what was imported, exactly.
    pub manifest_sha256: String,
    /// Its build's hash: a local release of exactly this build makes it active.
    pub build: String,
    pub at: String,
    /// The publisher's report was accepted instead of an evaluation here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub accepted_report: bool,
}

/// A lifecycle change as the factory's audit log keeps it (`factory/audit.jsonl`): every
/// release, sign-off, deployment, rollback, budget, deprecation and retirement, with no
/// text of any task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditLine {
    pub at: String,
    pub agent: String,
    pub by: String,
    pub what: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// One of the factory's agents, as listed.
#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    pub name: String,
    pub state: Lifecycle,
    /// Its draft's title, if it has a draft that names one.
    pub title: Option<String>,
    /// When it last changed.
    pub changed: Option<String>,
    /// Its draft, if it has one.
    pub draft: Option<Draft>,
}

/// Now, as the store writes times: RFC 3339 in UTC, to the second.
pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// How long a deleted unreleased agent can be restored (see [`FactoryStore::trash`]), as a
/// deleted conversation can.
pub const UNDO_MS: u64 = crate::develop::UNDO_MS;

/// The file in a trash folder that says whose it is.
const TRASHED_FILE: &str = "trashed.json";

/// An unreleased agent deleted with [`FactoryStore::trash`], kept for [`UNDO_MS`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trashed {
    pub name: String,
    /// When it was deleted (RFC 3339, UTC, to the millisecond).
    pub at: String,
    pub by: String,
    /// An import's publisher, whose bundles of it went to the trash too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
}

impl Trashed {
    /// When it can no longer be restored, and is removed for good.
    pub fn until(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        let at = chrono::DateTime::parse_from_rfc3339(&self.at).ok()?;
        Some(at.with_timezone(&chrono::Utc) + undo_window())
    }
}

fn undo_window() -> chrono::Duration {
    chrono::Duration::milliseconds(UNDO_MS as i64)
}

/// Paths renamed so far, to put back if a later rename fails.
#[derive(Default)]
struct Moves(Vec<(PathBuf, PathBuf)>);

impl Moves {
    fn rename(&mut self, from: &Path, to: &Path) -> Result<()> {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        rename_dir(from, to)
            .with_context(|| format!("moving {} to {}", from.display(), to.display()))?;
        self.0.push((from.to_owned(), to.to_owned()));
        Ok(())
    }

    fn undo(self) {
        for (from, to) in self.0.into_iter().rev() {
            let _ = rename_dir(&to, &from);
        }
    }
}

/// The refusal to delete an agent with releases: it is retired instead.
fn refuse_released(name: &str, state: &AgentState) -> Result<()> {
    if state.versions.is_empty() {
        return Ok(());
    }
    Err(crate::factory::conflict(format!(
        "'{name}' has releases ({}): retire it instead, so its records are kept",
        state.versions.join(", ")
    )))
}

/// The publisher of the agent whose state is `state`, if it was imported and its name can
/// name a folder.
fn publisher_of(state: &AgentState) -> Option<String> {
    let publisher = &state.imported.as_ref()?.publisher;
    validate_name(publisher).ok()?;
    Some(publisher.clone())
}

/// The lock file [`FileLock`] takes for `target`.
fn lock_file(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(".lock");
    target.with_file_name(name)
}

/// A profile's factory store.
#[derive(Debug, Clone)]
pub struct FactoryStore {
    root: PathBuf,
}

impl FactoryStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// `profile`'s store (`<profile>/factory`).
    pub fn of(profile: &Profile) -> Self {
        Self::new(profile.dir.join("factory"))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn draft_path(&self, name: &str) -> PathBuf {
        self.root.join("drafts").join(format!("{name}.json"))
    }

    fn status_path(&self, name: &str) -> PathBuf {
        self.draft_path(name).with_extension("status")
    }

    pub(crate) fn draft_status(&self, name: &str) -> Result<Option<DraftStatus>> {
        validate_agent_name(name)?;
        read_json(&self.status_path(name))
    }

    pub(crate) fn draft_jobs(&self) -> Result<Vec<String>> {
        Ok(read_dir(&self.root.join("drafts"))?
            .into_iter()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter_map(|file| file.strip_suffix(".status").map(str::to_owned))
            .filter(|name| validate_agent_name(name).is_ok())
            .collect())
    }

    pub(crate) fn check_not_drafting(&self, name: &str) -> Result<()> {
        if matches!(self.draft_status(name)?, Some(DraftStatus::Drafting)) {
            return Err(crate::factory::conflict(format!(
                "the factory is already drafting '{name}'"
            )));
        }
        Ok(())
    }

    fn check_new(&self, name: &str) -> Result<()> {
        if self.draft_path(name).try_exists()? || self.state_path(name).try_exists()? {
            return Err(crate::factory::conflict(format!(
                "the factory already has an agent or draft '{name}' (proofkin factory show {name})"
            )));
        }
        Ok(())
    }

    /// Reserve the name under the same lock as creation, without holding it across a model call.
    pub(crate) fn begin_draft(&self, name: &str) -> Result<()> {
        validate_agent_name(name)?;
        self.prepare()?;
        let _lock = FileLock::acquire(&self.state_path(name))?;
        self.check_not_drafting(name)?;
        self.check_new(name)?;
        write_json(&self.status_path(name), &DraftStatus::Drafting)
    }

    fn clear_status(&self, name: &str) -> Result<()> {
        let path = self.status_path(name);
        if path.try_exists()? {
            std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
        }
        Ok(())
    }

    /// Publish the result before releasing the name for a retry. The caller keeps `result`,
    /// to save it again after an error; a refusal means there is nothing left to finish.
    pub(crate) fn finish_draft(
        &self,
        name: &str,
        by: &str,
        result: &Result<(Draft, String)>,
        publish: impl FnOnce(&DraftStatus),
    ) -> Result<()> {
        validate_agent_name(name)?;
        let _lock = FileLock::acquire(&self.state_path(name))?;
        if !matches!(self.draft_status(name)?, Some(DraftStatus::Drafting)) {
            return Err(crate::factory::conflict(format!(
                "'{name}' is no longer being drafted"
            )));
        }
        let save = |draft: &Draft, what: &str| -> Result<()> {
            self.check_new(name)?;
            if let Some(template) = &draft.provenance.template {
                crate::factory::templates::write_fixtures(template, &self.fixtures_dir(name))
                    .context("writing its fixtures")?;
            }
            self.write_draft(name, draft, by, what)
        };
        let saved = match result {
            Ok((draft, what)) => save(draft, what).map_err(|e| format!("{e:#}")),
            Err(e) => Err(format!("{e:#}")),
        };
        match saved {
            Ok(()) => publish(&DraftStatus::Ready),
            Err(e) => {
                let failed = DraftStatus::Failed {
                    reason: crate::redact::redact(&e).0,
                };
                write_json(&self.status_path(name), &failed)?;
                publish(&failed);
            }
        }
        Ok(())
    }

    /// Dismisses agent `name`'s failed draft: what the attempt left goes, and its name is
    /// free. `false` when there is none, or an agent or draft of that name, which is deleted
    /// instead. One being drafted is refused.
    pub(crate) fn dismiss_draft(&self, name: &str) -> Result<bool> {
        if self.draft_status(name)?.is_none() {
            return Ok(false);
        }
        let _lock = FileLock::acquire(&self.state_path(name))?;
        self.check_not_drafting(name)?;
        if self.draft_path(name).try_exists()?
            || self.state_path(name).try_exists()?
            || self.draft_status(name)?.is_none()
        {
            return Ok(false);
        }
        self.clear_status(name)?;
        // Its folder holds only the attempt's fixtures, and the lock file.
        let dir = self.agent_dir(name);
        std::fs::remove_dir_all(&dir).with_context(|| format!("deleting {}", dir.display()))?;
        Ok(true)
    }

    /// The boss cannot resume a model call after a restart. Recover each name independently:
    /// an unreadable status must not strand the other jobs.
    pub fn recover_drafts(&self, failed: impl Fn(&str, &str)) -> Result<()> {
        let mut errors = Vec::new();
        for name in self.draft_jobs()? {
            if let Err(e) = self.recover_draft(&name, &failed) {
                errors.push(format!("{name}: {e:#}"));
            }
        }
        if !errors.is_empty() {
            bail!("{}", errors.join("; "));
        }
        Ok(())
    }

    fn recover_draft(&self, name: &str, failed: impl Fn(&str, &str)) -> Result<()> {
        let _lock = FileLock::acquire_for_recovery(&self.state_path(name))?;
        let Some(status) = self.draft_status(name)? else {
            return Ok(());
        };
        let state = self.state(name)?;
        if state.as_ref().is_some_and(|s| s.imported.is_some()) {
            return self.clear_status(name);
        }
        if self.draft(name)?.is_some() {
            // write_draft writes the blueprint first. Don't hide a saved draft behind
            // a failure that can't be retried because the name is now taken.
            if state.is_none() {
                let mut state = AgentState::new(name);
                state.changed(
                    "proofkin",
                    "recovered the saved draft after a restart",
                    None,
                );
                write_json(&self.state_path(name), &state)?;
            }
            return self.clear_status(name);
        }
        if matches!(status, DraftStatus::Drafting) {
            let reason = "the boss restarted while drafting this agent; try again";
            let status = DraftStatus::Failed {
                reason: reason.into(),
            };
            write_json(&self.status_path(name), &status)?;
            failed(name, reason);
        }
        Ok(())
    }

    pub fn agent_dir(&self, name: &str) -> PathBuf {
        self.root.join("agents").join(name)
    }

    pub fn state_path(&self, name: &str) -> PathBuf {
        self.agent_dir(name).join("state.json")
    }

    /// Agent `name`'s failure monitoring and its observations (see
    /// [`crate::factory::observe`]).
    pub fn monitoring_path(&self, name: &str) -> PathBuf {
        self.agent_dir(name).join("monitoring.json")
    }

    /// The folder agent `name`'s eval cases take their fixtures from.
    pub fn fixtures_dir(&self, name: &str) -> PathBuf {
        self.agent_dir(name).join("fixtures")
    }

    /// Where agent `name`'s build `hash` is kept.
    pub fn build_dir(&self, name: &str, hash: &str) -> PathBuf {
        self.agent_dir(name).join("builds").join(hash)
    }

    /// Keeps `build` by its hash and returns its folder. A build kept already is left as it
    /// is once it checks out against its hash; one that doesn't is an error naming it.
    pub fn save_build(&self, build: &Build) -> Result<PathBuf> {
        let lock = self.lock_agent(&build.agent)?;
        self.save_build_locked(&lock, build)
    }

    /// [`FactoryStore::save_build`], for a caller that holds its agent's lock.
    pub(crate) fn save_build_locked(&self, _lock: &FileLock, build: &Build) -> Result<PathBuf> {
        let dir = self.build_dir(&build.agent, &build.hash);
        if dir.exists() {
            self.build(&build.agent, &build.hash)?;
            return Ok(dir);
        }
        let builds = dir.parent().expect("a build's folder is in builds/");
        std::fs::create_dir_all(builds)
            .with_context(|| format!("creating {}", builds.display()))?;
        // Written whole, then renamed into place: a build is there complete, or not at all.
        let partial = builds.join(format!(".partial-{}", uuid::Uuid::new_v4().simple()));
        let written = (|| -> Result<()> {
            for (path, text) in &build.files {
                let file = partial.join(path);
                if let Some(parent) = file.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&file, text)?;
            }
            rename_dir(&partial, &dir)
        })();
        if written.is_err() {
            let _ = std::fs::remove_dir_all(&partial);
        }
        written.with_context(|| {
            format!(
                "keeping build {} of {} in {}",
                build.short_hash(),
                build.agent,
                builds.display()
            )
        })?;
        Ok(dir)
    }

    /// Agent `name`'s build `hash`, if it is kept, checked against its hash: one changed
    /// since it was built is an error naming its folder.
    pub fn build(&self, name: &str, hash: &str) -> Result<Option<Build>> {
        validate_agent_name(name)?;
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("{hash:?} isn't a build's hash");
        }
        let dir = self.build_dir(name, hash);
        if !dir.is_dir() {
            return Ok(None);
        }
        let mut files = std::collections::BTreeMap::new();
        read_tree(&dir, "", &mut files)?;
        let build = Build::of(name, files);
        if build.hash != hash {
            bail!(
                "{} doesn't match its hash: it was changed after it was built; remove it to build it again",
                dir.display()
            );
        }
        Ok(Some(build))
    }

    /// The hashes of agent `name`'s builds, sorted.
    pub fn builds(&self, name: &str) -> Result<Vec<String>> {
        validate_agent_name(name)?;
        let mut hashes: Vec<String> = read_dir(&self.agent_dir(name).join("builds"))?
            .into_iter()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.len() == 64 && n.bytes().all(|b| b.is_ascii_hexdigit()))
            .collect();
        hashes.sort();
        Ok(hashes)
    }

    /// Where the evaluation that runs works (see [`crate::factory::runner`]).
    pub fn evaluation_dir(&self) -> PathBuf {
        self.root.join("evaluation")
    }

    /// Takes the lock only one running evaluation holds at a time, released when dropped
    /// (or when its process ends, however it ends). Fails while another one holds it.
    pub fn lock_evaluation(&self) -> Result<EvaluationLock> {
        self.prepare()?;
        let dir = self.evaluation_dir();
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let path = dir.join("lock");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        match file.try_lock() {
            Ok(()) => Ok(EvaluationLock { file }),
            Err(std::fs::TryLockError::WouldBlock) => {
                bail!("another evaluation is running; wait for it to end, or cancel it")
            }
            Err(std::fs::TryLockError::Error(e)) => {
                Err(e).with_context(|| format!("locking {}", path.display()))
            }
        }
    }

    /// Whether an evaluation runs now, in any process.
    pub fn evaluation_running(&self) -> bool {
        let Ok(file) = std::fs::File::open(self.evaluation_dir().join("lock")) else {
            return false;
        };
        match file.try_lock() {
            Ok(()) => {
                drop(EvaluationLock { file });
                false
            }
            Err(std::fs::TryLockError::WouldBlock) => true,
            Err(std::fs::TryLockError::Error(_)) => false,
        }
    }

    pub fn evaluations_dir(&self, name: &str) -> PathBuf {
        self.agent_dir(name).join("evaluations")
    }

    pub fn evaluation_path(&self, name: &str, id: &str) -> PathBuf {
        self.evaluations_dir(name).join(format!("{id}.json"))
    }

    /// Keeps `evaluation`: its journal while it runs, its report when it ends.
    pub fn save_evaluation(&self, evaluation: &Evaluation) -> Result<()> {
        validate_agent_name(&evaluation.agent)?;
        if report::agent_of(&evaluation.id) != Some(evaluation.agent.as_str()) {
            bail!(
                "{:?} isn't an id of an evaluation of {}",
                evaluation.id,
                evaluation.agent
            );
        }
        self.prepare()?;
        write_json(
            &self.evaluation_path(&evaluation.agent, &evaluation.id),
            evaluation,
        )
    }

    /// Evaluation `id` (its agent is in its id), if it is kept. The outputs of an ended
    /// one's runs go after [`report::OUTPUT_DAYS`] days, when it is read; their hashes stay.
    pub fn evaluation(&self, id: &str) -> Result<Option<Evaluation>> {
        let agent = report::agent_of(id)
            .ok_or_else(|| anyhow::anyhow!("{id:?} isn't an evaluation's id (ev-...)"))?;
        let path = self.evaluation_path(agent, id);
        let Some(mut evaluation) = read_json::<Evaluation>(&path)? else {
            return Ok(None);
        };
        if evaluation.state != report::EvalState::Running
            && evaluation.prune_outputs(chrono::Utc::now())
        {
            write_json(&path, &evaluation)?;
        }
        Ok(Some(evaluation))
    }

    /// Agent `name`'s evaluations, newest first.
    pub fn evaluations(&self, name: &str) -> Result<Vec<Evaluation>> {
        validate_agent_name(name)?;
        let mut ids: Vec<String> = read_dir(&self.evaluations_dir(name))?
            .into_iter()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter_map(|f| f.strip_suffix(".json").map(str::to_owned))
            .filter(|id| report::agent_of(id) == Some(name))
            .collect();
        // Ids sort by when they started.
        ids.sort_by(|a, b| b.cmp(a));
        ids.iter()
            .filter_map(|id| self.evaluation(id).transpose())
            .collect()
    }

    /// Agent `name`'s draft, if it has one.
    pub fn draft(&self, name: &str) -> Result<Option<Draft>> {
        validate_agent_name(name)?;
        read_json(&self.draft_path(name))
    }

    /// Agent `name`'s lifecycle and history, if it is one of the factory's.
    pub fn state(&self, name: &str) -> Result<Option<AgentState>> {
        validate_agent_name(name)?;
        read_json(&self.state_path(name))
    }

    /// Agent `name`'s lock, for a change made of several steps.
    pub(crate) fn lock_agent(&self, name: &str) -> Result<FileLock> {
        validate_agent_name(name)?;
        self.prepare()?;
        FileLock::acquire(&self.state_path(name))
    }

    /// Reserve or finish work only on an existing agent. Publish under its lock so a retry
    /// cannot announce its start ahead of the previous result.
    pub(crate) fn web_work(
        &self,
        name: &str,
        change: impl FnOnce(&mut AgentState) -> Result<()>,
        publish: impl FnOnce(),
    ) -> Result<()> {
        validate_agent_name(name)?;
        let _lock = FileLock::acquire(&self.state_path(name))?;
        let mut state = self.state(name)?.ok_or_else(|| {
            crate::factory::not_found(format!("the factory has no agent '{name}'"))
        })?;
        change(&mut state)?;
        write_json(&self.state_path(name), &state)?;
        publish();
        Ok(())
    }

    /// Record ownership before publishing a running journal. Otherwise a restart between
    /// the two writes leaves a web evaluation indistinguishable from a resumable CLI run.
    pub(crate) fn begin_web_evaluation(
        &self,
        evaluation: &Evaluation,
        after_improvement: bool,
    ) -> Result<()> {
        let name = &evaluation.agent;
        validate_agent_name(name)?;
        let path = self.state_path(name);
        let _lock = FileLock::acquire(&path)?;
        let mut state = self.state(name)?.ok_or_else(|| {
            crate::factory::not_found(format!("the factory has no agent '{name}'"))
        })?;
        if !after_improvement {
            state.check_idle()?;
        }
        state.web_evaluation = Some(evaluation.id.clone());
        write_json(&path, &state)?;
        if let Err(e) = self.save_evaluation(evaluation) {
            state.web_evaluation = None;
            write_json(&path, &state)?;
            return Err(e);
        }
        Ok(())
    }

    /// A committed report wins over a stale running marker. Never sweep unrelated journals:
    /// the CLI and deployment workers own their own runs.
    pub fn recover_web_work(
        &self,
        owner: &Profile,
        improvement: impl Fn(&str, &ImprovementStatus),
        evaluation: impl Fn(&Evaluation),
    ) -> Result<()> {
        let mut errors = Vec::new();
        for name in self.names()? {
            let recover = || -> Result<()> {
                let Some(state) = self.state(&name)? else {
                    return Ok(());
                };
                if state.web_evaluation.is_none()
                    && !matches!(state.improvement, Some(ImprovementStatus::Improving))
                {
                    return Ok(());
                }
                let path = self.state_path(&name);
                let agent_lock = FileLock::acquire_for_recovery(&path)?;
                let Some(mut state) = self.state(&name)? else {
                    return Ok(());
                };
                if matches!(state.improvement, Some(ImprovementStatus::Improving)) {
                    let failed = ImprovementStatus::Failed {
                        reason: "the boss restarted while improving this agent; try again".into(),
                    };
                    state.improvement = Some(failed.clone());
                    write_json(&path, &state)?;
                    improvement(&name, &failed);
                }
                let Some(id) = state.web_evaluation.clone() else {
                    return Ok(());
                };
                let key = owner.identity()?;
                let ended = {
                    let _lock = self.lock_evaluation()?;
                    if report::agent_of(&id) != Some(name.as_str()) {
                        bail!("evaluation {id} does not belong to {name}");
                    }
                    if !self.evaluation_path(&name, &id).try_exists()? {
                        // Interrupted before the journal was saved or the POST accepted.
                        state.web_evaluation = None;
                        return write_json(&path, &state);
                    }
                    let ended = crate::factory::runner::fail(
                        self,
                        &id,
                        "the boss restarted while evaluating this agent; try again",
                        &owner.name,
                        &key,
                    )?;
                    crate::factory::runner::clean_interrupted(self, owner, &ended)?;
                    ended
                };
                // The marker stays until all of this is done, so a restart meanwhile recovers
                // it again. An import's release takes the agent's lock itself.
                drop(agent_lock);
                let activated =
                    crate::factory::catalog::after_evaluation(self, &owner.name, &key, &ended);
                self.web_work(
                    &name,
                    |state| {
                        state.evaluation_ended(&id);
                        Ok(())
                    },
                    || evaluation(&ended),
                )?;
                activated.context("activating the version its evaluation passed")?;
                Ok(())
            };
            if let Err(e) = recover() {
                errors.push(format!("{name}: {e:#}"));
            }
        }
        if !errors.is_empty() {
            bail!("{}", errors.join("; "));
        }
        Ok(())
    }

    /// Makes a new agent `name` from `draft`; `by` made it, as `what` says. Fails if the
    /// factory has an agent or draft of that name.
    pub fn create_draft(&self, name: &str, draft: &Draft, by: &str, what: &str) -> Result<()> {
        validate_agent_name(name)?;
        self.prepare()?;
        let _lock = FileLock::acquire(&self.state_path(name))?;
        self.check_not_drafting(name)?;
        self.check_new(name)?;
        self.write_draft(name, draft, by, what)
    }

    /// Saves `draft` as agent `name`'s draft, made or changed by `by` as `what` says
    /// (recorded in its history). A new agent starts as a draft.
    pub fn save_draft(&self, name: &str, draft: &Draft, by: &str, what: &str) -> Result<()> {
        validate_agent_name(name)?;
        self.prepare()?;
        let _lock = FileLock::acquire(&self.state_path(name))?;
        self.check_not_drafting(name)?;
        if let Some(state) = self.state(name)? {
            state.check_not_improving()?;
        }
        self.write_draft(name, draft, by, what)
    }

    /// Saves an improvement as agent `name`'s draft, as [`FactoryStore::save_draft`] does.
    /// While the web UI improves the agent, only that improvement (`reserved`) is saved, and
    /// only while its reservation stands. `keep` keeps its proposal, given the draft it
    /// replaces, under the same lock.
    pub(crate) fn save_improvement(
        &self,
        name: &str,
        draft: &Draft,
        by: &str,
        what: &str,
        reserved: bool,
        keep: impl FnOnce(Option<Draft>) -> Result<()>,
    ) -> Result<()> {
        let _lock = self.lock_agent(name)?;
        self.check_not_drafting(name)?;
        let state = self.state(name)?;
        if reserved {
            let improving =
                |s: &AgentState| matches!(s.improvement, Some(ImprovementStatus::Improving));
            if !state.as_ref().is_some_and(improving) {
                return Err(crate::factory::conflict(format!(
                    "'{name}' is no longer being improved"
                )));
            }
        } else if let Some(state) = &state {
            state.check_not_improving()?;
        }
        keep(self.draft(name)?)?;
        self.write_draft(name, draft, by, what)
    }

    /// Saves `draft` as the edit of agent `name`'s draft, as [`FactoryStore::save_draft`]
    /// does, if it still has one: an edit read before the agent was deleted is refused as not
    /// found, rather than making it again.
    pub fn edit_draft(&self, name: &str, draft: &Draft, by: &str, what: &str) -> Result<()> {
        validate_agent_name(name)?;
        self.prepare()?;
        let _lock = FileLock::acquire(&self.state_path(name))?;
        if !self.draft_path(name).exists() {
            return Err(crate::factory::not_found(format!(
                "the factory has no draft '{name}'"
            )));
        }
        if let Some(state) = self.state(name)? {
            state.check_not_improving()?;
        }
        self.write_draft(name, draft, by, what)
    }

    /// Writes the draft and its history entry; the caller holds the agent's lock.
    fn write_draft(&self, name: &str, draft: &Draft, by: &str, what: &str) -> Result<()> {
        let mut state = read_json(&self.state_path(name))?.unwrap_or_else(|| AgentState::new(name));
        write_json(&self.draft_path(name), draft)?;
        state.history.push(Change {
            at: now(),
            by: by.to_owned(),
            what: what.to_owned(),
            why: None,
        });
        write_json(&self.state_path(name), &state)?;
        self.clear_status(name)
    }

    /// Changes agent `name`'s state with `change`, under its lock, and returns it.
    pub fn update_state(
        &self,
        name: &str,
        change: impl FnOnce(&mut AgentState) -> Result<()>,
    ) -> Result<AgentState> {
        let lock = self.lock_agent(name)?;
        self.update_state_locked(&lock, name, change)
    }

    /// [`FactoryStore::update_state`], for a caller that holds the agent's lock.
    pub(crate) fn update_state_locked(
        &self,
        _lock: &FileLock,
        name: &str,
        change: impl FnOnce(&mut AgentState) -> Result<()>,
    ) -> Result<AgentState> {
        let state = self.state(name)?;
        let new = state.is_none();
        if new {
            self.check_not_drafting(name)?;
        }
        let state =
            self.change_state(name, state.unwrap_or_else(|| AgentState::new(name)), change)?;
        if new {
            self.clear_status(name)?;
        }
        Ok(state)
    }

    /// Changes `state`, agent `name`'s, with `change`, keeps it and audits what changed; the
    /// caller holds the agent's lock.
    fn change_state(
        &self,
        name: &str,
        mut state: AgentState,
        change: impl FnOnce(&mut AgentState) -> Result<()>,
    ) -> Result<AgentState> {
        let before = state.history.len();
        change(&mut state)?;
        write_json(&self.state_path(name), &state)?;
        // What changed goes to the factory's audit log too.
        for change in &state.history[before.min(state.history.len())..] {
            self.audit(&AuditLine {
                at: change.at.clone(),
                agent: name.to_owned(),
                by: change.by.clone(),
                what: change.what.clone(),
                why: change.why.clone(),
            });
        }
        Ok(state)
    }

    /// The factory's audit log: every lifecycle change of its agents, one JSON line each.
    pub fn audit_path(&self) -> PathBuf {
        self.root.join("audit.jsonl")
    }

    /// Appends `line` to the audit log; a failure is reported, never failing the change.
    pub fn audit(&self, line: &AuditLine) {
        let written = (|| -> Result<()> {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.audit_path())?;
            let mut bytes = serde_json::to_vec(line)?;
            bytes.push(b'\n');
            file.write_all(&bytes)?;
            Ok(())
        })();
        if let Err(e) = written {
            eprintln!(
                "warning: could not write {}: {e:#}",
                self.audit_path().display()
            );
        }
    }

    /// The audit log's lines about agent `name` (every agent's with `None`), oldest first.
    pub fn audit_lines(&self, name: Option<&str>) -> Result<Vec<AuditLine>> {
        let text = match std::fs::read_to_string(self.audit_path()) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => {
                return Err(e).with_context(|| format!("reading {}", self.audit_path().display()));
            }
        };
        Ok(text
            .lines()
            .filter_map(|l| serde_json::from_str::<AuditLine>(l).ok())
            .filter(|l| name.is_none_or(|n| l.agent == n))
            .collect())
    }

    /// The audit log's lines from byte `from` on (from its start if it is shorter: it began
    /// again), whole lines only, and the byte after the last: where to read next.
    pub fn audit_since(&self, from: u64) -> Result<(Vec<AuditLine>, u64)> {
        use std::io::{Read, Seek};
        let path = self.audit_path();
        let mut file = match std::fs::File::open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let len = file.metadata()?.len();
        let from = if len < from { 0 } else { from };
        file.seek(std::io::SeekFrom::Start(from))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .with_context(|| format!("reading {}", path.display()))?;
        // A line being written now is read whole next time.
        let whole = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        let lines = String::from_utf8_lossy(&bytes[..whole])
            .lines()
            .filter_map(|l| serde_json::from_str::<AuditLine>(l).ok())
            .collect();
        Ok((lines, from + whole as u64))
    }

    /// Where agent `name`'s releases are kept, a folder each.
    pub fn releases_dir(&self, name: &str) -> PathBuf {
        self.agent_dir(name).join("releases")
    }

    /// Where agent `name`'s release `version` is kept (see [`crate::factory::release`]).
    pub fn release_dir(&self, name: &str, version: &str) -> PathBuf {
        self.releases_dir(name).join(version)
    }

    /// Where release `version` of agent `name` is while another takes its place (see
    /// [`FactoryStore::save_release`]).
    pub(crate) fn replaced_dir(&self, name: &str, version: &str) -> PathBuf {
        self.releases_dir(name).join(format!(".{version}.replaced"))
    }

    /// The versions agent `name` has a release folder for, whatever their state.
    pub fn release_versions(&self, name: &str) -> Result<Vec<String>> {
        validate_agent_name(name)?;
        Ok(read_dir(&self.releases_dir(name))?
            .into_iter()
            .filter(|e| {
                e.path()
                    .join(crate::factory::release::RELEASE_FILE)
                    .is_file()
            })
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|v| v.parse::<crate::factory::release::Version>().is_ok())
            .collect())
    }

    /// Keeps a new release of agent `name` and changes its state with `change` (its
    /// version listed), both under its lock: its folder written whole from `files` (paths in
    /// it, `/`-separated), then renamed into place. Fails if `version` has a folder, unless it
    /// is a request on a smoke check, which nobody can sign off: that one is replaced, and
    /// put back if this fails. Fails as not found once the agent is gone: one deleted
    /// meanwhile isn't made again around it.
    pub fn save_release(
        &self,
        name: &str,
        version: &str,
        files: &std::collections::BTreeMap<String, Vec<u8>>,
        change: impl FnOnce(&mut AgentState) -> Result<()>,
    ) -> Result<AgentState> {
        validate_agent_name(name)?;
        self.prepare()?;
        let _lock = FileLock::acquire(&self.state_path(name))?;
        let state = read_json::<AgentState>(&self.state_path(name))?.ok_or_else(|| {
            crate::factory::not_found(format!("the factory has no agent '{name}'"))
        })?;
        let dir = self.release_dir(name, version);
        let replaces = dir.exists();
        if replaces && !crate::factory::release::waits_on_smoke_check(self, name, version) {
            bail!("{version} is already a release of {name}");
        }
        let replaced = self.replaced_dir(name, version);
        let put_back = || {
            if replaces && !dir.exists() {
                let _ = rename_dir(&replaced, &dir);
            }
        };
        let releases = self.releases_dir(name);
        std::fs::create_dir_all(&releases)
            .with_context(|| format!("creating {}", releases.display()))?;
        let partial = releases.join(format!(".partial-{}", uuid::Uuid::new_v4().simple()));
        let written = (|| -> Result<()> {
            for (path, bytes) in files {
                let file = partial.join(path);
                if let Some(parent) = file.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&file, bytes)?;
            }
            if replaces {
                if replaced.exists() {
                    std::fs::remove_dir_all(&replaced)?;
                }
                rename_dir(&dir, &replaced)?;
            }
            rename_dir(&partial, &dir)
        })();
        if written.is_err() {
            let _ = std::fs::remove_dir_all(&partial);
            put_back();
        }
        written.with_context(|| format!("keeping release {version} of {name}"))?;
        let changed = self.change_state(name, state, change);
        if changed.is_err() {
            let _ = std::fs::remove_dir_all(&dir);
            put_back();
        } else if replaced.exists() {
            let _ = std::fs::remove_dir_all(&replaced);
        }
        changed
    }

    /// Deletes agent `name`'s draft, failed draft and records (`false` if it had none), and an
    /// import's bundles. An agent with releases isn't deleted, so its records are kept: it is
    /// to be retired.
    pub fn delete(&self, name: &str) -> Result<bool> {
        validate_agent_name(name)?;
        let _lock = FileLock::acquire(&self.state_path(name))?;
        let state = read_json::<AgentState>(&self.state_path(name))?;
        if let Some(state) = &state {
            refuse_released(name, state)?;
            state.check_idle()?;
        }
        self.check_not_drafting(name)?;
        let draft = self.draft_path(name);
        let existed =
            draft.exists() || self.state_path(name).exists() || self.status_path(name).exists();
        if draft.exists() {
            std::fs::remove_file(&draft)
                .with_context(|| format!("deleting {}", draft.display()))?;
        }
        // Nothing of an import ran: its bundles go with it.
        if let Some(bundles) = state.as_ref().and_then(|s| self.bundles_dir(name, s))
            && bundles.exists()
        {
            std::fs::remove_dir_all(&bundles)
                .with_context(|| format!("deleting {}", bundles.display()))?;
        }
        self.clear_status(name)?;
        // Its folder goes too, with the lock file taking the lock made in it.
        let dir = self.agent_dir(name);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).with_context(|| format!("deleting {}", dir.display()))?;
        }
        if existed {
            self.audit(&AuditLine {
                at: now(),
                agent: name.to_owned(),
                by: "proofkin".into(),
                what: "deleted".into(),
                why: None,
            });
        }
        Ok(existed)
    }

    /// Where the bundles of agent `name` (whose state is `state`) are kept, if it was
    /// imported.
    fn bundles_dir(&self, name: &str, state: &AgentState) -> Option<PathBuf> {
        self.bundles_of(&publisher_of(state)?, name)
    }

    fn bundles_of(&self, publisher: &str, name: &str) -> Option<PathBuf> {
        validate_name(publisher).ok()?;
        Some(
            self.root
                .join(crate::factory::catalog::IMPORTED_DIR)
                .join(publisher)
                .join(name),
        )
    }

    /// The trash, where deleted unreleased agents wait for [`UNDO_MS`].
    pub fn trash_dir(&self) -> PathBuf {
        self.root.join("trash")
    }

    /// Deletes unreleased agent `name` (a draft, or an import that never became active), as
    /// `by` asks at `at`: its draft, its folder (records, builds, evaluations, history) and an
    /// import's bundles move to the trash as they are, so [`FactoryStore::restore`] can bring
    /// it back unchanged for [`UNDO_MS`]; [`FactoryStore::purge_trash`] removes it after. An
    /// agent with releases is refused (it is retired instead), as is an unknown one.
    pub fn trash(
        &self,
        name: &str,
        by: &str,
        at: chrono::DateTime<chrono::Utc>,
    ) -> Result<Trashed> {
        validate_agent_name(name)?;
        self.prepare()?;
        let lock = FileLock::acquire(&self.state_path(name))?;
        let state = read_json::<AgentState>(&self.state_path(name))?;
        if let Some(state) = &state {
            refuse_released(name, state)?;
            state.check_idle()?;
        }
        let draft = self.draft_path(name);
        if state.is_none() && !draft.exists() {
            return Err(crate::factory::not_found(format!(
                "the factory has no agent '{name}'"
            )));
        }
        let publisher = state.as_ref().and_then(publisher_of);
        let bundles = publisher.as_deref().and_then(|p| self.bundles_of(p, name));
        let trashed = Trashed {
            name: name.to_owned(),
            at: at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            by: by.to_owned(),
            publisher,
        };
        let _trash = FileLock::acquire(&self.trash_dir())?;
        let entry = self.trash_dir().join(format!(
            "{}-{}",
            at.timestamp_millis(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&entry).with_context(|| format!("creating {}", entry.display()))?;
        let mut moves = Moves::default();
        let moved = (|| -> Result<()> {
            write_json(&entry.join(TRASHED_FILE), &trashed)?;
            if draft.exists() {
                moves.rename(&draft, &entry.join("draft.json"))?;
            }
            if let Some(bundles) = bundles.as_ref().filter(|b| b.exists()) {
                moves.rename(bundles, &entry.join("bundles"))?;
            }
            self.clear_status(name)?;
            // There is one: the lock is in it.
            moves.rename(&self.agent_dir(name), &entry.join("agent"))
        })();
        if let Err(e) = moved {
            moves.undo();
            let _ = std::fs::remove_dir_all(&entry);
            return Err(e.context(format!("deleting {name}")));
        }
        // Its lock file went with its folder: it is not restored with it, and nobody else's
        // lock, taken in a folder made again meanwhile, is removed for ours.
        let _ = std::fs::remove_file(lock_file(&entry.join("agent").join("state.json")));
        std::mem::forget(lock);
        self.audit(&AuditLine {
            at: now(),
            agent: name.to_owned(),
            by: by.to_owned(),
            what: format!(
                "deleted; it can be restored for {} minutes",
                UNDO_MS / 60_000
            ),
            why: None,
        });
        Ok(trashed)
    }

    /// The trash's folders, each with what its `trashed.json` says (`None` if it has none
    /// that can be read).
    fn trashed(&self) -> Result<Vec<(PathBuf, Option<Trashed>)>> {
        Ok(read_dir(&self.trash_dir())?
            .into_iter()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .map(|p| {
                let trashed = read_json::<Trashed>(&p.join(TRASHED_FILE)).ok().flatten();
                (p, trashed)
            })
            .collect())
    }

    /// Brings agent `name`, deleted with [`FactoryStore::trash`] less than [`UNDO_MS`] before
    /// `at`, back as it was, as `by` asks. Refused if the factory has an agent of that name
    /// again.
    pub fn restore(
        &self,
        name: &str,
        by: &str,
        at: chrono::DateTime<chrono::Utc>,
    ) -> Result<Trashed> {
        validate_agent_name(name)?;
        self.prepare()?;
        let _lock = FileLock::acquire(&self.state_path(name))?;
        let _trash = FileLock::acquire(&self.trash_dir())?;
        let Some((entry, trashed)) = self
            .trashed()?
            .into_iter()
            .filter_map(|(path, t)| t.map(|t| (path, t)))
            .filter(|(_, t)| t.name == name && t.until().is_some_and(|until| at < until))
            .max_by(|(_, a), (_, b)| a.until().cmp(&b.until()))
        else {
            return Err(crate::factory::not_found(format!(
                "'{name}' wasn't deleted in the last {} minutes: there is nothing to restore",
                UNDO_MS / 60_000
            )));
        };
        let agent_dir = self.agent_dir(name);
        let lock_name = lock_file(&self.state_path(name));
        let bundles = trashed
            .publisher
            .as_deref()
            .and_then(|p| self.bundles_of(p, name));
        let again = self.draft_path(name).exists()
            || read_dir(&agent_dir)?.iter().any(|e| e.path() != lock_name)
            || bundles.as_ref().is_some_and(|b| b.exists());
        if again {
            return Err(crate::factory::conflict(format!(
                "the factory has an agent '{name}' again: delete or rename it to restore the \
                 one deleted"
            )));
        }
        self.check_not_drafting(name)?;
        let mut moves = Moves::default();
        let moved = (|| -> Result<()> {
            let draft = entry.join("draft.json");
            if draft.exists() {
                moves.rename(&draft, &self.draft_path(name))?;
            }
            for part in read_dir(&entry.join("agent"))? {
                moves.rename(&part.path(), &agent_dir.join(part.file_name()))?;
            }
            if let Some(bundles) = &bundles
                && entry.join("bundles").exists()
            {
                moves.rename(&entry.join("bundles"), bundles)?;
            }
            self.clear_status(name)?;
            Ok(())
        })();
        if let Err(e) = moved {
            moves.undo();
            return Err(e.context(format!("restoring {name}")));
        }
        // Only its trashed.json is left; if it can't go now, the trash's purge takes it.
        let _ = std::fs::remove_dir_all(&entry);
        self.audit(&AuditLine {
            at: now(),
            agent: name.to_owned(),
            by: by.to_owned(),
            what: "restored after it was deleted".into(),
            why: None,
        });
        Ok(trashed)
    }

    /// Removes for good what was deleted with [`FactoryStore::trash`] at least [`UNDO_MS`]
    /// before `at`, including what waited while Proofkin was stopped. Returns when the first
    /// of those left can go.
    pub fn purge_trash(
        &self,
        at: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<chrono::DateTime<chrono::Utc>>> {
        let dir = self.trash_dir();
        if !dir.is_dir() {
            return Ok(None);
        }
        let _trash = FileLock::acquire(&dir)?;
        let mut next: Option<chrono::DateTime<chrono::Utc>> = None;
        let mut failed = None;
        for (path, trashed) in self.trashed()? {
            // One without a readable trashed.json goes by when its folder last changed.
            let until = trashed
                .as_ref()
                .and_then(Trashed::until)
                .unwrap_or_else(|| {
                    std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .map(|t| chrono::DateTime::<chrono::Utc>::from(t) + undo_window())
                        .unwrap_or(at)
                });
            if until > at {
                next = Some(next.map_or(until, |n| n.min(until)));
                continue;
            }
            match std::fs::remove_dir_all(&path) {
                Ok(()) => {
                    if let Some(trashed) = trashed {
                        self.audit(&AuditLine {
                            at: now(),
                            agent: trashed.name,
                            by: "proofkin".into(),
                            what: "removed for good: its time to be restored ended".into(),
                            why: None,
                        });
                    }
                }
                Err(e) => {
                    failed.get_or_insert_with(|| {
                        anyhow::Error::new(e).context(format!("deleting {}", path.display()))
                    });
                }
            }
        }
        match failed {
            Some(e) => Err(e),
            None => Ok(next),
        }
    }

    /// The names of the factory's agents and drafts, sorted.
    pub fn names(&self) -> Result<Vec<String>> {
        let mut names = std::collections::BTreeSet::new();
        for entry in read_dir(&self.root.join("drafts"))? {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "json")
                && let Some(name) = path.file_stem().and_then(|s| s.to_str())
                && validate_name(name).is_ok()
            {
                names.insert(name.to_owned());
            }
        }
        for entry in read_dir(&self.root.join("agents"))? {
            if entry.path().join("state.json").is_file()
                && let Some(name) = entry.file_name().to_str()
                && validate_name(name).is_ok()
            {
                names.insert(name.to_owned());
            }
        }
        Ok(names.into_iter().collect())
    }

    /// The factory's agents, sorted by name, each with its draft.
    pub fn list(&self) -> Result<Vec<Listed>> {
        self.names()?
            .into_iter()
            .map(|name| {
                let draft = self.draft(&name)?;
                let state = self.state(&name)?;
                Ok(Listed {
                    title: draft
                        .as_ref()
                        .and_then(|d| d.blueprint.get("title"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    state: state.as_ref().map_or(Lifecycle::Draft, |s| s.state),
                    changed: state.and_then(|s| s.history.last().map(|c| c.at.clone())),
                    draft,
                    name,
                })
            })
            .collect()
    }

    /// Creates the store's folder, private to its owner.
    fn prepare(&self) -> Result<()> {
        std::fs::create_dir_all(&self.root)
            .with_context(|| format!("creating {}", self.root.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.root, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }
}

pub(crate) fn validate_agent_name(name: &str) -> Result<()> {
    validate_name(name).map_err(|_| {
        anyhow::anyhow!(
            "{name:?} can't name an agent: use letters, digits, '-', '_' and '.' (at most 64)"
        )
    })
}

pub(crate) fn read_dir(dir: &Path) -> Result<Vec<std::fs::DirEntry>> {
    match std::fs::read_dir(dir) {
        Ok(entries) => Ok(entries.flatten().collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", dir.display())),
    }
}

/// The text files under `dir`, by their `/`-separated paths below it (after `prefix`).
pub(crate) fn read_tree(
    dir: &Path,
    prefix: &str,
    files: &mut std::collections::BTreeMap<String, String>,
) -> Result<()> {
    for entry in read_dir(dir)? {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let relative = format!("{prefix}{name}");
        if entry.file_type()?.is_dir() {
            read_tree(&path, &format!("{relative}/"), files)?;
        } else {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            files.insert(relative, text);
        }
    }
    Ok(())
}

/// Renames folder `from` to `to`, trying again for a moment while Windows still holds the
/// files just written in it.
pub(crate) fn rename_dir(from: &Path, to: &Path) -> Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if tries < 20 && e.kind() == std::io::ErrorKind::PermissionDenied => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// The JSON file at `path` (`None` if there is none). One that can't be read or
/// parsed is an error naming it, so it is never written over by mistake.
pub(crate) fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    serde_json::from_str(&text).map(Some).map_err(|e| {
        anyhow::anyhow!(
            "{} is damaged ({e}): fix or remove it; it was left as it is",
            path.display()
        )
    })
}

pub(crate) fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    write_atomic(
        path,
        (serde_json::to_string_pretty(value)? + "\n").as_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn draft(title: &str) -> Draft {
        Draft {
            blueprint: json!({ "schema": crate::factory::blueprint::SCHEMA, "name": "fin", "title": title }),
            provenance: Provenance {
                source: "template".into(),
                template: Some("financial-analyst".into()),
                at: now(),
                ..Provenance::default()
            },
            tries: 0,
        }
    }

    #[test]
    fn drafts_and_their_history_survive_a_restart_and_concurrent_writers() {
        let dir = tempfile::tempdir().unwrap();
        let store = FactoryStore::new(dir.path().join("factory"));
        store
            .create_draft(
                "fin",
                &draft("v0"),
                "alice",
                "drafted from template financial-analyst",
            )
            .unwrap();
        let writers: Vec<_> = (1..=8)
            .map(|i| {
                let store = store.clone();
                std::thread::spawn(move || {
                    store
                        .save_draft(
                            "fin",
                            &draft(&format!("v{i}")),
                            "alice",
                            &format!("edit {i}"),
                        )
                        .unwrap();
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        // A new store on the same folder: as after a restart.
        let again = FactoryStore::new(dir.path().join("factory"));
        let state = again.state("fin").unwrap().unwrap();
        assert_eq!(state.state, Lifecycle::Draft);
        assert_eq!(state.history.len(), 9, "no change was lost");
        assert_eq!(
            state.history[0].what,
            "drafted from template financial-analyst"
        );
        let mut edits: Vec<&str> = state.history[1..].iter().map(|c| c.what.as_str()).collect();
        edits.sort();
        assert_eq!(
            edits,
            (1..=8).map(|i| format!("edit {i}")).collect::<Vec<_>>()
        );
        let title = again.draft("fin").unwrap().unwrap().blueprint["title"].clone();
        assert_eq!(
            title,
            json!(state.history.last().unwrap().what.replace("edit ", "v"))
        );
        assert_eq!(again.names().unwrap(), ["fin"]);
        let listed = again.list().unwrap();
        assert_eq!(listed[0].state, Lifecycle::Draft);
        assert!(listed[0].title.is_some() && listed[0].changed.is_some());
    }

    #[test]
    fn restart_recovers_a_saved_blueprint_and_releases_an_unstarted_evaluation() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(dir.path(), "alice").unwrap();
        let store = FactoryStore::of(&owner);
        store.begin_draft("fin").unwrap();
        // Interrupted between the blueprint and its state, with another job damaged.
        write_json(&store.draft_path("fin"), &draft("saved")).unwrap();
        std::fs::write(store.status_path("broken"), "{").unwrap();
        let err = store.recover_drafts(|_, _| unreachable!()).unwrap_err();
        assert!(err.to_string().contains("broken.status"));
        assert!(store.draft_status("fin").unwrap().is_none());
        assert_eq!(
            store.draft("fin").unwrap().unwrap().blueprint["title"],
            "saved"
        );
        let mut state = store.state("fin").unwrap().unwrap();
        // Interrupted between reserving the evaluation and saving its journal.
        state.web_evaluation = Some("ev-20261124-091507-fin".into());
        write_json(&store.state_path("fin"), &state).unwrap();
        store
            .recover_web_work(&owner, |_, _| unreachable!(), |_| unreachable!())
            .unwrap();
        store.state("fin").unwrap().unwrap().check_idle().unwrap();
        assert!(store.evaluations("fin").unwrap().is_empty());
    }

    #[test]
    fn a_failed_draft_is_dismissed_or_deleted_but_not_one_being_written() {
        let dir = tempfile::tempdir().unwrap();
        let store = FactoryStore::new(dir.path().join("factory"));
        let fail = |name: &str| {
            let failed = Err(anyhow::anyhow!("the model is unavailable"));
            store.finish_draft(name, "alice", &failed, |_| {}).unwrap();
        };
        store.begin_draft("fin").unwrap();
        for refused in [
            store.dismiss_draft("fin").unwrap_err(),
            store.delete("fin").unwrap_err(),
        ] {
            assert!(refused.to_string().contains("already drafting"));
        }
        fail("fin");
        assert!(store.draft_status("fin").unwrap().is_some());
        assert!(store.dismiss_draft("fin").unwrap());
        assert!(store.draft_status("fin").unwrap().is_none());
        assert!(!store.agent_dir("fin").exists());
        assert!(!store.dismiss_draft("fin").unwrap());

        store.begin_draft("fin").unwrap();
        fail("fin");
        assert!(store.delete("fin").unwrap(), "the CLI's delete");
        assert!(store.draft_status("fin").unwrap().is_none());

        // A failed status beside a real draft never takes the draft with it.
        store
            .create_draft("fin", &draft("v0"), "alice", "drafted")
            .unwrap();
        let failed = DraftStatus::Failed {
            reason: "old".into(),
        };
        write_json(&store.status_path("fin"), &failed).unwrap();
        assert!(!store.dismiss_draft("fin").unwrap());
        assert!(store.draft("fin").unwrap().is_some());
    }

    #[test]
    fn a_damaged_file_is_reported_with_its_path_and_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let store = FactoryStore::new(dir.path());
        store
            .create_draft("fin", &draft("v0"), "alice", "drafted")
            .unwrap();
        let state = store.state_path("fin");
        std::fs::write(&state, "{ not json").unwrap();
        let err = store
            .save_draft("fin", &draft("v1"), "alice", "edit")
            .unwrap_err();
        assert!(
            err.to_string().contains(&state.display().to_string()),
            "{err}"
        );
        assert!(err.to_string().contains("damaged"), "{err}");
        assert_eq!(std::fs::read_to_string(&state).unwrap(), "{ not json");
        assert_eq!(
            store.draft("fin").unwrap().unwrap().blueprint["title"],
            json!("v0"),
            "the draft wasn't changed either"
        );
        std::fs::write(store.draft_path("fin"), "[").unwrap();
        let err = store.draft("fin").unwrap_err();
        assert!(err.to_string().contains("fin.json"), "{err}");
    }

    #[test]
    fn builds_are_kept_by_hash_and_checked_when_read() {
        let dir = tempfile::tempdir().unwrap();
        let store = FactoryStore::new(dir.path().join("factory"));
        let files = [
            (
                "agent.md".to_owned(),
                "---\nname: fin\n---\nDo it.\n".to_owned(),
            ),
            ("skills/fin.x.md".to_owned(), "x\n".to_owned()),
        ]
        .into();
        let build = Build::of("fin", files);
        let kept = store.save_build(&build).unwrap();
        assert_eq!(kept, store.build_dir("fin", &build.hash));
        assert_eq!(store.save_build(&build).unwrap(), kept, "kept once");
        assert_eq!(
            store.build("fin", &build.hash).unwrap(),
            Some(build.clone())
        );
        assert_eq!(
            store.builds("fin").unwrap(),
            std::slice::from_ref(&build.hash)
        );
        assert_eq!(store.build("fin", &"0".repeat(64)).unwrap(), None);
        assert!(store.build("fin", "../x").is_err());

        std::fs::write(kept.join("skills").join("fin.x.md"), "changed\n").unwrap();
        let error = store.build("fin", &build.hash).unwrap_err().to_string();
        assert!(error.contains("doesn't match its hash"), "{error}");
        assert!(
            store.save_build(&build).is_err(),
            "a changed build is reported, never written over"
        );
        assert_eq!(
            std::fs::read_to_string(kept.join("skills").join("fin.x.md")).unwrap(),
            "changed\n"
        );
    }

    #[test]
    fn a_name_has_one_agent_and_deleting_keeps_released_ones() {
        let dir = tempfile::tempdir().unwrap();
        let store = FactoryStore::new(dir.path());
        assert!(
            store.names().unwrap().is_empty(),
            "an empty store lists nothing"
        );
        store
            .create_draft("fin", &draft("v0"), "alice", "drafted")
            .unwrap();
        let again = store
            .create_draft("fin", &draft("v1"), "alice", "drafted")
            .unwrap_err();
        assert!(again.to_string().contains("already has"), "{again}");
        assert!(
            store
                .create_draft("../x", &draft("v0"), "alice", "drafted")
                .is_err()
        );
        assert!(store.draft("a/b").is_err());

        store
            .create_draft("old", &draft("v0"), "alice", "drafted")
            .unwrap();
        store
            .update_state("old", |s| {
                s.state = Lifecycle::Active;
                s.versions.push("1.0.0".into());
                Ok(())
            })
            .unwrap();
        let kept = store.delete("old").unwrap_err();
        assert!(kept.to_string().contains("retire it instead"), "{kept}");

        assert!(store.delete("fin").unwrap());
        assert!(!store.delete("fin").unwrap());
        assert_eq!(store.names().unwrap(), ["old"]);
    }

    fn at(ms: i64) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp_millis(ms).unwrap()
    }

    /// Every file of agent `name` in `store`: its draft, its folder and an import's bundles
    /// from `bob`, by path.
    fn files_of(store: &FactoryStore, name: &str) -> std::collections::BTreeMap<String, String> {
        let mut files = std::collections::BTreeMap::new();
        if let Ok(text) = std::fs::read_to_string(store.draft_path(name)) {
            files.insert("draft".into(), text);
        }
        read_tree(&store.agent_dir(name), "agent/", &mut files).unwrap();
        let bundles = store.bundles_of("bob", name).unwrap();
        read_tree(&bundles, "bundles/", &mut files).unwrap();
        files
    }

    /// An imported draft with a build, an evaluation and a bundle from `bob`.
    fn imported_draft(store: &FactoryStore, name: &str) {
        store
            .create_draft(name, &draft("v0"), "alice", "drafted")
            .unwrap();
        store
            .save_draft(name, &draft("v1"), "alice", "edited")
            .unwrap();
        let build = Build::of(
            name,
            [("agent.md".to_owned(), "Do it.\n".to_owned())].into(),
        );
        store.save_build(&build).unwrap();
        std::fs::create_dir_all(store.evaluations_dir(name)).unwrap();
        std::fs::write(store.evaluation_path(name, "ev-1"), "{}\n").unwrap();
        store
            .update_state(name, |s| {
                s.state = Lifecycle::Imported;
                s.imported = Some(ImportOrigin {
                    publisher: "bob".into(),
                    publisher_id: "key".into(),
                    versions: Vec::new(),
                });
                s.changed("alice", "imported from bob", None);
                Ok(())
            })
            .unwrap();
        let bundle = store.bundles_of("bob", name).unwrap().join("1.0.0");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(bundle.join("manifest.json"), "{}\n").unwrap();
    }

    #[test]
    fn a_deleted_unreleased_agent_is_restored_unchanged_within_the_undo_time() {
        let dir = tempfile::tempdir().unwrap();
        let store = FactoryStore::new(dir.path().join("factory"));
        imported_draft(&store, "fin");
        let before = files_of(&store, "fin");
        assert!(before.keys().any(|k| k.starts_with("agent/builds/")));
        assert!(before.contains_key("agent/evaluations/ev-1.json"));
        assert!(before.contains_key("bundles/1.0.0/manifest.json"));

        let deleted = at(1_000_000);
        let trashed = store.trash("fin", "alice", deleted).unwrap();
        assert_eq!(
            (trashed.by.as_str(), trashed.publisher),
            ("alice", Some("bob".into()))
        );
        assert!(store.names().unwrap().is_empty(), "gone from the list");
        assert!(
            files_of(&store, "fin").is_empty(),
            "nothing of it is left in place"
        );
        assert!(!store.agent_dir("fin").exists());

        let undo = at(1_000_000 + UNDO_MS as i64 - 1);
        store.restore("fin", "alice", undo).unwrap();
        assert_eq!(
            files_of(&store, "fin"),
            before,
            "back as it was, history and all"
        );
        assert_eq!(store.names().unwrap(), ["fin"]);
        assert!(store.trashed().unwrap().is_empty(), "the trash is empty");
        let audit: Vec<_> = store
            .audit_lines(Some("fin"))
            .unwrap()
            .into_iter()
            .map(|l| (l.by, l.what))
            .collect();
        assert!(audit.contains(&(
            "alice".into(),
            "deleted; it can be restored for 10 minutes".into()
        )));
        assert!(audit.contains(&("alice".into(), "restored after it was deleted".into())));
        // Its lock didn't come back with it: it changes at once.
        store
            .save_draft("fin", &draft("v2"), "alice", "edited again")
            .unwrap();
    }

    #[test]
    fn a_deleted_agent_goes_for_good_when_its_undo_time_ends() {
        let dir = tempfile::tempdir().unwrap();
        let store = FactoryStore::new(dir.path().join("factory"));
        assert_eq!(store.purge_trash(at(0)).unwrap(), None, "no trash yet");
        imported_draft(&store, "fin");
        store
            .create_draft("later", &draft("v0"), "alice", "drafted")
            .unwrap();
        store.trash("fin", "alice", at(1_000)).unwrap();
        store.trash("later", "alice", at(5_000)).unwrap();

        let ends = at(1_000 + UNDO_MS as i64);
        assert_eq!(
            store.purge_trash(at(2_000)).unwrap(),
            Some(ends),
            "kept until its undo time ends"
        );
        assert_eq!(store.trashed().unwrap().len(), 2);
        let late = store.restore("fin", "alice", ends).unwrap_err();
        assert_eq!(
            crate::factory::refusal_kind(&late),
            Some(crate::factory::RefusalKind::NotFound)
        );
        assert_eq!(
            late.to_string(),
            "'fin' wasn't deleted in the last 10 minutes: there is nothing to restore"
        );

        assert_eq!(
            store.purge_trash(ends).unwrap(),
            Some(at(5_000 + UNDO_MS as i64)),
            "the later one waits for its own time"
        );
        let left = store.trashed().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].1.as_ref().unwrap().name, "later");
        assert!(
            files_of(&store, "fin").is_empty(),
            "nothing of it came back"
        );
        assert!(
            store
                .audit_lines(Some("fin"))
                .unwrap()
                .iter()
                .any(|l| l.what.starts_with("removed for good"))
        );
    }

    #[test]
    fn deleting_refuses_a_released_or_unknown_agent_and_restoring_a_name_taken_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = FactoryStore::new(dir.path().join("factory"));
        let kind = |e: &anyhow::Error| crate::factory::refusal_kind(e);
        let unknown = store.trash("nobody", "alice", at(0)).unwrap_err();
        assert_eq!(kind(&unknown), Some(crate::factory::RefusalKind::NotFound));
        assert_eq!(unknown.to_string(), "the factory has no agent 'nobody'");

        store
            .create_draft("old", &draft("v0"), "alice", "drafted")
            .unwrap();
        store
            .update_state("old", |s| {
                s.state = Lifecycle::Active;
                s.versions.push("1.0.0".into());
                Ok(())
            })
            .unwrap();
        let released = store.trash("old", "alice", at(0)).unwrap_err();
        assert_eq!(kind(&released), Some(crate::factory::RefusalKind::Conflict));
        assert_eq!(
            released.to_string(),
            "'old' has releases (1.0.0): retire it instead, so its records are kept"
        );
        assert!(store.draft("old").unwrap().is_some(), "kept");
        assert!(store.trashed().unwrap().is_empty());

        store
            .create_draft("fin", &draft("v0"), "alice", "drafted")
            .unwrap();
        store.trash("fin", "alice", at(0)).unwrap();
        store
            .create_draft("fin", &draft("new"), "bob", "drafted again")
            .unwrap();
        let taken = store.restore("fin", "alice", at(1)).unwrap_err();
        assert_eq!(kind(&taken), Some(crate::factory::RefusalKind::Conflict));
        assert!(
            taken.to_string().contains("has an agent 'fin' again"),
            "{taken}"
        );
        assert_eq!(
            store.draft("fin").unwrap().unwrap().blueprint["title"],
            json!("new"),
            "the new one is left as it is"
        );
        assert_eq!(
            store.trashed().unwrap().len(),
            1,
            "the deleted one still waits"
        );
    }

    #[test]
    fn an_edit_or_release_after_a_delete_is_refused_and_the_deletion_is_audited() {
        let dir = tempfile::tempdir().unwrap();
        let store = FactoryStore::new(dir.path().join("factory"));
        let kind = |e: &anyhow::Error| crate::factory::refusal_kind(e);
        store
            .create_draft("fin", &draft("v0"), "alice", "drafted")
            .unwrap();
        let before = files_of(&store, "fin");
        store.trash("fin", "alice", at(0)).unwrap();

        // An edit or a release read before the deletion lands after it: refused, and the
        // agent isn't made again, so Undo still brings it back.
        let edit = store
            .edit_draft("fin", &draft("late"), "alice", "edited")
            .unwrap_err();
        assert_eq!(kind(&edit), Some(crate::factory::RefusalKind::NotFound));
        let files = [("release.json".to_owned(), b"{}\n".to_vec())].into();
        let release = store
            .save_release("fin", "1.0.0", &files, |s| {
                s.versions.push("1.0.0".into());
                Ok(())
            })
            .unwrap_err();
        assert_eq!(kind(&release), Some(crate::factory::RefusalKind::NotFound));
        assert!(store.names().unwrap().is_empty(), "not made again");
        assert!(!store.release_dir("fin", "1.0.0").exists());
        store.restore("fin", "alice", at(1)).unwrap();
        assert_eq!(files_of(&store, "fin"), before);

        // A deletion for good is in the audit log too, read from where the last read ended,
        // so a watcher hears of an agent it never saw listed.
        let (_, end) = store.audit_since(0).unwrap();
        store
            .create_draft("brief", &draft("v0"), "alice", "drafted")
            .unwrap();
        assert!(store.delete("brief").unwrap());
        let (lines, next) = store.audit_since(end).unwrap();
        assert_eq!(
            lines
                .iter()
                .map(|l| (l.agent.as_str(), l.what.as_str()))
                .collect::<Vec<_>>(),
            [("brief", "deleted")]
        );
        assert_eq!(store.audit_since(next).unwrap(), (Vec::new(), next));
    }

    #[test]
    fn an_evaluation_lock_is_released_on_drop_even_with_a_cloned_handle() {
        let dir = tempfile::tempdir().unwrap();
        let store = FactoryStore::new(dir.path());
        let lock = store.lock_evaluation().unwrap();
        // Simulate the copy a child could hold on Unix before it runs its program.
        let inherited = lock.file.try_clone().unwrap();
        drop(lock);
        assert!(!store.evaluation_running());
        let _next = store.lock_evaluation().unwrap();
        drop(inherited);
    }
}
