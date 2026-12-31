//! Folders an agent shares with its peers. Peer tasks run only inside a shared
//! folder the owner granted to that peer; the agent's own working folder is never
//! exposed. Every profile has a built-in read-only `data` share, its own
//! `.proofkin-data/<profile>` folder, for information the owner wants peers to see.
//! Other folders (e.g. a repository for coding tasks) are shared explicitly with
//! `proofkin share add`, each with the most access any peer's task may get there.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::github::{Repo, default_host, valid_repo_slug};
use crate::llm::Access;
use crate::mcp::{ArgRule, McpServer};
use crate::plan::SquadStore;
use crate::profile::validate_name;
use crate::trust::{Own, TrustStore, TrustedPeer};

/// Name of the built-in share (the profile's `.proofkin-data` folder).
pub const DATA_SHARE: &str = "data";

/// A folder shared with peers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Share {
    pub name: String,
    pub path: PathBuf,
    /// Most a peer's task may do here, whatever the peer was granted.
    pub max_access: Access,
    /// Owner-defined commands (name -> shell command) a task may ask the runtime to
    /// run after the model, as evidence (e.g. `test` -> `cargo test`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub checks: BTreeMap<String, String>,
    /// Run each editing task in its own git worktree and branch, and commit its work.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub worktrees: bool,
    /// Editing tasks this agent may run at once in this folder (`None`: no folder limit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_limit: Option<NonZeroU32>,
    /// Owner-defined MCP servers tasks here may use (see [`crate::mcp`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp: BTreeMap<String, McpServer>,
    /// The owner's team plan for team steps peers hand this folder (see
    /// [`crate::team`]): plan text whose `{task}` is the task handed down.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<String>,
    /// Instead of `team`: this agent's model writes a team plan for each team step
    /// peers hand this folder.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub team_model: bool,
    /// With `team_model`: the owner approves each plan its model writes before it runs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub team_approval: bool,
    /// Peers with edit access may end a plan with a pull request step here: this agent
    /// pushes the branch of their tasks' work and opens the pull request with the owner's
    /// GitHub account (a linked repository shared with worktrees; see [`crate::pulls`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pull_requests: bool,
    /// With `pull_requests`: the owner approves each pull request a peer asks for before
    /// this agent opens it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pull_request_approval: bool,
    /// With `pull_requests`: the folder's checks every round on an open pull request
    /// (review, conflict and CI-fix rounds) runs, besides those its signed work ran.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pull_request_checks: Vec<String>,
    /// The folder's checks its pull requests' CI also runs (`proofkin share checks --ci`): a
    /// plan step whose work goes to a pull request may leave them to that CI, and CI-fix
    /// rounds run the folder's other checks and the failing tests CI's log names instead.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ci_checks: Vec<String>,
    /// With `pull_requests`: GitHub accounts, or Azure DevOps user names on Azure Repos,
    /// whose review comments its pull requests' review rounds act on, besides the pull
    /// request's requester and its reviewers (#1213). Other collaborators' threads wait for a
    /// person.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub review_from: Vec<String>,
    /// With `pull_requests`: in a repository without a CI workflow, its pull request steps
    /// run the folder's pull request checks on the head merged with its base, sign the
    /// record and attach it to the pull request, and the boss merges on them when they pass
    /// (#1153). Off unless the owner opts in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merge_without_ci: bool,
    /// The skill the owner saved for the repository shared here (Learn this repository, see
    /// [`crate::repo_skill`]): it goes with the model tasks here whose steps follow no skills
    /// of their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<crate::repo_skill::FolderSkill>,
}

impl Share {
    pub(crate) fn has_cargo_lock(&self) -> bool {
        let lock = crate::cargo_deps::LOCK;
        // An untracked lockfile in the shared checkout wouldn't be in the task's worktree.
        self.worktrees
            && self.path.join(lock).is_file()
            && std::process::Command::new("git")
                .arg("-C")
                .arg(&self.path)
                .args(["ls-tree", "HEAD", "--", lock])
                .output()
                .is_ok_and(|out| {
                    out.status.success()
                        && (out.stdout.starts_with(b"100644 blob ")
                            || out.stdout.starts_with(b"100755 blob "))
                })
    }
}

/// Why a task may not run the built-in check that invokes Cargo and writes to its worktree.
pub(crate) fn deps_refusal(
    access: Access,
    worktrees: bool,
    has_cargo_lock: impl FnOnce() -> bool,
) -> Option<&'static str> {
    if !worktrees {
        Some("check deps needs a repository with Cargo.lock shared with --worktrees")
    } else if !has_cargo_lock() {
        Some("check deps needs a committed Cargo.lock at the root of the repository")
    } else if access < Access::Full {
        Some("check deps runs Cargo, so it needs full access")
    } else {
        None
    }
}

/// Why a task may not run the built-in check `changed`, which runs the folder's Rust tests.
pub(crate) fn changed_refusal(access: Access) -> Option<&'static str> {
    (access < Access::Full)
        .then_some("check changed runs the folder's tests, so it needs full access")
}

/// Why a task may not run the built-in check `hooks`, which runs the repository's own hooks.
pub(crate) fn hooks_refusal(access: Access) -> Option<&'static str> {
    (access < Access::Full)
        .then_some("check hooks runs the repository's own git hooks, so it needs full access")
}

/// The repository linked to `share` among `repos`, as [`ShareInfo::repo`] names it.
pub(crate) fn repo_of(share: &Share, repos: &[Repo]) -> Option<String> {
    repos
        .iter()
        .find(|r| r.name == share.name && r.path == share.path)
        .map(|r| {
            if r.host.eq_ignore_ascii_case(default_host()) {
                r.slug.clone()
            } else {
                format!("{}/{}", r.host, r.slug)
            }
        })
}

/// The host and slug of `repo`, named as [`ShareInfo::repo`] is; none when it isn't
/// well-formed.
pub(crate) fn repo_parts(repo: &str) -> Option<(&str, &str)> {
    let (first, rest) = repo.split_once('/')?;
    let (host, slug) = if rest.contains('/') {
        if first.is_empty()
            || !first
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
        {
            return None;
        }
        (first, rest)
    } else {
        (default_host(), repo)
    };
    let on_azure =
        crate::repo_account::RepoHost::of_host(host) == crate::repo_account::RepoHost::AzureRepos;
    if on_azure {
        return crate::repo_account::valid_azure_slug(slug).then_some((host, slug));
    }
    valid_repo_slug(slug).then_some((host, slug))
}

/// What a peer learns about a share: its name, its repository, the access it would get
/// and the names of its checks and MCP servers it may use. Local paths, commands
/// and server definitions are never sent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareInfo {
    pub name: String,
    pub access: Access,
    /// A linked repository: `owner/repo` or, off github.com, `host/owner/repo`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// Its agent read which repositories its folders are linked to, so without `repo` this one
    /// is linked to none. An older agent doesn't say, and may not have read them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub links_read: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub worktrees: bool,
    /// The repository has a committed Cargo.lock in the folder's root.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cargo_lock: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<String>,
    /// What each of those MCP servers is for, in its owner's words.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp_about: BTreeMap<String, String>,
    /// The folder takes team steps: its owner wrote a team plan for them, or its
    /// agent's model writes one for each (peers learn neither which nor a plan's text).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub team: bool,
    /// The folder takes pull request steps (its owner allows them; older agents never
    /// say so, so they are never sent one).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pull_requests: bool,
    /// The folder's agent can adopt an open PR without opening one itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pull_request_takeover: bool,
    /// Its owner approves each pull request before it is opened.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pull_request_approval: bool,
    /// For a folder whose checks run Cargo: the Rust toolchain they get there, as its agent
    /// last measured it (older agents send none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolchain: Option<crate::protocol::ShareToolchain>,
    /// The tools besides Rust's its checks need (Node, package managers, Python, Go, .NET,
    /// Java, make), as its agent last found them there (older agents send none).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<crate::protocol::ShareTool>,
    /// Its checks its pull requests' CI also runs (see [`Share::ci_checks`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ci_checks: Vec<String>,
    /// For a linked repository: what GitHub answered its agent's account about it (access,
    /// or a refusal for SAML single sign-on, an IP allow list or the enterprise boundary),
    /// as its agent last checked (older agents send none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_check: Option<crate::github_policy::RepoCheck>,
    /// Editing tasks its agent runs at once in this folder (see [`Share::task_limit`]); none:
    /// no folder limit, or, without `tasks`, an older agent (one at a time, see
    /// [`ShareInfo::folder_limit`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_limit: Option<u32>,
    /// The editing tasks in it now, as its agent last reported (#1286); older agents send
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasks: Option<crate::protocol::FolderTasks>,
}

impl ShareInfo {
    /// How many editing tasks the folder runs at once: its limit, none for a folder without
    /// one, and one for an older agent that reports neither (#1286).
    pub fn folder_limit(&self) -> Option<u32> {
        match (self.task_limit, self.tasks) {
            (Some(limit), _) => Some(limit),
            (None, Some(_)) => None,
            (None, None) => Some(1),
        }
    }

