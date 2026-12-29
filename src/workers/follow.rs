//! Digital workers follow their owner's shared folders (#4327). A worker's folder is a copy of
//! its owner's: when the owner stops sharing the folder, moves it, or changes what tasks may do
//! there, [`update_shares`] changes the copies too, whichever way the owner changed it. A copy
//! never starts with more access than its owner's folder: [`at_start`] lowers one that has more
//! before the worker takes any task.
//!
//! A worker has its owner's folder when its folder has the same name and path. A folder of that
//! name at another path is the worker's own, and so is its data folder.
//!
//! A worker that runs a factory agent's release gets only the checks its release asks for, and
//! what it lost, or where its folder moved, is in its deployment's record too (see
//! [`crate::factory::store::DeploymentRecord::followed`]).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};

use super::{Before, listed, workers_of};
use crate::check_history::now_ms;
use crate::factory::deploy::{folders_changed, followed_checks, saved_pin};
use crate::factory::store::{FolderChange, FolderHow};
use crate::mcp::{ArgRule, McpServer};
use crate::profile::{Profile, same_folder, validate_name};
use crate::shares::{DATA_SHARE, Share, ShareStore};
use crate::store::{FileLock, write_atomic};

/// What is said about workers' folders where no agent hears it, until the owner's agent says it.
const NOTES: &str = "worker-folder-notes.json";
/// The most notes kept for an owner's agent that doesn't run: the oldest go first.
const MAX_NOTES: usize = 100;

/// What a change of an owner's shared folders came to on its digital workers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Followed {
    pub changed: Vec<Changed>,
    pub failed: Vec<Failed>,
}

/// A worker's folder that followed its owner's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Changed {
    pub worker: String,
    pub folder: String,
    /// What changed, in words.
    pub changes: Vec<String>,
}

/// A worker that couldn't be updated, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Failed {
    pub worker: String,
    pub error: String,
}

/// A line for the owner's feed; `warn` when it needs their attention.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub warn: bool,
    pub text: String,
    #[serde(default)]
    pub at_ms: u64,
}

impl Note {
    fn new(warn: bool, text: String) -> Self {
        Self {
            warn,
            text,
            at_ms: now_ms(),
        }
    }
}

impl Followed {
    /// What happened: a line for each worker's folder that changed, and for each worker that
    /// couldn't be updated.
    pub fn notes(&self) -> Vec<Note> {
        let changed = self.changed.iter().map(|c| {
            let changes = c.changes.join("; ");
            let text = format!(
                "Digital worker {} follows your folder {}: {changes}",
                c.worker, c.folder
            );
            Note::new(false, text)
        });
        let failed = self.failed.iter().map(|f| {
            let text = format!(
                "Digital worker {0} couldn't follow the change to your shared folders, so its \
                 own stay as they were: {1}. Once that is fixed, change its own with proofkin \
                 share or proofkin mcp, and --profile {0}",
                f.worker, f.error
            );
            Note::new(true, text)
        });
        changed.chain(failed).collect()
    }

    /// Has `owner`'s agent say it in its feed: within seconds when it runs, or else when it next
    /// starts.
    pub fn tell(&self, owner: &Profile) -> Result<()> {
        keep_notes(owner, self.notes())
    }

    /// Has `owner`'s agent say it in its feed, and returns what it says, to say it here too.
    pub(crate) fn told(&self, owner: &Profile) -> Vec<String> {
        if let Err(e) = self.tell(owner) {
            eprintln!("could not have {}'s agent say it: {e:#}", owner.name);
        }
        self.notes().into_iter().map(|note| note.text).collect()
    }
}

/// Changes `owner`'s shared folders with `change`, as [`Profile::update_shares`] does, and has
/// its digital workers follow. Fails only when the owner's own folders couldn't be changed: a
/// worker that can't be updated is named in the answer, and the others are updated all the same.
pub fn update_shares<T>(
    owner: &Profile,
    change: impl FnOnce(&mut ShareStore) -> Result<T>,
) -> Result<(T, ShareStore, Followed)> {
    // The owner's lock is held until its workers follow, so two changes reach them in order.
    ShareStore::update_then(
        &owner.shares_path(),
        owner.data_folder(),
        change,
        |before, after| follow(owner, before, after),
    )
}

/// A folder of the owner's that changed: as it was, and as it is now if it is still shared.
struct Change<'a> {
    before: &'a Share,
    after: Option<&'a Share>,
}

fn follow(owner: &Profile, before: &ShareStore, after: &ShareStore) -> Followed {
    let mut followed = Followed::default();
    // A digital worker has no workers.
    if owner.config.owner.is_some() {
        return followed;
    }
    let changes: Vec<Change> = before
        .shares
        .iter()
        .filter(|share| share.name != DATA_SHARE)
        .map(|share| Change {
            before: share,
            after: after.get(&share.name),
        })
        .filter(|c| c.after.is_none_or(|after| differs(c.before, after)))
        .collect();
    if changes.is_empty() {
        return followed;
    }
    let (workers, unread) = workers_and_unread(owner);
    followed.failed = unread;
    for worker in workers {
        match follow_on(owner, &worker, &changes) {
            Ok(changed) => followed.changed.extend(changed),
            Err(e) => followed.failed.push(Failed {
                worker: worker.name,
                error: format!("{e:#}"),
            }),
        }
    }
    followed
}

/// Whether anything a worker follows changed.
fn differs(before: &Share, after: &Share) -> bool {
    before.path != after.path
        || before.max_access != after.max_access
        || before.checks != after.checks
        || before.worktrees != after.worktrees
        || before.task_limit != after.task_limit
        || before.mcp != after.mcp
}

/// `owner`'s digital workers, and those whose profile can't be read, which only the owner's
/// allowlist still says are its own.
fn workers_and_unread(owner: &Profile) -> (Vec<Profile>, Vec<Failed>) {
    let failed = |worker: &str, error: anyhow::Error| Failed {
        worker: worker.to_owned(),
        error: format!("{error:#}"),
    };
    let workers = match workers_of(owner) {
        Ok(workers) => workers,
        Err(e) => return (Vec::new(), vec![failed("(all)", e)]),
    };
    let Some(root) = owner.dir.parent() else {
        return (workers, Vec::new());
    };
    let peers = owner.trust().map(|trust| trust.peers).unwrap_or_default();
    let unread = peers
        .iter()
        .filter(|peer| peer.own && validate_name(&peer.name).is_ok())
        .filter(|peer| root.join(&peer.name).join("profile.json").exists())
        .filter_map(|peer| {
            let error = Profile::open_in(root, &peer.name).err()?;
            Some(failed(&peer.name, error))
        })
        .collect();
    (workers, unread)
}

/// A change made to a worker's folder: in words, and as its deployment records it when it takes
/// something away or moves the folder.
struct Step {
    said: String,
    record: Option<FolderChange>,
}

impl Step {
    fn said(said: String) -> Self {
        Self { said, record: None }
    }

    fn narrowed(folder: &str, said: String) -> Self {
        let record = Some(FolderChange::new(folder, FolderHow::Narrowed, said.clone()));
        Self { said, record }
    }
}

/// Saves `shares` as `worker`'s, with `changes` of them in the record of the deployment it runs,
/// if any: both, or neither. The caller holds the lock of its shares.
fn save(
    owner: &Profile,
    worker: &Profile,
    shares: &ShareStore,
    changes: &[FolderChange],
    by: &str,
) -> Result<()> {
    let before = Before::read(vec![worker.shares_path()])?;
    shares
        .save(&worker.shares_path())
        .and_then(|()| {
            folders_changed(owner, worker, changes, by).context("recording it on its deployment")
        })
        .map_err(|error| before.put_back(error))
}

/// Has `worker`'s copies of its owner's folders follow `changes`: all of them, or none if one
/// can't.
fn follow_on(owner: &Profile, worker: &Profile, changes: &[Change]) -> Result<Vec<Changed>> {
    let _lock = FileLock::acquire(&worker.shares_path())?;
    let mut shares = worker.shares()?;
    let mut changed = Vec::new();
    let mut records = Vec::new();
    for change in changes {
        let folder = &change.before.name;
        let copied = shares
            .get(folder)
            .is_some_and(|mine| same_folder(&mine.path, &change.before.path));
        if !copied {
            continue;
        }
        let steps = follow_folder(worker, &mut shares, change)
            .with_context(|| format!("folder {folder}"))?;
        if steps.is_empty() {
            continue;
        }
        let mut changes = Vec::new();
        for step in steps {
            changes.push(step.said);
            records.extend(step.record);
        }
        changed.push(Changed {
            worker: worker.name.clone(),
            folder: folder.clone(),
            changes,
        });
    }
    if !changed.is_empty() {
        save(owner, worker, &shares, &records, &owner.name)?;
    }
    Ok(changed)
}