    /// The editing tasks in it, running or waiting for it, besides the receiver's own: none
    /// known from an older agent.
    pub fn others_tasks(&self) -> u32 {
        self.tasks.map_or(0, |tasks| {
            (tasks.running + tasks.queued).saturating_sub(tasks.yours)
        })
    }

    pub(crate) fn repo_parts(&self) -> Option<(&str, &str)> {
        repo_parts(self.repo.as_deref()?)
    }

    /// What the boss's Peers list warns about this folder, as its agent last measured it:
    /// its Rust toolchain's warning when its Cargo checks will fail, then each tool its checks
    /// need that is missing or too old there, with the fix (see
    /// [`crate::protocol::ShareTool::report`]).
    pub fn tool_warnings(&self) -> Vec<String> {
        let rust = self.toolchain.as_ref().and_then(|t| t.warning());
        let tools = self.tools.iter().filter_map(|t| t.report());
        rust.into_iter().chain(tools).collect()
    }
}

/// `shares` with the editing tasks in each, as their agent's load last told them (#1286):
/// `folders` is none from an older agent, whose folders' tasks stay unknown.
pub(crate) fn with_tasks(
    shares: &[ShareInfo],
    folders: Option<&BTreeMap<String, crate::protocol::FolderTasks>>,
) -> Vec<ShareInfo> {
    shares
        .iter()
        .map(|share| ShareInfo {
            tasks: folders.map(|told| told.get(&share.name).copied().unwrap_or_default()),
            ..share.clone()
        })
        .collect()
}

/// How an owner offers an MCP server in a shared folder (see [`ShareStore::offer_mcp`]).
#[derive(Debug, Clone)]
pub struct McpOffer {
    pub share: String,
    /// The name tasks use for it.
    pub name: String,
    /// The least access a peer's task needs to use it.
    pub access: Access,
    /// The tools tasks may call (empty: the server's own list, else all).
    pub tools: Vec<String>,
    /// What it is for (peers see it).
    pub description: String,
    /// Rules on its tools' arguments, besides those the server comes with.
    pub arg_rules: Vec<ArgRule>,
    /// Replace a server the share offers under that name.
    pub replace: bool,
    /// Other people's peers that may use it too, by allowlist name or `#squad` (see
    /// [`McpServer::peers`]); the owner's own peers always may.
    pub peers: Vec<String>,
}

/// Parses `name=command` check definitions. A bare `e2e` runs the folder's Playwright tests
/// ([`crate::e2e::DEFAULT_COMMAND`]), and a bare `perf` its k6 load test
/// ([`crate::perf::DEFAULT_COMMAND`]).
pub fn parse_checks(defs: &[String]) -> Result<BTreeMap<String, String>> {
    let mut checks = BTreeMap::new();
    for def in defs {
        let bare = match def.trim() {
            crate::e2e::CHECK => Some(crate::e2e::DEFAULT_COMMAND),
            crate::perf::CHECK => Some(crate::perf::DEFAULT_COMMAND),
            _ => None,
        };
        if let Some(command) = bare {
            checks.insert(def.trim().to_owned(), command.to_owned());
            continue;
        }
        let (name, command) = def
            .split_once('=')
            .with_context(|| format!("check {def:?} must look like name=command"))?;
        let (name, command) = (name.trim(), command.trim());
        validate_name(name).with_context(|| format!("invalid check name {name:?}"))?;
        if command.is_empty() {
            bail!("check '{name}' has no command");
        }
        checks.insert(name.to_owned(), command.to_owned());
    }
    Ok(checks)
}

/// The checks of `defs` that [`parse_checks`] takes, and a note for each def it refuses,
/// naming the check and why. `proofkin task-checks` serves those it can and says which it left
/// out, rather than refusing to start over one (#3052); everywhere else refuses the whole list.
pub fn servable_checks(defs: &[String]) -> (BTreeMap<String, String>, Vec<String>) {
    let mut checks = BTreeMap::new();
    let mut left_out = Vec::new();
    for def in defs {
        match parse_checks(std::slice::from_ref(def)) {
            Ok(parsed) => checks.extend(parsed),
            Err(error) => {
                let note = match def.split_once('=') {
                    Some((name, _)) if validate_name(name.trim()).is_err() => {
                        format!("check {:?}: {}", name.trim(), check_name_fault(name.trim()))
                    }
                    _ => format!("{error:#}"),
                };
                left_out.push(note);
            }
        }
    }
    (checks, left_out)
}

/// Why [`validate_name`] refuses `name` as a check's name: each of its rules `name` breaks.
fn check_name_fault(name: &str) -> String {
    let mut faults = Vec::new();
    if name.is_empty() {
        faults.push("a check's name isn't empty");
    }
    if name.chars().count() > 64 {
        faults.push("a check's name has at most 64 characters");
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        faults.push("a check's name has only letters, digits, '-', '_' and '.'");
    }
    if name.starts_with('.') {
        faults.push("a check's name doesn't start with '.'");
    }
    faults.join("; ")
}

/// `checks` with their names and commands trimmed, if each is named as `--check` names one
/// and has a command.
pub fn valid_checks(checks: BTreeMap<String, String>) -> Result<BTreeMap<String, String>> {
    let mut valid = BTreeMap::new();
    for (name, command) in &checks {
        let (name, command) = (name.trim(), command.trim());
        validate_name(name).with_context(|| format!("invalid check name {name:?}"))?;
        if command.is_empty() {
            bail!("check '{name}' has no command");
        }
        valid.insert(name.to_owned(), command.to_owned());
    }
    Ok(valid)
}

/// Parses the editing task limit set by a folder's owner.
pub fn parse_task_limit(value: &str) -> Result<Option<NonZeroU32>> {
    let value = value.trim();
    if value == "any" {
        return Ok(None);
    }
    value
        .parse()
        .map(Some)
        .context("give a whole number of 1 or more, or 'any' for no folder limit")
}