/// Has `worker`'s copy in `shares` follow its owner's folder, and says what changed.
fn follow_folder(worker: &Profile, shares: &mut ShareStore, change: &Change) -> Result<Vec<Step>> {
    let before = change.before;
    let name = &before.name;
    let Some(after) = change.after else {
        shares.remove(name)?;
        let said = "no longer shared";
        return Ok(vec![Step {
            said: said.to_owned(),
            record: Some(FolderChange::new(name, FolderHow::Removed, said)),
        }]);
    };
    let mut steps = Vec::new();
    let mine = shares
        .shares
        .iter_mut()
        .find(|s| s.name == *name)
        .with_context(|| format!("no share named '{name}'"))?;
    let was = mine.clone();
    if before.path != after.path && was.path != after.path {
        mine.path = after.path.clone();
        steps.push(Step {
            said: format!("moved to {}", after.path.display()),
            record: Some(FolderChange::new(
                name,
                FolderHow::Moved,
                "moved to where its owner shares it now",
            )),
        });
    }
    steps.extend(lower(mine, after));
    if before.worktrees != after.worktrees && was.worktrees != after.worktrees {
        mine.worktrees = after.worktrees;
        steps.push(Step::said(format!(
            "worktrees {}",
            if after.worktrees { "on" } else { "off" }
        )));
        if !after.worktrees {
            // Pull requests come from the branches of its worktrees.
            shares.set_pull_requests(name, false, false)?;
        }
    }
    if before.checks != after.checks {
        let checks = followed_checks(worker, after, &was);
        if was.checks != checks {
            let names: Vec<String> = checks.keys().cloned().collect();
            let said = if names.is_empty() {
                "no checks".to_owned()
            } else {
                format!("checks now {}", listed(&names))
            };
            let lost = was.checks.keys().any(|check| !checks.contains_key(check));
            shares.set_checks(name, checks)?;
            steps.push(if lost {
                Step::narrowed(name, said)
            } else {
                Step::said(said)
            });
        }
    }
    if before.task_limit != after.task_limit && was.task_limit != after.task_limit {
        shares.set_task_limit(name, after.task_limit)?;
        steps.push(Step::said(match after.task_limit {
            Some(limit) => format!("at most {limit} editing at once"),
            None => "no limit of its own on tasks editing at once".to_owned(),
        }));
    }
    for (server, copy) in &was.mcp {
        if let Some(before) = before.mcp.get(server) {
            let after = after.mcp.get(server);
            steps.extend(follow_server(shares, name, server, copy, before, after)?);
            if let Some(after) = after.filter(|after| off(after) != off(before)) {
                steps.extend(follow_pause(shares, name, server, after)?);
            }
        }
    }
    Ok(steps)
}

/// Lowers `mine` to the access of its owner's folder when it has more, and says so.
fn lower(mine: &mut Share, owners: &Share) -> Option<Step> {
    if mine.max_access <= owners.max_access {
        return None;
    }
    let was = std::mem::replace(&mut mine.max_access, owners.max_access);
    let said = format!("most access lowered from {was} to {}", owners.max_access);
    let mut step = Step::narrowed(&mine.name, said);
    if let Some(record) = &mut step.record {
        record.access = Some(owners.max_access);
    }
    Some(step)
}

/// Takes MCP server `name`, or the tools of it, that the owner's folder `folder` no longer
/// offers from the worker's `copy`, limits it as its owner's now is, and says so.
fn follow_server(
    shares: &mut ShareStore,
    folder: &str,
    name: &str,
    copy: &McpServer,
    before: &McpServer,
    after: Option<&McpServer>,
) -> Result<Vec<Step>> {
    if after == Some(before) {
        return Ok(Vec::new());
    }
    let step = |said: String| {
        let mut step = Step::narrowed(folder, said);
        if let Some(record) = &mut step.record {
            record.server = Some(name.to_owned());
        }
        step
    };
    let kept = after
        // Another server under the same name isn't the one the worker's copy runs.
        .filter(|after| before.same_server(after) || copy.same_server(after))
        .and_then(|after| narrowed(copy, before, after).map(|kept| (kept, after)));
    let Some((mut kept, after)) = kept else {
        shares.remove_mcp(folder, name)?;
        return Ok(vec![step(format!("MCP server {name} removed"))]);
    };
    let mut steps = Vec::new();
    if kept != *copy {
        let tools = if kept.tools.is_empty() {
            "those that change nothing".to_owned()
        } else {
            listed(&kept.tools)
        };
        steps.push(step(format!("MCP server {name} offers only {tools} now")));
    }
    let limits = limit(&mut kept, before, after);
    if !limits.is_empty() {
        // Its deployment records nothing: a release placed again takes its owner's limits.
        steps.push(Step::said(format!(
            "MCP server {name} takes its owner's tighter limits: {}",
            limits.join(", ")
        )));
    }
    if !steps.is_empty() {
        shares.edit_mcp(folder, name, |mine| {
            *mine = kept;
            Ok(())
        })?;
    }
    Ok(steps)
}

/// Limits a worker's server `mine` where its owner's, `before` the change, is limited more
/// `after` it, and says in what: the other people's peers that may use it as the owner, the
/// least access a task needs, and the rules on its tools' arguments. Nothing is loosened.
fn limit(mine: &mut McpServer, before: &McpServer, after: &McpServer) -> Vec<&'static str> {
    let mut limits = Vec::new();
    if !mine.same_server(after) {
        return limits;
    }
    let peers = mine.peers.len();
    mine.peers
        .retain(|peer| !before.peers.contains(peer) || after.peers.contains(peer));
    if mine.peers.len() < peers {
        limits.push("who may use it");
    }
    if after.access > before.access && after.access > mine.access {
        mine.access = after.access;
        limits.push("the least access it needs");
    }
    let rules: Vec<ArgRule> = after
        .arg_rules
        .iter()
        .filter(|rule| !before.arg_rules.contains(rule) && !mine.arg_rules.contains(rule))
        .filter(|rule| mine.allows_tool(rule.tool()))
        .cloned()
        .collect();
    if !rules.is_empty() {
        mine.add_rules(&rules);
        limits.push("the rules on its arguments");
    }
    limits
}

/// Whether `server` is paused, and whether its plugin is off.
fn off(server: &McpServer) -> (bool, bool) {
    (server.paused, server.plugin_off)
}

/// Pauses MCP server `name` of the worker's folder `folder`, or offers it again, as its owner's
/// `theirs` is, and says so. Its deployment records nothing: the server stays, and a release
/// placed again takes its owner's pause with it.
fn follow_pause(
    shares: &mut ShareStore,
    folder: &str,
    name: &str,
    theirs: &McpServer,
) -> Result<Option<Step>> {
    let follows = shares
        .get(folder)
        .and_then(|share| share.mcp.get(name))
        .is_some_and(|mine| mine.same_server(theirs) && off(mine) != off(theirs));
    if !follows {
        return Ok(None);
    }
    shares.edit_mcp(folder, name, |mine| {
        (mine.paused, mine.plugin_off) = off(theirs);
        Ok(())
    })?;
    let state = match off(theirs) {
        (_, true) => "off with its plugin",
        (true, _) => "paused",
        _ => "offered again",
    };
    Ok(Some(Step::said(format!("MCP server {name} {state}"))))
}

/// A worker's server `copy` without the tools its owner's offered `before` and doesn't `after`;
/// none when that leaves it no tool. A server that lists no tools offers all it has, so a list
/// is never emptied.
fn narrowed(copy: &McpServer, before: &McpServer, after: &McpServer) -> Option<McpServer> {
    use crate::workiq::changes::TOOLS;
    let mut mine = copy.clone();
    if before.changes && !after.changes {
        mine.changes = false;
    }
    if !copy.tools.is_empty() {
        mine.tools
            .retain(|tool| !before.allows_tool(tool) || after.allows_tool(tool));
    } else if !after.tools.is_empty()
        && (before.tools.is_empty() || before.tools.iter().any(|t| !after.allows_tool(t)))
    {
        mine.tools = after.tools.clone();
    }
    if mine.workiq && !mine.changes {
        mine.tools.retain(|tool| !TOOLS.contains(&tool.as_str()));
    }
    if mine.tools == copy.tools {
        return Some(mine);
    }
    if mine.tools.is_empty() {
        return None;
    }
    // A rule on a tool it no longer offers would make the server invalid.
    let tools = mine.tools.clone();
    mine.arg_rules
        .retain(|rule| tools.iter().any(|tool| tool == rule.tool()));
    Some(mine)
}