/// The access a peer's task gets in a share.
pub fn effective_access(peer_grant: Access, share_max: Access) -> Access {
    peer_grant.min(share_max)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareStore {
    #[serde(default)]
    pub shares: Vec<Share>,
    /// The repositories whose pull requests this agent reviews for peers (#1127): off
    /// unless its owner opts in, per requester and repository.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reviews: Vec<crate::pulls::peer_review::ReviewOffer>,
    /// The owner was told which MCP offers stopped for other people's peers when offers
    /// became per peer (see [`ShareStore::upgrade_mcp_offers`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mcp_per_peer: bool,
}

impl ShareStore {
    /// Only the built-in read-only `data` share at `data`.
    pub fn with_data(data: PathBuf) -> Self {
        Self {
            shares: vec![Share {
                name: DATA_SHARE.into(),
                path: data,
                max_access: Access::ReadOnly,
                checks: BTreeMap::new(),
                worktrees: false,
                task_limit: None,
                mcp: BTreeMap::new(),
                team: None,
                team_model: false,
                team_approval: false,
                pull_requests: false,
                pull_request_approval: false,
                pull_request_checks: Vec::new(),
                ci_checks: Vec::new(),
                review_from: Vec::new(),
                merge_without_ci: false,
                skill: None,
            }],
            reviews: Vec::new(),
            mcp_per_peer: false,
        }
    }

    /// The owner's shares from `path` plus the built-in `data` share at `data`.
    pub fn load(path: &Path, data: PathBuf) -> Result<Self> {
        let mut store = Self::with_data(data);
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(store),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let saved: ShareStore =
            serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        store
            .shares
            .extend(saved.shares.into_iter().filter(|s| s.name != DATA_SHARE));
        store.reviews = saved.reviews;
        store.mcp_per_peer = saved.mcp_per_peer;
        // A built-in server saved before its preset needed more rules gets them.
        for server in store.shares.iter_mut().flat_map(|s| s.mcp.values_mut()) {
            if let Some(preset) = server.preset.clone() {
                server.add_rules(&preset.rules(&server.tools));
            }
        }
        Ok(store)
    }

    /// Saves the owner's shares (the built-in `data` share is implied).
    pub fn save(&self, path: &Path) -> Result<()> {
        let owned = ShareStore {
            shares: self
                .shares
                .iter()
                .filter(|s| s.name != DATA_SHARE)
                .cloned()
                .collect(),
            reviews: self.reviews.clone(),
            mcp_per_peer: self.mcp_per_peer,
        };
        crate::store::write_atomic(path, &serde_json::to_vec_pretty(&owned)?)
    }

    /// Loads the shares at `path`, changes them with `change` and saves them, holding
    /// their lock, so the web UI and the CLI never overwrite each other's changes.
    /// Returns `change`'s result and the saved shares (to give the running agent).
    pub fn update<T>(
        path: &Path,
        data: PathBuf,
        change: impl FnOnce(&mut ShareStore) -> Result<T>,
    ) -> Result<(T, ShareStore)> {
        let (out, store, ()) = Self::update_then(path, data, change, |_, _, save| save())?;
        Ok((out, store))
    }

    /// [`ShareStore::update`], with `then` to save them: it gets the shares as they were, as they
    /// are to be, and what saves those. Their lock is held however long `then` takes, so what
    /// comes before and after saving two changes happens in their order.
    pub(crate) fn update_then<T, U>(
        path: &Path,
        data: PathBuf,
        change: impl FnOnce(&mut ShareStore) -> Result<T>,
        then: impl FnOnce(&ShareStore, &ShareStore, &dyn Fn() -> Result<()>) -> Result<U>,
    ) -> Result<(T, ShareStore, U)> {
        let _lock = crate::store::KeptLock::acquire(path)?;
        let before = Self::load(path, data)?;
        let mut store = before.clone();
        let out = change(&mut store)?;
        let followed = then(&before, &store, &|| store.save(path))?;
        Ok((out, store, followed))
    }

    /// Shares `path` (an existing folder) as `name`, replacing a share of that name
    /// (its MCP servers and editing task limit are kept, and its skill if the path is the same).
    pub fn add(&mut self, name: &str, path: &Path, max_access: Access) -> Result<&Share> {
        self.add_with(name, path, max_access, BTreeMap::new(), false)
    }

    /// [`ShareStore::add`] with checks and per-task git worktrees (needs a git repository).
    pub fn add_with(
        &mut self,
        name: &str,
        path: &Path,
        max_access: Access,
        checks: BTreeMap<String, String>,
        worktrees: bool,
    ) -> Result<&Share> {
        validate_name(name).context("invalid share name")?;
        if name == DATA_SHARE {
            bail!("'{DATA_SHARE}' is the built-in share (the profile's .proofkin-data folder)");
        }
        let path = std::fs::canonicalize(path)
            .with_context(|| format!("{} is not an existing folder", path.display()))?;
        if !path.is_dir() {
            bail!("{} is not a folder", path.display());
        }
        let path = plain_path(path);
        if worktrees && !path.join(".git").exists() {
            bail!(
                "--worktrees needs a git repository; {} has no .git",
                path.display()
            );
        }
        let task_limit = self.get(name).and_then(|s| s.task_limit);
        let mcp = self.get(name).map(|s| s.mcp.clone()).unwrap_or_default();
        let team = self.get(name).and_then(|s| s.team.clone());
        let team_model = self.get(name).is_some_and(|s| s.team_model);
        let team_approval = team_model && self.get(name).is_some_and(|s| s.team_approval);
        let pull_requests = worktrees && self.get(name).is_some_and(|s| s.pull_requests);
        let pull_request_approval =
            pull_requests && self.get(name).is_some_and(|s| s.pull_request_approval);
        // Only the pull request checks the folder still offers.
        let kept = |list: Option<&Vec<String>>| -> Vec<String> {
            list.filter(|_| pull_requests)
                .map(|list| {
                    list.iter()
                        .filter(|check| offers_check(&checks, check))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        };
        let pull_request_checks = kept(self.get(name).map(|s| &s.pull_request_checks));
        let ci_checks = kept(self.get(name).map(|s| &s.ci_checks));
        let review_from = self
            .get(name)
            .filter(|_| pull_requests)
            .map(|s| s.review_from.clone())
            .unwrap_or_default();
        let merge_without_ci = pull_requests && self.get(name).is_some_and(|s| s.merge_without_ci);
        // The skill describes the repository at its path: it stays with it.
        let skill = self
            .get(name)
            .filter(|s| s.path == path)
            .and_then(|s| s.skill.clone());
        self.shares.retain(|s| s.name != name);
        self.shares.push(Share {
            name: name.to_owned(),
            path,
            max_access,
            checks,
            worktrees,
            task_limit,
            mcp,
            team,
            team_model,
            team_approval,
            pull_requests,
            pull_request_approval,
            pull_request_checks,
            ci_checks,
            review_from,
            merge_without_ci,
            skill,
        });
        Ok(self.shares.last().expect("just pushed"))
    }

    /// Limits concurrent editing tasks in `name`. `None` clears the folder's limit.
    pub fn set_task_limit(&mut self, name: &str, limit: Option<NonZeroU32>) -> Result<()> {
        if name == DATA_SHARE {
            bail!("the built-in '{DATA_SHARE}' share only takes read-only tasks");
        }
        let share = self
            .shares
            .iter_mut()
            .find(|s| s.name == name)
            .with_context(|| format!("no share named '{name}'"))?;
        share.task_limit = limit;
        Ok(())
    }

    /// Saves `skill` as the skill of share `share`, the one its model tasks follow unless their
    /// steps follow skills of their own (see [`crate::repo_skill`]); `None` stops using one.
    pub fn set_skill(
        &mut self,
        share: &str,
        skill: Option<crate::repo_skill::FolderSkill>,
    ) -> Result<()> {
        if share == DATA_SHARE && skill.is_some() {
            bail!("the built-in '{DATA_SHARE}' share can't have a skill; share a folder");
        }
        let share = self
            .shares
            .iter_mut()
            .find(|s| s.name == share)
            .with_context(|| format!("no share named '{share}'"))?;
        share.skill = skill;
        Ok(())
    }

    /// Lets peers with edit access end their plans with pull request steps in share
    /// `share` (`on`), each one opened only once the owner approves it (`approval`), or
    /// stops letting them. The folder must be shared with worktrees, as pull requests come
    /// from its tasks' branches.
    pub fn set_pull_requests(&mut self, share: &str, on: bool, approval: bool) -> Result<()> {
        if share == DATA_SHARE && on {
            bail!("the built-in '{DATA_SHARE}' share has no branches to open pull requests from");
        }
        let share = self
            .shares
            .iter_mut()
            .find(|s| s.name == share)
            .with_context(|| format!("no share named '{share}'"))?;
        if on && !share.worktrees {
            bail!(
                "'{}' isn't shared with --worktrees: pull requests come from the branches its tasks commit to",
                share.name
            );
        }
        share.pull_requests = on;
        share.pull_request_approval = on && approval;
        if !on {
            share.pull_request_checks.clear();
            share.ci_checks.clear();
            share.review_from.clear();
            share.merge_without_ci = false;
        }
        Ok(())
    }

    /// Lets the boss merge share `share`'s pull requests on the checks this agent ran when
    /// its repository has no CI workflow (`on`), or stops letting it (see
    /// [`Share::merge_without_ci`]). The folder must take pull request steps.
    pub fn set_merge_without_ci(&mut self, share: &str, on: bool) -> Result<()> {
        let share = self
            .shares
            .iter_mut()
            .find(|s| s.name == share)
            .with_context(|| format!("no share named '{share}'"))?;
        if on && !share.pull_requests {
            bail!("'{}' doesn't take pull request steps", share.name);
        }
        share.merge_without_ci = on;
        Ok(())
    }

    /// Sets the GitHub accounts, or Azure DevOps user names (`ada@example.com`) on Azure
    /// Repos, whose review comments the review rounds on share `share`'s pull requests act
    /// on, besides each pull request's requester and reviewers (see [`Share::review_from`]).
    /// None clears them.
    pub fn set_review_from(&mut self, share: &str, logins: &[String]) -> Result<()> {
        let share = self
            .shares
            .iter_mut()
            .find(|s| s.name == share)
            .with_context(|| format!("no share named '{share}'"))?;
        if !share.pull_requests && !logins.is_empty() {
            bail!("'{}' doesn't take pull request steps", share.name);
        }
        let mut kept: Vec<String> = Vec::new();
        for login in logins {
            let login = login.trim().trim_start_matches('@');
            if !crate::github::login_ok(login) && !crate::repo_account::azure_user_ok(login) {
                bail!("'{login}' isn't a GitHub login or an Azure DevOps user name");
            }
            if !kept.iter().any(|k| k.eq_ignore_ascii_case(login)) {
                kept.push(login.to_owned());
            }
        }
        share.review_from = kept;
        Ok(())
    }

    /// Sets the checks every round on an open pull request in share `share` runs, besides
    /// those its signed work ran; each must be one of the folder's checks. None clears them.
    pub fn set_pull_request_checks(&mut self, share: &str, checks: &[String]) -> Result<()> {
        let share = self
            .shares
            .iter_mut()
            .find(|s| s.name == share)
            .with_context(|| format!("no share named '{share}'"))?;
        if !share.pull_requests && !checks.is_empty() {
            bail!("'{}' doesn't take pull request steps", share.name);
        }
        share.pull_request_checks = offered_checks(share, checks)?;
        Ok(())
    }

    /// Sets the checks of share `share` its pull requests' CI also runs (see
    /// [`Share::ci_checks`]); each must be one of the folder's checks. None clears them.
    pub fn set_ci_checks(&mut self, share: &str, checks: &[String]) -> Result<()> {
        let share = self
            .shares
            .iter_mut()
            .find(|s| s.name == share)
            .with_context(|| format!("no share named '{share}'"))?;
        if !share.pull_requests && !checks.is_empty() {
            bail!("'{}' doesn't take pull request steps", share.name);
        }
        share.ci_checks = offered_checks(share, checks)?;
        Ok(())
    }

    /// Replaces the checks of share `share` with `checks`, as its owner kept, edited or
    /// dropped them (#1152); each named as `--check` names one, with a command. Its pull
    /// request rounds and its CI keep only the checks it still offers.
    pub fn set_checks(&mut self, share: &str, checks: BTreeMap<String, String>) -> Result<()> {
        if share == DATA_SHARE {
            bail!("the built-in '{DATA_SHARE}' share runs no checks; share a folder");
        }
        let checks = valid_checks(checks)?;
        let share = self
            .shares
            .iter_mut()
            .find(|s| s.name == share)
            .with_context(|| format!("no share named '{share}'"))?;
        share
            .pull_request_checks
            .retain(|name| offers_check(&checks, name));
        share.ci_checks.retain(|name| offers_check(&checks, name));
        share.checks = checks;
        Ok(())
    }

    /// Sets the team plan of share `share`, in place of team plans its model writes; the
    /// plan must be valid (see [`crate::team::validate_template`]). `None` stops the
    /// folder taking team steps (neither kind of plan).
    pub fn set_team(&mut self, share: &str, plan: Option<String>) -> Result<()> {
        if share == DATA_SHARE && plan.is_some() {
            bail!("the built-in '{DATA_SHARE}' share can't have a team plan; share a folder");
        }
        if let Some(text) = &plan {
            crate::team::validate_template(text)?;
        }
        let share = self
            .shares
            .iter_mut()
            .find(|s| s.name == share)
            .with_context(|| format!("no share named '{share}'"))?;
        share.team = plan;
        share.team_model = false;
        share.team_approval = false;
        Ok(())
    }

    /// Lets share `share` take team steps whose team plan this agent's model writes for
    /// each one, in place of a written plan; with `approval` the owner approves each plan
    /// before it runs.
    pub fn set_team_model(&mut self, share: &str, approval: bool) -> Result<()> {
        if share == DATA_SHARE {
            bail!("the built-in '{DATA_SHARE}' share can't have a team plan; share a folder");
        }
        let share = self
            .shares
            .iter_mut()
            .find(|s| s.name == share)
            .with_context(|| format!("no share named '{share}'"))?;
        share.team = None;
        share.team_model = true;
        share.team_approval = approval;
        Ok(())
    }

    /// Offers MCP server `server` as `name` to tasks in share `share`, replacing a
    /// server of that name.
    pub fn add_mcp(&mut self, share: &str, name: &str, server: McpServer) -> Result<()> {
        if share == DATA_SHARE {
            bail!("the built-in '{DATA_SHARE}' share can't offer MCP servers; share a folder");
        }
        server.validate(name)?;
        let share = self
            .shares
            .iter_mut()
            .find(|s| s.name == share)
            .with_context(|| format!("no share named '{share}'"))?;
        share.mcp.insert(name.to_owned(), server);
        Ok(())
    }

    /// Offers the server `make` returns for the share's folder as `offer.name`, with
    /// the offer's access, tools (none: the server's own list), description and argument
    /// rules (added to the server's own). Fails if the share offers that name already,
    /// unless `offer.replace`, or if a rule is on a tool the server doesn't offer.
    pub fn offer_mcp(
        &mut self,
        offer: &McpOffer,
        make: impl FnOnce(&Path) -> Result<McpServer>,
    ) -> Result<McpServer> {
        let share = self
            .get(&offer.share)
            .with_context(|| format!("no share named '{}'", offer.share))?;
        if !offer.replace && share.mcp.contains_key(&offer.name) {
            bail!(
                "'{}' already offers an MCP server named '{}': pick another name, or change that one",
                offer.share,
                offer.name
            );
        }
        let mut server = make(&share.path)?;
        server.access = offer.access;
        if !offer.tools.is_empty() {
            server.tools = offer.tools.clone();
        }
        server.description = offer.description.trim().to_owned();
        server.add_rules(&offer.arg_rules);
        server.peers = parse_mcp_peers(&offer.peers)?;
        server.validate(&offer.name)?;
        server.check_rules_on_allowed_tools(&offer.name)?;
        // The first offer of a store has no older offers to tell the owner about.
        if self.shares.iter().all(|s| s.mcp.is_empty()) {
            self.mcp_per_peer = true;
        }
        self.add_mcp(&offer.share, &offer.name, server.clone())?;
        Ok(server)
    }

    /// Changes MCP server `name` offered in `share` with `change`; the result must
    /// still be valid.
    pub fn edit_mcp(
        &mut self,
        share: &str,
        name: &str,
        change: impl FnOnce(&mut McpServer) -> Result<()>,
    ) -> Result<()> {
        let server = self
            .shares
            .iter_mut()
            .find(|s| s.name == share)
            .with_context(|| format!("no share named '{share}'"))?
            .mcp
            .get_mut(name)
            .with_context(|| format!("'{share}' offers no MCP server named '{name}'"))?;
        let mut changed = server.clone();
        change(&mut changed)?;
        // A built-in server's tools keep the rules they need.
        if let Some(preset) = changed.preset.clone() {
            changed.add_rules(&preset.rules(&changed.tools));
        }
        changed.validate(name)?;
        *server = changed;
        Ok(())
    }

    /// Sets the other people's peers (allowlist names or `#squad`s) that may use MCP server
    /// `name` in `share`, besides the owner's own peers; none: only the owner's own.
    pub fn set_mcp_peers(&mut self, share: &str, name: &str, peers: &[String]) -> Result<()> {
        let peers = parse_mcp_peers(peers)?;
        self.edit_mcp(share, name, |server| {
            server.peers = peers;
            Ok(())
        })
    }

    /// The first time it runs since MCP offers became per peer (#1210): marks the shares as
    /// told, and says which offers stopped for other people's peers (not the owner's own, as
    /// [`TrustStore::owns`] tells it with `own`), one line each (`share/server: peer (login,
    /// when typed), …`). Afterwards, or when none stopped, nothing.
    pub fn upgrade_mcp_offers(&mut self, trust: &TrustStore, own: &Own) -> Vec<String> {
        if self.mcp_per_peer {
            return Vec::new();
        }
        self.mcp_per_peer = true;
        let mut stopped = Vec::new();
        for share in &self.shares {
            for (name, server) in share.mcp.iter().filter(|(_, s)| s.peers.is_empty()) {
                let people: Vec<String> = trust
                    .peers
                    .iter()
                    .filter(|p| p.can_delegate && p.shares.contains(&share.name))
                    .filter(|p| server.offered(effective_access(p.access, share.max_access)))
                    .filter_map(|p| trust.other_person_label(own, &p.id))
                    .collect();
                if !people.is_empty() {
                    stopped.push(format!("{}/{name}: {}", share.name, people.join(", ")));
                }
            }
        }
        stopped
    }

    /// Stops offering MCP server `name` in share `share`; whether it was offered.
    pub fn remove_mcp(&mut self, share: &str, name: &str) -> Result<bool> {
        let share = self
            .shares
            .iter_mut()
            .find(|s| s.name == share)
            .with_context(|| format!("no share named '{share}'"))?;
        Ok(share.mcp.remove(name).is_some())
    }

    pub fn remove(&mut self, name: &str) -> Result<bool> {
        if name == DATA_SHARE {
            bail!("the built-in '{DATA_SHARE}' share can't be removed");
        }
        let before = self.shares.len();
        self.shares.retain(|s| s.name != name);
        Ok(self.shares.len() != before)
    }

    pub fn get(&self, name: &str) -> Option<&Share> {
        self.shares.iter().find(|s| s.name == name)
    }

    /// Shares among `granted` names, with the access a peer granted `grant` gets.
    pub fn visible(&self, granted: &[String], grant: Access) -> Vec<ShareInfo> {
        self.visible_with_repos(granted, grant, &[], |_| true)
    }

    /// [`ShareStore::visible`] with the folders' linked repositories, listing only the MCP
    /// servers `uses` lets the peer use (see [`mcp_usable_by`]).
    pub(crate) fn visible_with_repos(
        &self,
        granted: &[String],
        grant: Access,
        repos: &[Repo],
        uses: impl Fn(&McpServer) -> bool,
    ) -> Vec<ShareInfo> {
        self.shares
            .iter()
            .filter(|s| granted.contains(&s.name))
            .map(|s| {
                let access = effective_access(grant, s.max_access);
                let offered: Vec<(&String, &McpServer)> = s
                    .mcp
                    .iter()
                    .filter(|(_, server)| server.offered(access) && uses(server))
                    .collect();
                let repo = repo_of(s, repos);
                ShareInfo {
                    name: s.name.clone(),
                    access,
                    pull_request_takeover: repo.is_some() && s.pull_requests && s.worktrees,
                    repo,
                    // The agent says when it could read them (see `Inner::shares_for`).
                    links_read: false,
                    checks: s.checks.keys().cloned().collect(),
                    worktrees: s.worktrees,
                    cargo_lock: s.has_cargo_lock(),
                    mcp: offered.iter().map(|(name, _)| (*name).clone()).collect(),
                    mcp_about: offered
                        .iter()
                        .filter(|(_, server)| !server.description.is_empty())
                        .map(|(name, server)| ((*name).clone(), server.description.clone()))
                        .collect(),
                    team: s.team.is_some() || s.team_model,
                    pull_requests: s.pull_requests && s.worktrees,
                    pull_request_approval: s.pull_requests
                        && s.worktrees
                        && s.pull_request_approval,
                    // The agent adds what it measured (see [`crate::setup::Toolchains`]).
                    toolchain: None,
                    // And the other tools its checks need (see `crate::check_tools`).
                    tools: Vec::new(),
                    ci_checks: if s.pull_requests && s.worktrees {
                        s.ci_checks.clone()
                    } else {
                        Vec::new()
                    },
                    // The agent adds what GitHub answered (see `watch_github_policy`).
                    github_check: None,
                    task_limit: s.task_limit.map(NonZeroU32::get),
                    // The agent adds its tasks there (see `Inner::shares_for`).
                    tasks: None,
                }
            })
            .collect()
    }
}

/// [`mcp_as_you`] with `profile`'s allowlist, squads and owner's own (see [`Own::of`]).
pub fn profile_mcp_as_you(
    profile: &crate::profile::Profile,
    server: &str,
    peers: &[String],
    before: &[String],
) -> Result<Vec<String>> {
    let squads = SquadStore::load(&profile.squads_path())?;
    mcp_as_you(
        server,
        peers,
        before,
        &profile.trust()?,
        &Own::of(profile),
        &squads,
    )
}

/// Runs [`ShareStore::upgrade_mcp_offers`] on `profile`'s shares, once: what the feed says
/// of the offers that stopped for other people's peers, if any did.
pub fn upgrade_profile_mcp_offers(profile: &crate::profile::Profile) -> Result<Option<String>> {
    if !profile.shares_path().exists() || profile.shares()?.mcp_per_peer {
        return Ok(None);
    }
    let trust = profile.trust()?;
    let own = Own::of(profile);
    let (stopped, _) =
        profile.update_shares(|shares| Ok(shares.upgrade_mcp_offers(&trust, &own)))?;
    if stopped.is_empty() {
        return Ok(None);
    }
    Ok(Some(format!(
        "MCP servers run with your accounts, so they now reach other people's peers only where \
         you name them. These stopped for other people's peers: {}. To let one use a server \
         again, name it: proofkin mcp peers <folder> <server> <peer> --add --profile {}, or \
         under the folder's MCP servers in the web UI.",
        stopped.join("; "),
        profile.name
    )))
}

/// Whether a folder with owner-defined `checks` offers check `name` (its own, or a
/// built-in one).
fn offers_check(checks: &BTreeMap<String, String>, name: &str) -> bool {
    checks.contains_key(name) || crate::spec::is_built_in(name)
}

/// The other people's peers an MCP offer names (see [`McpServer::peers`]): allowlist names
/// or `#squad`s, each trimmed and once; blanks are left out. `#any` is refused: every peer
/// would get the owner's credentials without the owner naming them.
pub fn parse_mcp_peers(names: &[String]) -> Result<Vec<String>> {
    let mut peers: Vec<String> = Vec::new();
    for name in names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
        match name.strip_prefix('#') {
            Some(squad) if squad == crate::plan::ANY_SQUAD => bail!(
                "#{squad} can't use an MCP server: it runs as you, so name the peers or squads \
                 that may use it"
            ),
            Some(squad) if !crate::profile::name_ok(squad) => bail!(
                "{name:?} isn't a squad's name: squad names use letters, digits, '-', '_' \
                 or '.'"
            ),
            None if !crate::profile::name_ok(name) => bail!(
                "{name:?} isn't a peer's name: peer names use letters, digits, '-', '_' or '.'"
            ),
            _ => {}
        }
        if !peers.iter().any(|p| p == name) {
            peers.push(name.to_owned());
        }
    }
    Ok(peers)
}

/// Whether `names` (allowlist names or `#squad`s) name peer `peer`, itself or through one of
/// `squads`.
fn names_peer(names: &[String], peer: &str, squads: &SquadStore) -> bool {
    names.iter().any(|name| match name.strip_prefix('#') {
        Some(squad) => squads
            .get(squad)
            .is_some_and(|s| s.members.iter().any(|m| m == peer)),
        None => name == peer,
    })
}

/// Whether `peer`'s tasks may use MCP server `server`, which runs with its owner's
/// credentials: the owner's own peers (as [`TrustStore::owns`] tells it on allowlist `trust`
/// with `own`) may; another person's peer only when the offer names it, or a squad it is in.
pub fn mcp_usable_by(
    server: &McpServer,
    peer: &TrustedPeer,
    trust: &TrustStore,
    own: &Own,
    squads: &SquadStore,
) -> bool {
    trust.owns(own, &peer.id) || names_peer(&server.peers, &peer.name, squads)
}

/// What the owner confirms before MCP server `server` names `peers` (as [`parse_mcp_peers`]
/// takes them) in place of `before`: one sentence for each other person's peer it would newly
/// reach, `<peer> (<login>, when typed) can use <server> as you`. None: it reaches no one new
/// but the owner's own peers (see [`TrustStore::owns`]). A newly named name that is neither a
/// peer on the allowlist nor a squad is refused.
pub fn mcp_as_you(
    server: &str,
    peers: &[String],
    before: &[String],
    trust: &TrustStore,
    own: &Own,
    squads: &SquadStore,
) -> Result<Vec<String>> {
    let peers = parse_mcp_peers(peers)?;
    for name in peers.iter().filter(|n| !before.contains(n)) {
        match name.strip_prefix('#') {
            Some(squad) if squads.get(squad).is_none() => {
                bail!("there is no squad named #{squad} (proofkin squad list)")
            }
            None if trust.get_by_name(name).is_none() => {
                bail!("there is no peer named '{name}' on your allowlist")
            }
            _ => {}
        }
    }
    Ok(trust
        .peers
        .iter()
        .filter(|p| names_peer(&peers, &p.name, squads) && !names_peer(before, &p.name, squads))
        .filter_map(|p| {
            trust
                .other_person_label(own, &p.id)
                .map(|person| format!("{person} can use {server} as you"))
        })
        .collect())
}

/// `checks`, trimmed and each once, if `share` offers each of them.
fn offered_checks(share: &Share, checks: &[String]) -> Result<Vec<String>> {
    let mut named: Vec<String> = Vec::new();
    for check in checks.iter().map(|c| c.trim()).filter(|c| !c.is_empty()) {
        if !offers_check(&share.checks, check) {
            let offered = share.checks.keys().cloned().collect::<Vec<_>>();
            bail!(
                "'{}' has no check named '{check}' (its checks: {})",
                share.name,
                if offered.is_empty() {
                    "none".to_owned()
                } else {
                    offered.join(", ")
                }
            );
        }
        if !named.iter().any(|n| n == check) {
            named.push(check.to_owned());
        }
    }
    Ok(named)
}

/// `C:\x` instead of Windows' verbatim `\\?\C:\x` from `canonicalize`, for display.
pub(crate) fn plain_path(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_e2e_check_runs_the_folders_playwright_tests() {
        let checks = parse_checks(&["e2e".into(), "test=cargo test".into()]).unwrap();
        assert_eq!(checks["e2e"], crate::e2e::DEFAULT_COMMAND);
        assert_eq!(checks["test"], "cargo test");
        assert!(parse_checks(&["lint".into()]).is_err());
    }

    #[test]
    fn a_bare_perf_check_runs_the_folders_k6_load_test() {
        let checks = parse_checks(&["perf".into(), "bench=cargo bench".into()]).unwrap();
        assert_eq!(checks["perf"], crate::perf::DEFAULT_COMMAND);
        assert_eq!(checks["bench"], "cargo bench");
    }

    /// Issue #3052: task-checks serves the checks it can and names each it leaves out, and why;
    /// a folder's checks are still refused whole for such a name. A name it refuses says
    /// which of [`validate_name`]'s rules it breaks.
    #[test]
    fn task_checks_leave_out_a_check_they_cant_serve_where_other_parsing_refuses_it() {
        let long = "a".repeat(65);
        let defs: Vec<String> = [
            "failing tests=cargo test",
            "test=cargo test",
            "lint",
            "fmt=",
            ".lint=cargo clippy",
            "=cargo test",
            format!("{long}=cargo test").as_str(),
            format!("{}=cargo test", "a".repeat(64)).as_str(),
        ]
        .map(str::to_owned)
        .into();
        let (checks, left_out) = servable_checks(&defs);
        assert_eq!(
            checks,
            BTreeMap::from([
                ("test".to_owned(), "cargo test".to_owned()),
                ("a".repeat(64), "cargo test".to_owned()),
            ])
        );
        assert_eq!(
            left_out,
            [
                "check \"failing tests\": a check's name has only letters, digits, '-', '_' and '.'",
                "check \"lint\" must look like name=command",
                "check 'fmt' has no command",
                "check \".lint\": a check's name doesn't start with '.'",
                "check \"\": a check's name isn't empty",
                format!("check {long:?}: a check's name has at most 64 characters").as_str(),
            ]
        );
        assert!(parse_checks(&defs[..2]).is_err());
        let named = BTreeMap::from([("failing tests".to_owned(), "cargo test".to_owned())]);
        assert!(valid_checks(named).is_err());
    }

    #[test]
    fn older_share_info_has_no_repository() {
        let old = serde_json::json!({"name": "notes", "access": "read-only"});
        let share: ShareInfo = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(share.repo, None);
        assert!(!share.cargo_lock);
        assert_eq!(serde_json::to_value(&share).unwrap(), old);
    }

    /// Issue #1286: a peer reports each folder's task limit, and its load report the tasks
    /// in each; a folder without a limit runs any number. An older peer reports neither:
    /// each of its folders counts as one task at a time, none known but the boss's own.
    #[test]
    fn peers_report_each_folders_task_limit_and_tasks_and_older_ones_count_as_one() {
        use crate::protocol::FolderTasks;
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("app");
        std::fs::create_dir_all(&repo).unwrap();
        let mut store = ShareStore::with_data(dir.path().join("data"));
        store.add("app", &repo, Access::WorkspaceWrite).unwrap();
        let granted = ["app".to_owned()];
        assert_eq!(store.visible(&granted, Access::Full)[0].task_limit, None);
        store.set_task_limit("app", NonZeroU32::new(1)).unwrap();
        let seen = store.visible(&granted, Access::Full);
        assert_eq!(seen[0].task_limit, Some(1));

        let told = BTreeMap::from([(
            "app".to_owned(),
            FolderTasks {
                running: 1,
                queued: 1,
                yours: 1,
            },
        )]);
        let busy = &with_tasks(&seen, Some(&told))[0];
        assert_eq!((busy.folder_limit(), busy.others_tasks()), (Some(1), 1));
        let unlimited = ShareInfo {
            task_limit: None,
            ..busy.clone()
        };
        assert_eq!(unlimited.folder_limit(), None, "no limit: any number");
        let quiet = &with_tasks(&seen, Some(&BTreeMap::new()))[0];
        assert_eq!(quiet.tasks, Some(FolderTasks::default()));

        let old = serde_json::json!({"name": "app", "access": "full"});
        let older: ShareInfo = serde_json::from_value(old.clone()).unwrap();
        let older = &with_tasks(&[older], None)[0];
        assert_eq!((older.folder_limit(), older.others_tasks()), (Some(1), 0));
        assert_eq!(serde_json::to_value(older).unwrap(), old);
    }

    #[test]
    fn only_folders_with_worktrees_take_pull_request_steps() {
        let dir = tempfile::tempdir().unwrap();
        let (repo, plain) = (dir.path().join("repo"), dir.path().join("plain"));
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&plain).unwrap();
        let mut store = ShareStore::with_data(dir.path().join("data"));
        store
            .add_with("repo", &repo, Access::WorkspaceWrite, BTreeMap::new(), true)
            .unwrap();
        store.add("plain", &plain, Access::WorkspaceWrite).unwrap();
        let refused = store.set_pull_requests("plain", true, false).unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("isn't shared with --worktrees")
        );
        assert!(store.set_pull_requests(DATA_SHARE, true, false).is_err());
        store.set_pull_requests("repo", true, false).unwrap();
        let seen = &store.visible(&["repo".to_owned()], Access::Full)[0];
        assert!(seen.pull_requests && !seen.pull_request_approval);
        // Its owner may approve each one first; stopping them stops that too.
        store.set_pull_requests("repo", true, true).unwrap();
        assert!(store.visible(&["repo".to_owned()], Access::Full)[0].pull_request_approval);
        // Shared again, it keeps taking them, unless it no longer has worktrees.
        store
            .add_with("repo", &repo, Access::Full, BTreeMap::new(), true)
            .unwrap();
        let kept = store.get("repo").unwrap();
        assert!(kept.pull_requests && kept.pull_request_approval);
        store
            .add_with("repo", &repo, Access::Full, BTreeMap::new(), false)
            .unwrap();
        let plain = store.get("repo").unwrap();
        assert!(!plain.pull_requests && !plain.pull_request_approval);
        store
            .add_with("repo", &repo, Access::Full, BTreeMap::new(), true)
            .unwrap();
        store.set_pull_requests("repo", true, true).unwrap();
        store.set_pull_requests("repo", false, true).unwrap();
        assert!(!store.get("repo").unwrap().pull_request_approval);
    }

    #[test]
    fn merging_without_ci_is_opt_in_and_needs_pull_request_steps() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let mut store = ShareStore::with_data(dir.path().join("data"));
        store
            .add_with("repo", &repo, Access::Full, BTreeMap::new(), true)
            .unwrap();
        let refused = store.set_merge_without_ci("repo", true).unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("doesn't take pull request steps")
        );
        store.set_pull_requests("repo", true, false).unwrap();
        assert!(!store.get("repo").unwrap().merge_without_ci);
        store.set_merge_without_ci("repo", true).unwrap();
        // Shared again, it keeps it; it ends with the folder's pull request steps.
        store
            .add_with("repo", &repo, Access::Full, BTreeMap::new(), true)
            .unwrap();
        assert!(store.get("repo").unwrap().merge_without_ci);
        store.set_pull_requests("repo", false, false).unwrap();
        assert!(!store.get("repo").unwrap().merge_without_ci);
    }

    #[test]
    fn pull_request_checks_are_the_folders_own_and_can_be_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let mut store = ShareStore::with_data(dir.path().join("data"));
        let checks: BTreeMap<String, String> = ["fmt", "clippy", "claims"]
            .into_iter()
            .map(|name| (name.to_owned(), format!("run {name}")))
            .collect();
        store
            .add_with("repo", &repo, Access::Full, checks.clone(), true)
            .unwrap();
        let names = |list: &[&str]| list.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        // Only a folder taking pull request steps has them.
        assert!(
            store
                .set_pull_request_checks("repo", &names(&["fmt"]))
                .is_err()
        );
        store.set_pull_requests("repo", true, false).unwrap();
        store
            .set_pull_request_checks("repo", &names(&["fmt", " claims", "fmt", ""]))
            .unwrap();
        assert_eq!(
            store.get("repo").unwrap().pull_request_checks,
            ["fmt", "claims"]
        );
        // An unknown name is refused, and the checks stay as they were.
        let refused = store
            .set_pull_request_checks("repo", &names(&["fmt", "test"]))
            .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "'repo' has no check named 'test' (its checks: claims, clippy, fmt)"
        );
        assert_eq!(
            store.get("repo").unwrap().pull_request_checks,
            ["fmt", "claims"]
        );
        // Sharing it again keeps those it still offers.
        let fewer: BTreeMap<_, _> = checks.into_iter().filter(|(n, _)| n != "claims").collect();
        store
            .add_with("repo", &repo, Access::Full, fewer, true)
            .unwrap();
        assert_eq!(store.get("repo").unwrap().pull_request_checks, ["fmt"]);
        store.set_pull_request_checks("repo", &[]).unwrap();
        assert!(store.get("repo").unwrap().pull_request_checks.is_empty());
        store
            .set_pull_request_checks("repo", &names(&["clippy"]))
            .unwrap();
        store.set_pull_requests("repo", false, false).unwrap();
        assert!(store.get("repo").unwrap().pull_request_checks.is_empty());
    }

    #[test]
    fn a_folders_ci_checks_are_its_own_shown_to_peers_and_kept_when_shared_again() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let mut store = ShareStore::with_data(dir.path().join("data"));
        let checks: BTreeMap<String, String> = ["fmt", "test", "claims"]
            .into_iter()
            .map(|name| (name.to_owned(), format!("run {name}")))
            .collect();
        store
            .add_with("repo", &repo, Access::Full, checks.clone(), true)
            .unwrap();
        let names = |list: &[&str]| list.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        // Only a folder taking pull request steps has a CI that runs them.
        assert!(store.set_ci_checks("repo", &names(&["claims"])).is_err());
        store.set_pull_requests("repo", true, false).unwrap();
        store
            .set_ci_checks("repo", &names(&["claims", " test", "claims"]))
            .unwrap();
        assert_eq!(store.get("repo").unwrap().ci_checks, ["claims", "test"]);
        let refused = store.set_ci_checks("repo", &names(&["lint"])).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "'repo' has no check named 'lint' (its checks: claims, fmt, test)"
        );
        // Peers see them with the folder's checks.
        let seen = &store.visible(&["repo".to_owned()], Access::Full)[0];
        assert_eq!(seen.checks, ["claims", "fmt", "test"]);
        assert_eq!(seen.ci_checks, ["claims", "test"]);
        // Sharing it again keeps those it still offers.
        let fewer: BTreeMap<_, _> = checks.into_iter().filter(|(n, _)| n != "test").collect();
        store
            .add_with("repo", &repo, Access::Full, fewer, true)
            .unwrap();
        assert_eq!(store.get("repo").unwrap().ci_checks, ["claims"]);
        store.set_pull_requests("repo", false, false).unwrap();
        assert!(store.get("repo").unwrap().ci_checks.is_empty());
    }

    #[test]
    fn a_folders_owner_names_whose_review_comments_its_rounds_act_on() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let mut store = ShareStore::with_data(dir.path().join("data"));
        store
            .add_with("repo", &repo, Access::Full, BTreeMap::new(), true)
            .unwrap();
        let names = |list: &[&str]| list.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        // Only a folder taking pull request steps has review rounds.
        assert!(store.set_review_from("repo", &names(&["alice"])).is_err());
        store.set_pull_requests("repo", true, false).unwrap();
        store
            .set_review_from("repo", &names(&["alice", " @bob", "Alice"]))
            .unwrap();
        assert_eq!(store.get("repo").unwrap().review_from, ["alice", "bob"]);
        let refused = store
            .set_review_from("repo", &names(&["carol", "not a login"]))
            .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "'not a login' isn't a GitHub login or an Azure DevOps user name"
        );
        assert_eq!(store.get("repo").unwrap().review_from, ["alice", "bob"]);
        // On Azure Repos, reviewers comment by their Azure DevOps user names.
        store
            .set_review_from("repo", &names(&["alice", "bob", "ada@example.com"]))
            .unwrap();
        assert_eq!(
            store.get("repo").unwrap().review_from,
            ["alice", "bob", "ada@example.com"]
        );
        store
            .set_review_from("repo", &names(&["alice", "bob"]))
            .unwrap();
        assert_eq!(store.get("repo").unwrap().review_from, ["alice", "bob"]);
        // Sharing it again keeps them; no longer taking pull request steps clears them.
        store
            .add_with("repo", &repo, Access::Full, BTreeMap::new(), true)
            .unwrap();
        assert_eq!(store.get("repo").unwrap().review_from, ["alice", "bob"]);
        store.set_pull_requests("repo", false, false).unwrap();
        assert!(store.get("repo").unwrap().review_from.is_empty());
    }

    #[test]
    fn a_folder_skill_stays_when_its_folder_is_shared_again_at_the_same_path() {
        let dir = tempfile::tempdir().unwrap();
        let (repo, other) = (dir.path().join("repo"), dir.path().join("other"));
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let mut store = ShareStore::with_data(dir.path().join("data"));
        store.add("repo", &repo, Access::Full).unwrap();
        let skill = crate::repo_skill::FolderSkill::new("Run `make test`.").unwrap();
        let refused = store
            .set_skill(DATA_SHARE, Some(skill.clone()))
            .unwrap_err();
        assert!(
            refused.to_string().contains("can't have a skill"),
            "{refused}"
        );
        let refused = store.set_skill("gone", Some(skill.clone())).unwrap_err();
        assert_eq!(refused.to_string(), "no share named 'gone'");
        store.set_skill("repo", Some(skill.clone())).unwrap();
        let file = dir.path().join("shares.json");
        store.save(&file).unwrap();
        let loaded = ShareStore::load(&file, dir.path().join("data")).unwrap();
        assert_eq!(loaded.get("repo").unwrap().skill, Some(skill.clone()));
        // Shared again at its path, it keeps its skill; at another path, it is another folder.
        store.add("repo", &repo, Access::ReadOnly).unwrap();
        assert_eq!(store.get("repo").unwrap().skill, Some(skill.clone()));
        store.add("repo", &other, Access::Full).unwrap();
        assert_eq!(store.get("repo").unwrap().skill, None);
        store.set_skill("repo", Some(skill)).unwrap();
        store.set_skill("repo", None).unwrap();
        store.save(&file).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains("\"skill\""), "{text}");
    }

    #[test]
    fn a_folder_takes_team_steps_with_its_owners_plan_or_its_models_but_not_both() {
        fn takes_team_steps(store: &ShareStore) -> bool {
            store.visible(&["repo".to_owned()], Access::Full)[0].team
        }
        let dir = tempfile::tempdir().unwrap();
        let mut store = ShareStore::with_data(dir.path().join("data"));
        store.add("repo", dir.path(), Access::Full).unwrap();
        assert!(!takes_team_steps(&store));
        store.set_team_model("repo", true).unwrap();
        let repo = store.get("repo").unwrap();
        assert!(repo.team_model && repo.team_approval && repo.team.is_none());
        // Peers learn that it takes team steps, not who writes their plans.
        assert_eq!(
            store.visible(&["repo".to_owned()], Access::Full),
            [ShareInfo {
                name: "repo".into(),
                access: Access::Full,
                team: true,
                ..Default::default()
            }]
        );
        // Shared again (e.g. with other checks), it keeps the setting.
        store
            .add("repo", dir.path(), Access::WorkspaceWrite)
            .unwrap();
        let repo = store.get("repo").unwrap();
        assert!(repo.team_model && repo.team_approval);
        let file = dir.path().join("shares.json");
        store.save(&file).unwrap();
        assert_eq!(
            ShareStore::load(&file, dir.path().join("data")).unwrap(),
            store
        );

        // A written plan takes its place, and the other way round.
        store
            .set_team("repo", Some("dev @bob:app {task}".into()))
            .unwrap();
        let repo = store.get("repo").unwrap();
        assert!(repo.team.is_some() && !repo.team_model && !repo.team_approval);
        assert!(takes_team_steps(&store));
        store.set_team_model("repo", false).unwrap();
        let repo = store.get("repo").unwrap();
        assert!(repo.team.is_none() && repo.team_model && !repo.team_approval);
        // Clearing removes either kind, and the saved folder is as before.
        store.set_team("repo", None).unwrap();
        assert!(!takes_team_steps(&store));
        store.save(&file).unwrap();
        assert!(!std::fs::read_to_string(&file).unwrap().contains("\"team"));

        let refused = store.set_team_model(DATA_SHARE, false).unwrap_err();
        assert!(refused.to_string().contains("can't have a team plan"));
        let refused = store.set_team_model("gone", false).unwrap_err();
        assert_eq!(refused.to_string(), "no share named 'gone'");
    }

    #[test]
    fn data_folder_is_built_in_read_only_and_per_profile() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("profiles");
        let worker = crate::Profile::open_in(&root, "worker").unwrap();
        let other = crate::Profile::open_in(&root, "other").unwrap();
        assert_ne!(worker.data_folder(), other.data_folder());
        assert!(
            worker
                .data_folder()
                .ends_with(Path::new(".proofkin-data").join("worker"))
        );
        assert!(!worker.data_folder().starts_with(&worker.dir));
        // Providers deny tasks the profiles folder, so task worktrees live outside it.
        assert!(!worker.worktrees_dir().starts_with(&root));
        assert_ne!(worker.worktrees_dir(), other.worktrees_dir());

        let store = ShareStore::load(&dir.path().join("none.json"), worker.data_folder()).unwrap();
        assert_eq!(store.shares.len(), 1);
        assert_eq!(store.get(DATA_SHARE).unwrap().max_access, Access::ReadOnly);
        let mut store = store;
        assert!(store.remove(DATA_SHARE).is_err());
        assert!(store.add(DATA_SHARE, dir.path(), Access::Full).is_err());
    }

    #[test]
    fn shares_persist_and_names_are_validated() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let file = dir.path().join("shares.json");
        let mut store = ShareStore::with_data(dir.path().join("data"));
        store.add("repo", &repo, Access::WorkspaceWrite).unwrap();
        assert!(store.add("../x", &repo, Access::ReadOnly).is_err());
        assert!(
            store
                .add("missing", &dir.path().join("nope"), Access::ReadOnly)
                .is_err()
        );
        store.save(&file).unwrap();
        assert!(!std::fs::read_to_string(&file).unwrap().contains("\"data\""));

        let loaded = ShareStore::load(&file, dir.path().join("data")).unwrap();
        let names: Vec<&str> = loaded.shares.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, [DATA_SHARE, "repo"]);
        assert_eq!(
            loaded.get("repo").unwrap().path,
            plain_path(std::fs::canonicalize(&repo).unwrap())
        );
        assert!(
            !loaded
                .get("repo")
                .unwrap()
                .path
                .to_string_lossy()
                .starts_with(r"\\?\")
        );
        let mut loaded = loaded;
        assert!(loaded.remove("repo").unwrap());
        assert!(!loaded.remove("repo").unwrap());
    }

    #[test]
    fn effective_access_is_the_lower_of_grant_and_folder() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = ShareStore::with_data(dir.path().to_path_buf());
        store
            .add("repo", dir.path(), Access::WorkspaceWrite)
            .unwrap();
        assert_eq!(
            effective_access(Access::Full, Access::ReadOnly),
            Access::ReadOnly
        );
        assert_eq!(
            effective_access(Access::ReadOnly, Access::Full),
            Access::ReadOnly
        );

        let granted = vec![DATA_SHARE.to_owned(), "repo".to_owned(), "gone".to_owned()];
        let seen = store.visible(&granted, Access::Full);
        assert_eq!(
            seen,
            [
                ShareInfo {
                    name: DATA_SHARE.into(),
                    access: Access::ReadOnly,
                    ..Default::default()
                },
                ShareInfo {
                    name: "repo".into(),
                    access: Access::WorkspaceWrite,
                    ..Default::default()
                },
            ]
        );
        assert!(
            store.visible(&["repo".to_owned()], Access::ReadOnly)[0].access == Access::ReadOnly
        );
        assert!(store.visible(&[], Access::Full).is_empty());
    }

    #[test]
    fn mcp_servers_are_offered_by_name_only_at_enough_access() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = ShareStore::with_data(dir.path().join("data"));
        store.add("repo", dir.path(), Access::Full).unwrap();
        let mut browser = McpServer::local("npx", vec!["@playwright/mcp".into()]);
        browser.access = Access::ReadOnly;
        store.add_mcp("repo", "browser", browser).unwrap();
        store
            .add_mcp(
                "repo",
                "tickets",
                McpServer::remote("https://t.example/mcp", false),
            )
            .unwrap();
        assert!(
            store
                .add_mcp(DATA_SHARE, "browser", McpServer::local("x", vec![]))
                .is_err()
        );
        assert!(
            store
                .add_mcp("gone", "browser", McpServer::local("x", vec![]))
                .is_err()
        );
        assert!(
            store
                .add_mcp("repo", "bad", McpServer::local("", vec![]))
                .is_err()
        );

        let granted = ["repo".to_owned()];
        assert_eq!(
            store.visible(&granted, Access::Full)[0].mcp,
            ["browser", "tickets"]
        );
        assert_eq!(
            store.visible(&granted, Access::ReadOnly)[0].mcp,
            ["browser"]
        );

        // Re-sharing the folder (e.g. to change its checks) keeps its servers.
        store
            .add("repo", dir.path(), Access::WorkspaceWrite)
            .unwrap();
        assert_eq!(store.get("repo").unwrap().mcp.len(), 2);
        assert!(store.remove_mcp("repo", "tickets").unwrap());
        assert!(!store.remove_mcp("repo", "tickets").unwrap());
        let file = dir.path().join("shares.json");
        store.save(&file).unwrap();
        let loaded = ShareStore::load(&file, dir.path().join("data")).unwrap();
        assert_eq!(
            loaded.get("repo").unwrap().mcp,
            store.get("repo").unwrap().mcp
        );
    }

    fn person_peer(name: &str, github: Option<&str>) -> TrustedPeer {
        TrustedPeer {
            name: name.into(),
            id: iroh::SecretKey::generate().public(),
            addrs: Default::default(),
            can_delegate: true,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: crate::trust::DEFAULT_TASKS_PER_HOUR,
            access: Access::Full,
            shares: vec!["repo".into()],
            m365: None,
            own: false,
            github: github.map(str::to_owned),
            agents: Vec::new(),
        }
    }

    fn squads(name: &str, members: &[&str]) -> SquadStore {
        SquadStore {
            squads: vec![crate::plan::Squad {
                name: name.into(),
                members: members.iter().map(|m| (*m).to_owned()).collect(),
            }],
        }
    }

    #[test]
    fn an_mcp_offer_naming_no_peers_is_used_by_the_owners_own_peers_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = ShareStore::with_data(dir.path().join("data"));
        store.add("repo", dir.path(), Access::Full).unwrap();
        let offer = |name: &str, peers: &[&str]| McpOffer {
            share: "repo".into(),
            name: name.into(),
            access: Access::ReadOnly,
            tools: Vec::new(),
            description: String::new(),
            arg_rules: Vec::new(),
            replace: false,
            peers: peers.iter().map(|p| (*p).to_owned()).collect(),
        };
        let remote = |_: &Path| -> Result<McpServer> {
            Ok(McpServer::remote("https://t.example/mcp", false))
        };
        store.offer_mcp(&offer("tickets", &[]), remote).unwrap();
        store
            .offer_mcp(&offer("wiki", &["bob-laptop", "#carols"]), remote)
            .unwrap();
        // A new store's first offer has no older offers to tell its owner about.
        assert!(store.mcp_per_peer);

        let squads = squads("carols", &["carol-laptop"]);
        // Desktop proved one of the owner's GitHub accounts (`proofkin peers mine`).
        let mut trust = TrustStore::default();
        trust.own_accounts = vec![crate::trust::GithubAccount::parse("alice").unwrap()];
        let desktop = person_peer("desktop", None);
        trust.allow(desktop.clone());
        let proof = crate::trust::GithubAccount::parse("Alice").unwrap();
        assert!(trust.prove(&desktop.id, &proof, 1));
        // Laptop is marked as the owner's own.
        let mut laptop = person_peer("laptop", None);
        laptop.own = true;
        trust.allow(laptop.clone());
        let own = Own::default();
        let uses = |store: &ShareStore, peer: &TrustedPeer| {
            let visible = store.visible_with_repos(&["repo".into()], Access::Full, &[], |server| {
                mcp_usable_by(server, peer, &trust, &own, &squads)
            });
            visible[0].mcp.clone()
        };
        // The owner's own peers: explicitly marked, or that proved one of the owner's accounts.
        assert_eq!(uses(&store, &laptop), ["tickets", "wiki"]);
        assert_eq!(uses(&store, &desktop), ["tickets", "wiki"]);
        // A typed login, even the owner's, isn't checked: it makes no peer the owner's own.
        assert!(uses(&store, &person_peer("desk", Some("ALICE"))).is_empty());
        // Another person's peer, named itself or through a squad: only what names it.
        assert_eq!(
            uses(&store, &person_peer("bob-laptop", Some("bob"))),
            ["wiki"]
        );
        assert_eq!(
            uses(&store, &person_peer("carol-laptop", Some("carol"))),
            ["wiki"]
        );
        // Another person's peer the offer doesn't name: none of them.
        let dave = person_peer("dave-laptop", Some("dave"));
        assert!(uses(&store, &dave).is_empty());
        let unknown = person_peer("unknown-laptop", None);
        assert!(
            uses(&store, &unknown).is_empty(),
            "no GitHub account is not an ownership mark"
        );

        // Naming the peers is checked, and `#any` is refused: it would name no one.
        assert!(
            store
                .set_mcp_peers("repo", "tickets", &["#any".into()])
                .is_err()
        );
        assert!(
            store
                .set_mcp_peers("repo", "tickets", &["no spaces".into()])
                .is_err()
        );
        store
            .set_mcp_peers(
                "repo",
                "tickets",
                &[" dave-laptop ".into(), "dave-laptop".into()],
            )
            .unwrap();
        assert_eq!(
            store.get("repo").unwrap().mcp["tickets"].peers,
            ["dave-laptop"]
        );
        assert_eq!(uses(&store, &dave), ["tickets"]);
    }

    #[test]
    fn naming_another_persons_peer_for_an_mcp_server_says_it_runs_as_them() {
        let mut laptop = person_peer("laptop", None);
        laptop.own = true;
        let trust = TrustStore {
            peers: vec![
                laptop,
                person_peer("bob-laptop", Some("bob")),
                person_peer("carol-laptop", Some("carol")),
                person_peer("unknown-laptop", None),
            ],
            ..Default::default()
        };
        let squads = squads("carols", &["carol-laptop", "laptop"]);
        let as_you = |peers: &[&str], before: &[&str]| {
            let owned = |list: &[&str]| list.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
            mcp_as_you(
                "tickets",
                &owned(peers),
                &owned(before),
                &trust,
                &Own::default(),
                &squads,
            )
        };
        assert_eq!(
            as_you(&["bob-laptop", "#carols"], &[]).unwrap(),
            [
                "bob-laptop (bob) can use tickets as you",
                "carol-laptop (carol) can use tickets as you",
            ]
        );
        assert_eq!(
            as_you(&["unknown-laptop"], &[]).unwrap(),
            ["unknown-laptop can use tickets as you"]
        );
        // The owner's own peer, or a peer named before: nothing new to confirm.
        assert!(as_you(&["laptop"], &[]).unwrap().is_empty());
        assert_eq!(
            as_you(&["bob-laptop", "#carols"], &["bob-laptop"]).unwrap(),
            ["carol-laptop (carol) can use tickets as you"]
        );
        // A name that is neither on the allowlist nor a squad is refused.
        let error = as_you(&["eve"], &[]).unwrap_err().to_string();
        assert!(error.contains("no peer named 'eve'"), "{error}");
        assert!(as_you(&["#nobody"], &[]).is_err());
        assert!(as_you(&["#any"], &[]).is_err());
    }

    #[test]
    fn after_the_upgrade_existing_mcp_offers_stop_for_other_peoples_peers_once_with_a_notice() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = ShareStore::with_data(dir.path().join("data"));
        store.add("repo", dir.path(), Access::Full).unwrap();
        // Offers saved before MCP offers were per peer: no marker, no names.
        let mut tickets = McpServer::remote("https://t.example/mcp", false);
        tickets.access = Access::ReadOnly;
        store.add_mcp("repo", "tickets", tickets).unwrap();
        let mut full = McpServer::local("x", vec![]);
        full.access = Access::Full;
        store.add_mcp("repo", "shell", full).unwrap();
        assert!(!store.mcp_per_peer);
        let mut read_only = person_peer("carol-laptop", Some("carol"));
        read_only.access = Access::ReadOnly;
        let mut trust = TrustStore {
            peers: vec![
                person_peer("laptop", None),
                person_peer("bob-laptop", Some("bob")),
                read_only,
            ],
            peer_owners_migrated: None,
            ..Default::default()
        };
        assert_eq!(trust.upgrade_peer_owners(&store, &[]), ["laptop"]);
        // What stopped: only what another person's peer could use before.
        assert_eq!(
            store.upgrade_mcp_offers(&trust, &Own::default()),
            [
                "repo/shell: bob-laptop (bob)",
                "repo/tickets: bob-laptop (bob), carol-laptop (carol)",
            ]
        );
        let file = dir.path().join("shares.json");
        store.save(&file).unwrap();
        let mut loaded = ShareStore::load(&file, dir.path().join("data")).unwrap();
        assert!(loaded.mcp_per_peer);
        assert!(
            loaded
                .upgrade_mcp_offers(&trust, &Own::default())
                .is_empty()
        );
    }
}