/// Lowers each folder `worker` shares with more access than its owner now allows in the same
/// folder (name and path), before it takes any task, and has the owner's agent say so in its
/// feed. A worker that runs a factory agent's release also loses the MCP servers and tools its
/// owner's folder no longer offers, which its deployment records with the lower access, takes
/// the tighter limits of the others, and has those its owner paused, or whose plugin is off,
/// paused too. Returns those lines for the
/// worker's own feed. A folder its owner doesn't share stays as it is. Fails when the
/// folders can't be compared or changed: a worker must not start with more access than its
/// owner allows.
pub fn at_start(worker: &Profile) -> Result<Vec<Note>> {
    if worker.config.owner.is_none() {
        return Ok(Vec::new());
    }
    let owner = worker.account_profile()?;
    let notes = lower_wider(worker, &owner)?;
    if let Err(e) = keep_notes(&owner, notes.clone()) {
        eprintln!("could not have {}'s agent say it: {e:#}", owner.name);
    }
    Ok(notes)
}

fn lower_wider(worker: &Profile, owner: &Profile) -> Result<Vec<Note>> {
    let _lock = FileLock::acquire(&worker.shares_path())?;
    let mut mine = worker.shares()?;
    let owners = owner
        .shares()
        .with_context(|| format!("reading the shared folders of its owner, '{}'", owner.name))?;
    // One whose release can't be read takes no task until it can.
    let runs_release = matches!(saved_pin(worker), Ok(Some(_)));
    let mut notes = Vec::new();
    let mut records = Vec::new();
    for share in mine.shares.clone() {
        let theirs = owners
            .get(&share.name)
            .filter(|theirs| share.name != DATA_SHARE && same_folder(&theirs.path, &share.path));
        let Some(theirs) = theirs else {
            continue;
        };
        let lowered = mine
            .shares
            .iter_mut()
            .find(|s| s.name == share.name)
            .and_then(|s| lower(s, theirs));
        if let Some(step) = lowered {
            let text = format!(
                "Digital worker {} had more access in folder {} than its owner allows there: \
                 {} as it started",
                worker.name, share.name, step.said
            );
            notes.push(Note::new(true, text));
            records.extend(step.record);
        }
        if !runs_release {
            continue;
        }
        for (server, copy) in &share.mcp {
            let offered = theirs.mcp.get(server);
            let in_folder = || format!("folder {}", share.name);
            let lost = follow_server(&mut mine, &share.name, server, copy, copy, offered)
                .with_context(in_folder)?;
            let on = (false, false);
            let paused = match offered {
                Some(theirs) if off(copy) == on && off(theirs) != on => {
                    follow_pause(&mut mine, &share.name, server, theirs).with_context(in_folder)?
                }
                _ => None,
            };
            for step in lost.into_iter().chain(paused) {
                let text = format!(
                    "Digital worker {} had more of an MCP server in folder {} than its owner \
                     offers there: {} as it started",
                    worker.name, share.name, step.said
                );
                notes.push(Note::new(true, text));
                records.extend(step.record);
            }
        }
    }
    if !notes.is_empty() {
        save(owner, worker, &mine, &records, &worker.name)?;
    }
    Ok(notes)
}

fn notes_path(owner: &Profile) -> PathBuf {
    owner.dir.join(NOTES)
}

fn read_notes(path: &Path) -> Result<Vec<Note>> {
    match std::fs::read(path) {
        // Damaged notes are started over: they must not keep new ones from being said.
        Ok(text) => Ok(serde_json::from_slice(&text).unwrap_or_default()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(anyhow!(e).context(format!("reading {}", path.display()))),
    }
}

/// Keeps `notes` until `owner`'s agent says them (see [`take_notes`]).
fn keep_notes(owner: &Profile, notes: Vec<Note>) -> Result<()> {
    if notes.is_empty() {
        return Ok(());
    }
    let path = notes_path(owner);
    let _lock = FileLock::acquire(&path)?;
    let mut kept = read_notes(&path)?;
    kept.extend(notes);
    let extra = kept.len().saturating_sub(MAX_NOTES);
    kept.drain(0..extra);
    write_atomic(&path, &serde_json::to_vec_pretty(&kept)?)
}

/// Takes the notes kept for `owner`'s agent to say.
pub(crate) fn take_notes(owner: &Profile) -> Result<Vec<Note>> {
    let path = notes_path(owner);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let _lock = FileLock::acquire(&path)?;
    let notes = read_notes(&path)?;
    std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
    Ok(notes)
}
