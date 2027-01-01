//! Digital workers an owner runs (see [`Profile::create_digital_worker`]): each is
//! its own agent, with its own key, allowlist, folders and audit log, on its
//! owner's sign-ins. This module creates them with their folders and allowlists,
//! lists and deletes them, and starts and stops them for the owner's agent: a
//! [`Supervisor`] runs each one as a background `proofkin` agent that dials its
//! owner and takes its input from it, so it stops cleanly when the owner stops it,
//! or when the owner's agent ends, however that ends (see [`owner_input`]). The
//! supervisor starts again, after a growing wait, a worker that stops on its own, and
//! takes over one that starts with its owner but runs outside its owner's agent
//! without connecting to it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail, ensure};
use iroh::{EndpointAddr, EndpointId};
use serde::{Deserialize, Serialize};
use tokio::process::Child;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::agent::{Agent, Network};
use crate::factory::deploy::{folders_changed, saved_pin};
use crate::factory::memory;
use crate::factory::runner::is_evaluation_folder;
use crate::factory::store::{FolderChange, FolderHow};
use crate::llm::{Access, Provider};
use crate::profile::{InstanceProcess, Profile, ProfileConfig, same_folder, validate_name};
use crate::protocol::{ControlOrigin, ControlState, ControlStatus};
use crate::shares::{DATA_SHARE, Share, ShareStore};
use crate::store::{FileLock, KeptLock, write_atomic_private};
use crate::trust::{OWN_TASKS_PER_HOUR, Ticket, TrustStore, TrustedPeer};

pub mod follow;
mod mcp;
mod skills;
pub mod tools;

pub use mcp::{WorkerMcp, WorkerMcpGone, servers, servers_gone};
pub use skills::{WorkerSkills, instructions, skills_left_out, skills_of};

/// Longest role, in characters (it goes into every task's prompt).
pub const MAX_ROLE_CHARS: usize = 200;
/// How long a worker gets to quit when asked, before it is ended.
const STOP_GRACE: Duration = Duration::from_secs(10);
/// How long a stop waits for a worker's process it ended to be gone.
const KILL_WAIT: Duration = Duration::from_secs(5);
/// How long a stop waits, once a worker's process has ended, for its instance lock to be
/// free (the system can release it a moment after the process ends).
const UNLOCK_WAIT: Duration = Duration::from_secs(5);
/// How long a stop waits, once a worker's process has ended, for the worker's leave to use its
/// profile to be taken back (see [`Profile::revoke_run`]): its disk may be stuck.
const REVOKE_WAIT: Duration = Duration::from_secs(5);
/// How long who asks for a worker's start waits for it. One that takes longer goes on.
const START_WAIT: Duration = Duration::from_secs(30);
/// Names the run of a worker to the process that its owner's agent starts for it, and to one
/// that replaces that one for an upgrade, which inherits it (see [`supervised_run`]).
const SUPERVISED_RUN: &str = "PROOFKIN_SUPERVISED_RUN";
/// The profile folder of the worker whose run [`SUPERVISED_RUN`] is: an agent of another
/// profile that the worker starts inherits both.
const SUPERVISED_RUN_OF: &str = "PROOFKIN_SUPERVISED_RUN_OF";
/// Lines of a worker's log kept when it ends on its own.
const LOG_TAIL_LINES: usize = 40;
/// The most of a worker's log the web UI shows at once, in bytes, from its end.
const LOG_END_BYTES: u64 = 256 * 1024;
/// How long a digital worker whose owner's agent closed its input gets to stop, before it
/// ends itself (see [`owner_input`]).
pub const INPUT_CLOSED_GRACE: Duration = Duration::from_secs(30);
/// How long a digital worker its owner took offline gets to stop, once its work is done,
/// before it ends itself (see [`end_if_stuck_offline`]): what its connections still carry has
/// 30 s to reach its peers, and the rest of its stop as long as when its input closes.
const OFFLINE_STOP_WAIT: Duration = Duration::from_secs(60);
/// How long a worker that quit, but whose output is still open, may take to be replaced (it
/// restarts for an upgrade): a replacement waits that long for the process before it.
const HANDOVER_WAIT: Duration = Duration::from_secs(60);
/// How often a worker that quit with its output still open is looked at.
const HANDOVER_POLL: Duration = Duration::from_secs(1);
/// The longest between two looks at a worker's output that has nothing new.
const OUTPUT_POLL: Duration = Duration::from_millis(50);
/// How often a write to a worker's input that is full is tried again.
const INPUT_POLL: Duration = Duration::from_millis(50);
/// The most that is still read of a worker's output once its run is over, in bytes: as much as
/// its pipe holds, so a process that keeps writing to it can't hold it.
const OUTPUT_HELD: usize = 64 * 1024;
/// How often a worker found running outside this agent is looked at.
const OUTSIDE_POLL: Duration = Duration::from_millis(250);
/// How long a worker ended outside this agent gets to let go of its instance lock.
const OUTSIDE_END_WAIT: Duration = Duration::from_secs(10);

/// A worker to create: its name, what it's for, the providers it runs on its
/// owner's sign-ins, and which of its owner's shared folders it works in.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct WorkerSpec {
    pub name: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub providers: Vec<Provider>,
    #[serde(default)]
    pub folders: Vec<String>,
    /// Its owner's agent starts it whenever it starts.
    #[serde(default)]
    pub start_with_owner: bool,
    /// It uses its owner's Work IQ account.
    #[serde(default)]
    pub workiq: bool,
    /// The MCP servers it gets in its folders, of those its owner's folders offer.
    #[serde(default)]
    pub mcp: Vec<WorkerMcp>,
    /// The skills of its owner's, by name, that it follows in every task.
    #[serde(default)]
    pub skills: Vec<String>,
}

/// A worker just created, and the entry for its owner's allowlist (added by the
/// caller: to the running agent, or to the saved allowlist).
#[derive(Debug)]
pub struct Created {
    pub worker: Profile,
    pub id: EndpointId,
    pub entry: TrustedPeer,
}

/// Creates `owner`'s digital worker `spec.name`. `owner_addr` is where the owner's
/// agent is (its id is enough), `allowlist` the owner's allowlist. The worker
/// shares each folder in `spec.folders` as its owner does (path, most access,
/// checks, worktrees), but only with the MCP servers in `spec.mcp`, and lets its owner
/// give it tasks there and in its own data folder; the owner's allowlist gets the
/// worker, chat only. Of its owner's skills it gets those in `spec.skills`. Nothing is left
/// behind when it fails.
pub fn create(
    owner: &Profile,
    owner_addr: EndpointAddr,
    allowlist: &TrustStore,
    spec: &WorkerSpec,
) -> Result<Created> {
    let name = spec.name.trim();
    validate_name(name).map_err(|_| {
        anyhow!("a worker's name may only use letters, digits, '-', '_' and '.' (at most 64)")
    })?;
    if name == owner.name {
        bail!("a worker can't have its owner's name");
    }
    if allowlist.get_by_name(name).is_some() {
        bail!("'{name}' is already on your allowlist; pick another name");
    }
    let role = role_given(spec.role.as_deref())?;
    let providers = providers_given(owner, &spec.providers)?;
    check_workiq(owner, spec.workiq).map_err(|e| anyhow!("workiq: {e:#}"))?;
    // Held until the worker has its copies: a change of the owner's folders reaches them before
    // or after, not in between. (A deployment, which gives no folders here, holds it already.)
    let _folders = if spec.folders.is_empty() {
        None
    } else {
        Some(KeptLock::acquire(&owner.shares_path())?)
    };
    let mut folders = folders_given(owner, &spec.folders)?;
    mcp::give(owner, &mut folders, &spec.mcp).context("mcp")?;
    mcp::check_sign_in(&folders, spec.workiq).context("mcp, workiq")?;
    let skills = skills::given(owner, &spec.skills).context("skills")?;
    let mut worker = owner.create_digital_worker(name, role)?;
    worker.config.skills = skills;
    follow::forget(owner, name)
        .and_then(|()| {
            finish(
                owner,
                owner_addr,
                worker.clone(),
                providers,
                folders,
                spec.start_with_owner,
                spec.workiq,
            )
        })
        .inspect_err(|_| {
            let _ = worker.delete();
        })
}

/// The role `role` gives a worker: its words, none when it has none.
fn role_given(role: Option<&str>) -> Result<Option<String>> {
    let role = role
        .map(|r| r.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|r| !r.is_empty());
    if role
        .as_ref()
        .is_some_and(|r| r.chars().count() > MAX_ROLE_CHARS)
    {
        bail!("a role is at most {MAX_ROLE_CHARS} characters");
    }
    Ok(role)
}

/// `providers`, each once: refused when `owner` isn't signed in to one.
fn providers_given(owner: &Profile, providers: &[Provider]) -> Result<Vec<Provider>> {
    let mut providers = providers.to_vec();
    providers.sort();
    providers.dedup();
    for provider in &providers {
        if !owner.is_configured(*provider) {
            bail!(
                "'{}' isn't signed in to {provider}, and its workers run on its sign-ins: {}",
                owner.name,
                owner.login_hint(*provider)
            );
        }
    }
    Ok(providers)
}

fn check_workiq(owner: &Profile, workiq: bool) -> Result<()> {
    if workiq && owner.config.workiq.is_none() {
        bail!(
            "'{}' isn't signed in to Work IQ, and its workers use its account: {}",
            owner.name,
            owner.workiq_login_hint()
        );
    }
    Ok(())
}

/// The folders `owner` shares that `names` names, each once and without its MCP servers.
fn folders_given(owner: &Profile, names: &[String]) -> Result<Vec<Share>> {
    let shares = owner.shares()?;
    let mut folders: Vec<Share> = Vec::new();
    for folder in names {
        if folder == DATA_SHARE {
            bail!("every worker has its own data folder; pick folders you share");
        }
        let share = shares
            .get(folder)
            .ok_or_else(|| anyhow!("you share no folder '{folder}'"))?;
        if !folders.iter().any(|f| f.name == share.name) {
            folders.push(Share {
                mcp: BTreeMap::new(),
                ..share.clone()
            });
        }
    }
    Ok(folders)
}

/// Shares its owner's folder `folder` on a worker, as its owner does, with the MCP servers the
/// worker is given there (see [`folders_given`] and [`mcp::give`]).
fn share_as_owner(shares: &mut ShareStore, folder: &Share) -> Result<()> {
    shares.add_with(
        &folder.name,
        &folder.path,
        folder.max_access,
        folder.checks.clone(),
        folder.worktrees,
    )?;
    shares.set_task_limit(&folder.name, folder.task_limit)?;
    for (name, server) in &folder.mcp {
        shares.add_mcp(&folder.name, name, server.clone())?;
    }
    Ok(())
}

fn finish(
    owner: &Profile,
    owner_addr: EndpointAddr,
    mut worker: Profile,
    providers: Vec<Provider>,
    folders: Vec<Share>,
    start_with_owner: bool,
    workiq: bool,
) -> Result<Created> {
    worker.config.providers = providers;
    worker.config.start_with_owner = start_with_owner;
    worker.config.workiq_from_owner = workiq;
    worker.save()?;
    if !folders.is_empty() {
        worker.update_shares(|shares| {
            for folder in &folders {
                share_as_owner(shares, folder)?;
            }
            Ok(())
        })?;
    }
    let id = worker.identity()?.public();
    let mut granted = vec![DATA_SHARE.to_owned()];
    granted.extend(folders.iter().map(|f| f.name.clone()));
    worker.update_trust(|trust| {
        trust.allow(TrustedPeer {
            name: owner.name.clone(),
            id: owner_addr.id,
            addrs: owner_addr.addrs.clone(),
            can_delegate: true,
            can_upgrade: false,
            can_control: true,
            paused: false,
            tasks_per_hour: OWN_TASKS_PER_HOUR,
            // Each folder caps it at the most its owner allows there.
            access: folders
                .iter()
                .map(|f| f.max_access)
                .max()
                .unwrap_or(Access::ReadOnly),
            shares: granted,
            m365: None,
            own: true,
            github: None,
            agents: Vec::new(),
        });
        Ok(())
    })?;
    let entry = TrustedPeer {
        name: worker.name.clone(),
        id,
        addrs: Default::default(),
        can_delegate: false,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: OWN_TASKS_PER_HOUR,
        access: Access::ReadOnly,
        shares: vec![DATA_SHARE.to_owned()],
        m365: None,
        own: true,
        github: None,
        agents: Vec::new(),
    };
    Ok(Created { worker, id, entry })
}

/// Changes to a worker, in the names and forms of [`WorkerSpec`]: what is left out stays as
/// it is.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerEdit {
    /// Null, or no words, clears it.
    #[serde(default, deserialize_with = "given")]
    pub role: Option<Option<String>>,
    #[serde(default)]
    pub providers: Option<Vec<Provider>>,
    /// All the folders it works in, besides its data folder.
    #[serde(default)]
    pub folders: Option<Vec<String>>,
    #[serde(default)]
    pub workiq: Option<bool>,
    /// All the MCP servers it has in its folders.
    #[serde(default)]
    pub mcp: Option<Vec<WorkerMcp>>,
    /// All the skills of its owner's that it follows.
    #[serde(default)]
    pub skills: Option<Vec<String>>,
    #[serde(default)]
    pub memory: Option<MemoryEdit>,
    #[serde(default)]
    pub start_with_owner: Option<bool>,
}

/// Changes to a worker's memory (see [`memory::Memory`]): what is left out stays as it is.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryEdit {
    /// All the topics it reads; none clears them.
    #[serde(default)]
    pub context: Option<Vec<String>>,
    /// Null, or no name, clears it.
    #[serde(default, deserialize_with = "given")]
    pub lessons: Option<Option<String>>,
    /// Null goes back to the default.
    #[serde(default, deserialize_with = "given")]
    pub retention_days: Option<Option<u32>>,
}

/// A field that is there, null or not: one left out is `None` by its default.
fn given<'de, D, T>(field: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(field).map(Some)
}

/// A worker just changed (see [`edit`]).
#[derive(Debug)]
pub struct Edited {
    pub worker: Profile,
    /// What changed, in words: empty when it already was as asked.
    pub changes: Vec<String>,
    /// A worker that runs reads some of it only when it starts.
    pub read_on_start: bool,
}

/// Changes `owner`'s digital worker `name` as `edit` says, held to what [`create`] and
/// [`memory::configure`] hold it to. All of it is checked first: a refusal names the field,
/// and nothing has changed. What is saved is put back when the rest can't be. Edits of a worker
/// take turns, so the folders of one replace those of the one before. A folder that stays keeps
/// its settings, and its MCP servers unless `edit` lists them, also one its owner no longer
/// shares. The role, providers, folders, MCP servers, skills and memory of a worker that runs a
/// factory agent's release come from that release, so they are refused.
pub fn edit(owner: &Profile, name: &str, edit: &WorkerEdit) -> Result<Edited> {
    let found = worker_of(owner, name)?;
    // Held from the first read to the last save.
    let _shares = FileLock::acquire(&found.shares_path())?;
    let _config = FileLock::acquire(&found.config_path())?;
    let mut worker = worker_of(owner, name)?;
    let of_release: Vec<&str> = [
        ("role", edit.role.is_some()),
        ("providers", edit.providers.is_some()),
        ("folders", edit.folders.is_some()),
        ("mcp", edit.mcp.is_some()),
        ("skills", edit.skills.is_some()),
        ("memory", edit.memory.is_some()),
    ]
    .into_iter()
    .filter_map(|(field, asked)| asked.then_some(field))
    .collect();
    if !of_release.is_empty() {
        not_set_by_release(&worker).with_context(|| of_release.join(", "))?;
    }

    let was = worker.config.clone();
    let mut now = was.clone();
    if let Some(role) = &edit.role {
        now.role = role_given(role.as_deref()).context("role")?;
    }
    if let Some(providers) = &edit.providers {
        now.providers = providers_given(owner, providers).context("providers")?;
    }
    if let Some(workiq) = edit.workiq {
        check_workiq(owner, workiq).context("workiq")?;
        now.workiq_from_owner = workiq;
    }
    if let Some(names) = &edit.skills {
        now.skills = skills::given(owner, names).context("skills")?;
    }
    if let Some(start) = edit.start_with_owner {
        now.start_with_owner = start;
    }
    let mut topics = Vec::new();
    if let Some(asked) = &edit.memory {
        if let Some(lessons) = &asked.lessons {
            now.memory.lessons = lessons
                .as_deref()
                .map(|topic| topic.trim().to_owned())
                .filter(|topic| !topic.is_empty());
            memory::check_lessons(&owner.name, now.memory.lessons.as_deref())
                .context("memory.lessons")?;
        }
        if let Some(days) = asked.retention_days {
            memory::check_retention(days).context("memory.retention_days")?;
            now.memory.retention_days = days;
        }
        if let Some(context) = &asked.context {
            now.memory.context = context
                .iter()
                .map(|topic| topic.trim().to_owned())
                .filter(|topic| !topic.is_empty())
                .collect();
            let lessons = now.memory.lessons.as_deref();
            topics = memory::check_context(&worker, &now.memory.context, lessons)
                .context("memory.context")?;
            if now.memory.context == was.memory.context {
                topics.clear();
            }
        }
    }
    let had = worker.shares()?;
    let mut shares = had.clone();
    let folders = match &edit.folders {
        Some(names) => folder_changes(owner, &mut shares, names).context("folders")?,
        None => None,
    };
    if let Some(asked) = &edit.mcp {
        mcp::give(owner, &mut shares.shares, asked).context("mcp")?;
    }
    // A deployed worker may have the server without the sign-in, and still changes the rest.
    if edit.mcp.is_some() || edit.workiq.is_some() {
        mcp::check_sign_in(&shares.shares, now.workiq_from_owner).context("mcp, workiq")?;
    }

    worker.config = now.clone();
    let mut files = vec![worker.shares_path(), worker.config_path()];
    for topic in &topics {
        files.push(topic.path_in(&worker)?);
    }
    // Held until the edit is saved or put back, so that putting it back undoes nobody else's
    // change of a topic.
    let _topics = memory::lock_topics(&worker, &topics)?;
    let before = Before::read(files)?;
    let save = || {
        if shares != had {
            shares.save(&worker.shares_path())?;
        }
        memory::copy_topics(&worker, &topics)?;
        if now != was {
            worker.write_config()?;
        }
        anyhow::Ok(())
    };
    let saved = match &folders {
        // The allowlist is read before anything is saved, and saved last: the settings history
        // records its change only once the rest is there.
        Some(folders) => worker
            .update_trust(|trust| {
                folders.grant(trust, &owner.name, &shares, false);
                save()
            })
            .map(|_| ()),
        None => save(),
    };
    saved.map_err(|error| before.put_back(error))?;
    let (added, removed) = folders
        .map(|folders| (folders.added, folders.removed))
        .unwrap_or_default();
    Ok(Edited {
        worker,
        changes: changes(&was, &now, &added, &removed, mcp::changes(&had, &shares)),
        // Its shared folders are watched while it runs, but its allowlist, which lets its
        // owner give it tasks in a new one, isn't. Its skills are read for each task.
        read_on_start: now.role != was.role
            || now.providers != was.providers
            || now.memory != was.memory
            || !added.is_empty(),
    })
}

/// Refuses a change to what a factory agent's release sets on `worker` (its role, providers,
/// models, folders, MCP servers, skills and memory) while it runs one, also when its release
/// can't be read.
pub fn not_set_by_release(worker: &Profile) -> Result<()> {
    if let Some(pin) = saved_pin(worker)? {
        bail!(
            "Set by release {} of factory agent {}: change them there",
            pin.version,
            pin.agent
        );
    }
    Ok(())
}

/// Files as they were before an [`edit`] saved any of them; none for one that wasn't there.
struct Before(Vec<(PathBuf, Option<Vec<u8>>)>);

impl Before {
    fn read(files: Vec<PathBuf>) -> Result<Self> {
        files
            .into_iter()
            .map(|path| match std::fs::read(&path) {
                Ok(bytes) => Ok((path, Some(bytes))),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok((path, None)),
                Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
            })
            .collect::<Result<_>>()
            .map(Self)
    }

    /// Puts back each file that changed, after `error`: the error to answer with, which also
    /// names the files that couldn't be put back.
    fn put_back(&self, error: anyhow::Error) -> anyhow::Error {
        let mut left = Vec::new();
        for (path, was) in &self.0 {
            if std::fs::read(path).ok() == *was {
                continue;
            }
            let done = match was {
                Some(bytes) => write_atomic_private(path, bytes),
                None => std::fs::remove_file(path).map_err(Into::into),
            };
            if let Err(e) = done {
                left.push(format!("{} ({e:#})", path.display()));
            }
        }
        if left.is_empty() {
            return error;
        }
        error.context(format!(
            "part of the change was saved and couldn't be undone, in {}",
            left.join(", ")
        ))
    }
}

/// What an [`edit`] changes about the folders a worker works in.
struct FolderChanges {
    added: Vec<Share>,
    removed: Vec<String>,
}

impl FolderChanges {
    /// Has `owner` give the worker tasks in the folders it shares then, `shares`, with the most
    /// access its owner had and one of them allows; or, with `access_stays`, the access they had:
    /// a release set it, and each folder's own most access holds all the same.
    fn grant(&self, trust: &mut TrustStore, owner: &str, shares: &ShareStore, access_stays: bool) {
        let most = |folders: &[Share]| {
            folders
                .iter()
                .filter(|folder| folder.name != DATA_SHARE)
                .map(|folder| folder.max_access)
                .max()
                .unwrap_or(Access::ReadOnly)
        };
        let Some(entry) = trust.peers.iter_mut().find(|p| p.name == owner) else {
            return;
        };
        entry.shares.retain(|name| !self.removed.contains(name));
        for folder in &self.added {
            if !entry.shares.contains(&folder.name) {
                entry.shares.push(folder.name.clone());
            }
        }
        if !access_stays {
            entry.access = entry
                .access
                .max(most(&self.added))
                .min(most(&shares.shares));
        }
    }
}

/// Changes a worker's `shares` for it to work in `names`, and returns what changed; none when it
/// does already. The caller holds their lock until they are saved.
fn folder_changes(
    owner: &Profile,
    shares: &mut ShareStore,
    names: &[String],
) -> Result<Option<FolderChanges>> {
    let has: Vec<String> = shares
        .shares
        .iter()
        .filter(|folder| folder.name != DATA_SHARE)
        .map(|folder| folder.name.clone())
        .collect();
    let new: Vec<String> = names
        .iter()
        .filter(|name| !has.contains(name))
        .cloned()
        .collect();
    let added = folders_given(owner, &new)?;
    let removed: Vec<String> = has
        .into_iter()
        .filter(|name| !names.contains(name))
        .collect();
    if added.is_empty() && removed.is_empty() {
        return Ok(None);
    }
    for name in &removed {
        shares.remove(name)?;
    }
    for folder in &added {
        share_as_owner(shares, folder)?;
    }
    Ok(Some(FolderChanges { added, removed }))
}

/// What changed on a worker from `was` to `now`, in words; `mcp` is that for its MCP servers.
fn changes(
    was: &ProfileConfig,
    now: &ProfileConfig,
    added: &[Share],
    removed: &[String],
    mcp: Vec<String>,
) -> Vec<String> {
    let mut changes = Vec::new();
    if now.role != was.role {
        changes.push(match &now.role {
            Some(role) => format!("role set to {role:?}"),
            None => "role cleared".to_owned(),
        });
    }
    if now.providers != was.providers {
        let names: Vec<String> = now.providers.iter().map(|p| p.to_string()).collect();
        changes.push(format!("providers set to {}", listed(&names)));
    }
    changes.extend(added.iter().map(|f| format!("folder {} added", f.name)));
    changes.extend(removed.iter().map(|name| format!("folder {name} removed")));
    changes.extend(mcp);
    if now.workiq_from_owner != was.workiq_from_owner {
        let on = if now.workiq_from_owner { "on" } else { "off" };
        changes.push(format!("Work IQ turned {on}"));
    }
    if now.skills != was.skills {
        changes.push(format!("skills set to {}", listed(&now.skills)));
    }
    if now.memory.context != was.memory.context {
        let topics = listed(&now.memory.context);
        changes.push(format!("memory topics set to {topics}"));
    }
    if now.memory.lessons != was.memory.lessons {
        let topic = now.memory.lessons.as_deref().unwrap_or("none");
        changes.push(format!("lessons topic set to {topic}"));
    }
    if now.memory.retention_days != was.memory.retention_days {
        changes.push(match now.memory.retention_days {
            Some(days) => format!("lessons kept {days} days"),
            None => "lessons kept as long as by default".to_owned(),
        });
    }
    if now.start_with_owner != was.start_with_owner {
        changes.push(if now.start_with_owner {
            "starts with its owner's agent".to_owned()
        } else {
            "no longer starts with its owner's agent".to_owned()
        });
    }
    changes
}

fn listed(names: &[String]) -> String {
    if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    }
}

/// `owner`'s digital worker `name`.
pub fn worker_of(owner: &Profile, name: &str) -> Result<Profile> {
    let root = owner.dir.parent().context("profile has no parent folder")?;
    let worker = Profile::open_in(root, name)?;
    if worker.config.owner.as_deref() != Some(owner.name.as_str())
        || !worker.dir.join("profile.json").is_file()
    {
        bail!("'{name}' isn't a digital worker of '{}'", owner.name);
    }
    Ok(worker)
}

/// The names of the profiles among `entries`, those of a profiles folder, in order; none when it
/// isn't there.
fn profile_names(entries: io::Result<std::fs::ReadDir>) -> io::Result<Vec<String>> {
    let entries = match entries {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut names = Vec::new();
    for entry in entries {
        if let Ok(name) = entry?.file_name().into_string()
            && validate_name(&name).is_ok()
        {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// `owner`'s digital workers, by name.
pub fn workers_of(owner: &Profile) -> Result<Vec<Profile>> {
    let root = owner.dir.parent().context("profile has no parent folder")?;
    let Ok(entries) = std::fs::read_dir(root) else {
        return Ok(Vec::new());
    };
    let mut workers: Vec<Profile> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| validate_name(name).is_ok())
        .filter_map(|name| Profile::open_in(root, &name).ok())
        .filter(|p| {
            p.config.owner.as_deref() == Some(owner.name.as_str())
                && p.dir.join("profile.json").is_file()
        })
        .collect();
    workers.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(workers)
}

/// The endpoint ids of `owner`'s digital workers, without those deleted meanwhile.
pub fn worker_ids(owner: &Profile) -> Result<Vec<EndpointId>> {
    workers_of(owner)?
        .iter()
        .filter_map(|w| match w.identity() {
            Err(_) if !w.dir.is_dir() => None,
            key => Some(key.map(|key| key.public())),
        })
        .collect()
}

/// The folders `worker` shares besides its data folder.
pub fn folders(worker: &Profile) -> Vec<String> {
    worker
        .shares()
        .map(|s| {
            s.shares
                .into_iter()
                .filter(|f| f.name != DATA_SHARE)
                .map(|f| f.name)
                .collect()
        })
        .unwrap_or_default()
}

/// Whether the owner whose shared folders are `owners` shares `folder` of a worker's: one of
/// them has its name and its path.
pub fn shared_by_owner(owners: &ShareStore, folder: &Share) -> bool {
    owners
        .get(&folder.name)
        .is_some_and(|theirs| same_folder(&theirs.path, &folder.path))
}

/// A worker's folders as they were before [`save_folders`], to undo it.
struct SavedFolders {
    shares: Before,
    /// Its owner's entry on its allowlist, as it was and as it was saved, when that changed.
    entry: Option<(TrustedPeer, TrustedPeer)>,
}

impl SavedFolders {
    /// Puts `worker`'s folders back as they were, after `error`: the error to answer with, which
    /// also names what couldn't be put back. What another command changed since of what its owner
    /// may do stays.
    fn undo(self, worker: &Profile, error: anyhow::Error) -> anyhow::Error {
        let error = self.shares.put_back(error);
        let Some((was, saved)) = self.entry else {
            return error;
        };
        let undone = worker.update_trust(|trust| {
            if let Some(entry) = trust.peers.iter_mut().find(|p| p.name == was.name) {
                if entry.shares == saved.shares {
                    entry.shares = was.shares;
                }
                if entry.access == saved.access {
                    entry.access = was.access;
                }
            }
            Ok(())
        });
        match undone {
            Ok(_) => error,
            Err(e) => error.context(format!(
                "part of the change was saved and couldn't be undone, in {}'s allowlist ({e:#})",
                worker.name
            )),
        }
    }
}

/// Saves `shares` as `worker`'s and takes its folders `removed` out of what its allowlist lets
/// `owner` give it tasks in: both, or neither. The caller holds the lock of its shares, and
/// records the change on the deployment it runs, if any (see [`folders_changed`]).
fn save_folders(
    owner: &Profile,
    worker: &Profile,
    shares: ShareStore,
    removed: Vec<String>,
) -> Result<SavedFolders> {
    let before = Before::read(vec![worker.shares_path()])?;
    let change = FolderChanges {
        added: Vec::new(),
        removed,
    };
    let runs_release = !matches!(saved_pin(worker), Ok(None));
    let mut entry = None;
    let saved = shares.save(&worker.shares_path()).and_then(|()| {
        if change.removed.is_empty() {
            return Ok(());
        }
        worker.update_trust(|trust| {
            let was = trust.get_by_name(&owner.name).cloned();
            change.grant(trust, &owner.name, &shares, runs_release);
            entry = was.zip(trust.get_by_name(&owner.name).cloned());
            Ok(())
        })?;
        Ok(())
    });
    saved.map_err(|error| before.put_back(error))?;
    Ok(SavedFolders {
        shares: before,
        entry,
    })
}

/// Takes `folder`, which `owner` doesn't share (see [`shared_by_owner`]), off its digital
/// worker `name`, and out of what the worker's allowlist lets its owner give it tasks in. Its
/// files stay. Unlike an [`edit`] of the folders, it is also for a worker that runs a factory
/// agent's release: it only takes away what its owner no longer stands behind, and the
/// deployment and its record lose the folder too.
pub fn take_off(owner: &Profile, name: &str, folder: &str) -> Result<Edited> {
    let found = worker_of(owner, name)?;
    // Held from the first read to the last save, as an edit does: the owner's first, as when a
    // worker follows a change of them.
    let _owners = KeptLock::acquire(&owner.shares_path())?;
    let _shares = FileLock::acquire(&found.shares_path())?;
    let worker = worker_of(owner, name)?;
    ensure!(
        folder != DATA_SHARE,
        "'{DATA_SHARE}' is {name}'s own data folder, which stays"
    );
    let mut shares = worker.shares()?;
    let taken = shares
        .get(folder)
        .with_context(|| format!("{name} has no folder '{folder}'"))?;
    ensure!(
        !shared_by_owner(&owner.shares()?, taken),
        "you share folder '{folder}': to take it off {name}, change the folders {name} works in"
    );
    ensure!(
        !is_evaluation_folder(owner, taken),
        "'{folder}' is the folder {name}'s evaluation runs in: it goes when that ends"
    );
    shares.remove(folder)?;
    let gone = FolderChange::new(folder, FolderHow::Removed, "taken off by its owner");
    let removed = vec![folder.to_owned()];
    let saved = save_folders(owner, &worker, shares, removed)?;
    // Last: a record can't be taken back.
    folders_changed(owner, &worker, &[gone], &owner.name)
        .context("recording it on its deployment")
        .map_err(|error| saved.undo(&worker, error))?;
    Ok(Edited {
        worker,
        changes: vec![format!("folder {folder} removed")],
        read_on_start: false,
    })
}

/// Asks the running agent of `owner`'s digital worker `worker` to use what its saved allowlist
/// lets its owner do now, after a command changed that. Returns whether it has to be restarted
/// for it instead: never one that doesn't run, which reads it as it starts.
pub async fn must_restart(owner: &Profile, worker: &Profile) -> bool {
    if !worker.is_running() {
        return false;
    }
    let trust = worker.trust().ok();
    let entry = trust.as_ref().and_then(|t| t.get_by_name(&owner.name));
    match entry {
        Some(entry) => Agent::request_running_allowlist(worker, entry.id)
            .await
            .is_err(),
        None => true,
    }
}

/// Has the running agents of `owner`'s digital workers `names` use what they let their owner do
/// now (see [`must_restart`]). Returns a line for each that has to be restarted for that.
pub async fn restart_notes(owner: &Profile, names: &BTreeSet<&str>) -> Vec<String> {
    let mut notes = Vec::new();
    for name in names {
        if let Ok(worker) = worker_of(owner, name)
            && must_restart(owner, &worker).await
        {
            notes.push(format!(
                "{name} is running and didn't confirm that it uses what you may do on it now: \
                 restart it to apply that."
            ));
        }
    }
    notes
}

/// Deletes `owner`'s digital worker `name`: its identity, provider homes and
/// profile folder (allowlist, folder settings, audit log, runs). Its data folder
/// stays, and a factory agent's deployment on it ends first (see
/// [`crate::factory::deploy::worker_deleted`]). Refused while it runs; the caller takes
/// it off the owner's allowlist and squads (see [`forget`]). Returns the factory agents
/// whose deployment ended.
pub fn delete(owner: &Profile, name: &str) -> Result<Vec<String>> {
    let worker = worker_of(owner, name)?;
    if worker.is_running() {
        bail!("'{name}' is running; stop it before deleting it");
    }
    let ended = crate::factory::deploy::worker_deleted(owner, name, &owner.name)?;
    worker.delete()?;
    Ok(ended)
}

/// Takes deleted worker `name` off `owner`'s saved allowlist and out of its saved
/// squads (the web UI changes its running agent's instead). Returns the squads it
/// was in.
pub fn forget(owner: &Profile, name: &str) -> Result<Vec<String>> {
    owner.update_trust(|trust| Ok(trust.remove(name)))?;
    // Saving a squads file where there is none would clear those a running agent uses.
    if !owner.squads_path().is_file() {
        return Ok(Vec::new());
    }
    let (left, _) = crate::plan::SquadStore::update(&owner.squads_path(), |squads| {
        Ok(squads.remove_member(name))
    })?;
    Ok(left)
}

/// What a worker's process is doing, as far as its owner's agent knows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Process {
    /// Started by this agent and running.
    Running { since_ms: u128 },
    /// Stopped by its owner.
    Stopped { at_ms: u128 },
    /// Ended on its own, with its exit code and the end of its log. This agent starts it
    /// again at `restart_at_ms`, unless it is stopped or started before.
    Exited {
        at_ms: u128,
        code: Option<i32>,
        log: String,
        restart_at_ms: Option<u128>,
    },
    /// Running, but not started by this agent.
    Elsewhere,
    /// Not running.
    Off,
}

struct Running {
    /// Its profile, whose instance lock a stop waits for.
    worker: Profile,
    /// Names this run: its processes use the profile only while it is permitted to (see
    /// [`Profile::permits_run`]).
    run: String,
    since_ms: u128,
    /// The worker's input: `/quit` asks it to stop, and it stops when this closes.
    input: Input,
    kill: Option<oneshot::Sender<()>>,
    ended: watch::Receiver<bool>,
    stopping: bool,
}

/// A line for a worker's input, and where to say that it is written.
type InputLine = (&'static str, oneshot::Sender<io::Result<()>>);

/// Asks a worker to stop; its input closes after it.
const QUIT: &str = "/quit\n";

/// A worker's input, written on a thread of its own: on Windows a write to a pipe is a
/// blocking call, which nothing interrupts and a tokio runtime that ends would wait for.
/// It closes after [`QUIT`], once this is dropped, or when the worker's run is over
/// ([`InputRun`]), though a process that the worker started may hold it, full, without reading.
#[derive(Clone)]
struct Input {
    lines: std::sync::mpsc::Sender<InputLine>,
    over: Arc<AtomicBool>,
}

/// The run of a worker whose [`Input`] this is from: it is over once this is dropped.
struct InputRun(Arc<AtomicBool>);

impl Drop for InputRun {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

impl Input {
    /// Writes to `pipe`, whose writes return at once when it is full (see [`never_blocks`]).
    fn new(mut pipe: impl io::Write + Send + 'static) -> io::Result<Self> {
        let (lines, asked) = std::sync::mpsc::channel::<InputLine>();
        let over = Arc::new(AtomicBool::new(false));
        let ended = over.clone();
        std::thread::Builder::new()
            .name("proofkin-worker-input".into())
            .spawn(move || {
                for (line, written) in asked {
                    // One whose asker stopped waiting must not reach the worker later.
                    let given_up = || line != QUIT && written.is_closed();
                    let done = write_until(&mut pipe, line.as_bytes(), &ended, given_up);
                    let _ = written.send(done);
                    if line == QUIT || ended.load(Ordering::Acquire) {
                        break;
                    }
                }
            })?;
        Ok(Self { lines, over })
    }

    fn run(&self) -> InputRun {
        InputRun(self.over.clone())
    }

    /// Hands `line` to the worker's input. The answer comes once it is written, or closes
    /// when the input is closed. Any but [`QUIT`] is taken back when the answer is dropped
    /// before it is written.
    fn send(&self, line: &'static str) -> oneshot::Receiver<io::Result<()>> {
        let (written, answer) = oneshot::channel();
        let _ = self.lines.send((line, written));
        answer
    }
}

/// Ends what [`write_until`] wrote of a line it gave up on: no command of a worker ends so, and
/// the next line starts afresh.
const NO_COMMAND: &[u8] = b"?\n";

/// Writes `line` to `pipe`, waiting for room while it is full, until `over` or `given_up`.
fn write_until(
    pipe: &mut impl io::Write,
    line: &[u8],
    over: &AtomicBool,
    given_up: impl Fn() -> bool,
) -> io::Result<()> {
    let mut left = line;
    let mut gave_up = false;
    while !left.is_empty() {
        // Before each write: a pipe with room again must not take the rest of it.
        if !gave_up && given_up() {
            if left.len() == line.len() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            gave_up = true;
            left = NO_COMMAND;
        }
        match pipe.write(left) {
            // Full: Windows says that it wrote nothing.
            Ok(0) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Ok(written) => {
                left = &left[written..];
                continue;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
        if over.load(Ordering::Acquire) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        std::thread::sleep(INPUT_POLL);
    }
    pipe.flush()
}

/// Makes a write to `pipe` return at once when it is full. Only this end's: a read of the
/// other still waits.
#[cfg(unix)]
fn never_blocks(pipe: &io::PipeWriter) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let fd = pipe.as_raw_fd();
    // SAFETY: `pipe` keeps the descriptor open, and this only reads its flags.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: as above, and this only sets a flag.
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Makes a write to `pipe` return at once when it is full. Only this end's: a read of the
/// other still waits.
#[cfg(windows)]
fn never_blocks(pipe: &io::PipeWriter) -> io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    const PIPE_NOWAIT: u32 = 1;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetNamedPipeHandleState(
            pipe: *mut c_void,
            mode: *const u32,
            collect: *const u32,
            timeout: *const u32,
        ) -> i32;
    }
    // SAFETY: the handle is the open pipe's, `mode` is readable, and null leaves the rest as
    // it is.
    let set = unsafe {
        SetNamedPipeHandleState(
            pipe.as_raw_handle(),
            &PIPE_NOWAIT,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if set == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// How workers run: the `proofkin` program and the network they join.
#[derive(Debug, Clone)]
pub struct Launch {
    pub exe: PathBuf,
    pub network: Network,
    /// With [`Network::Local`], the IP they listen on (their owner's; default
    /// 127.0.0.1).
    pub ip: Option<IpAddr>,
    /// The bridge, for workers that run Claude or Codex.
    pub bridge: Option<PathBuf>,
}

/// How long a [`Supervisor`] waits before it acts on its own.
#[derive(Debug, Clone, Copy)]
pub struct Waits {
    /// How long a worker that starts with its owner, found running outside this agent
    /// (when it starts), gets to connect to it before it is ended there and started here.
    pub to_connect: Duration,
    /// When a worker that stopped on its own starts again: 5 s after its first stop,
    /// twice as long after each stop that follows, up to 5 minutes, and 5 s again after
    /// a run of 10 minutes.
    pub restart: crate::service::Retry,
    /// How long a worker gets to quit when asked, before it is ended.
    pub quit: Duration,
    /// How long a stop then waits for the process it ended to be gone.
    pub end: Duration,
    /// How long a stop waits, once a worker's process has ended, for its profile's lock.
    pub unlock: Duration,
}

impl Default for Waits {
    fn default() -> Self {
        Self {
            to_connect: Duration::from_secs(60),
            restart: crate::service::Retry::default(),
            quit: STOP_GRACE,
            end: KILL_WAIT,
            unlock: UNLOCK_WAIT,
        }
    }
}

/// A worker's next start after it stopped on its own.
struct Restart {
    /// The wait before it: grows while the worker keeps stopping.
    wait: Duration,
    /// The start it waits for, if any. A stop or another start cancels it.
    pending: Option<u64>,
}

/// What a start came to.
#[derive(Debug, PartialEq, Eq)]
enum Launched {
    Started,
    /// Another process runs the worker.
    Outside,
    /// A stop asked for the worker's end before its process started, or it was a start again
    /// that a stop, or another start, cancelled.
    Cancelled,
}

/// Starts and stops an owner's digital workers as background agents of this one. It starts
/// again those that stop on their own, and takes over those that start with it but run
/// outside it, out of its reach.
pub struct Supervisor {
    owner: Profile,
    agent: Agent,
    launch: Launch,
    waits: Waits,
    running: Mutex<HashMap<String, Running>>,
    /// Taken after `running` when both are.
    restarts: Mutex<HashMap<String, Restart>>,
    /// Taken after `running` and `restarts` when they are.
    ended: Mutex<HashMap<String, Process>>,
    /// Why a stop of a worker gave up, until it is stopped or started again: what the stop
    /// waited for may still hold its profile. Taken after `running` when both are.
    gave_up: Mutex<HashMap<String, String>>,
    /// Workers found running outside this agent that it watches.
    outside: Mutex<HashSet<String>>,
    turns: AtomicU64,
    /// Held while a run's leave to use its worker's profile is given or taken back, by threads
    /// that only do that or start a worker: what they wait for may be stuck.
    permits: Arc<Mutex<()>>,
    /// Set when its owner's agent stops: nothing starts any more.
    closing: AtomicBool,
    changed: broadcast::Sender<String>,
}

impl Supervisor {
    /// A supervisor for `owner`'s workers, which dial `agent` (the owner's).
    pub fn new(owner: Profile, agent: Agent, launch: Launch) -> Arc<Self> {
        Self::with_waits(owner, agent, launch, Waits::default())
    }

    /// [`Self::new`], waiting `waits` before it acts on its own.
    pub fn with_waits(owner: Profile, agent: Agent, launch: Launch, waits: Waits) -> Arc<Self> {
        let supervisor = Arc::new(Self {
            owner,
            agent,
            launch,
            waits,
            running: Mutex::new(HashMap::new()),
            restarts: Mutex::new(HashMap::new()),
            ended: Mutex::new(HashMap::new()),
            gave_up: Mutex::new(HashMap::new()),
            outside: Mutex::new(HashSet::new()),
            turns: AtomicU64::new(0),
            permits: Arc::default(),
            closing: AtomicBool::new(false),
            changed: broadcast::channel(64).0,
        });
        supervisor.agent.set_worker_supervisor(&supervisor);
        supervisor
    }

    pub(crate) fn worker(&self, name: &str) -> Option<Profile> {
        worker_of(&self.owner, name).ok()
    }

    /// Gets a worker's name when its process starts, pauses, resumes or ends.
    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.changed.subscribe()
    }

    /// What `worker`'s process is doing.
    pub fn process(&self, worker: &Profile) -> Process {
        if let Some(r) = self.running.lock().unwrap().get(&worker.name) {
            return Process::Running {
                since_ms: r.since_ms,
            };
        }
        if worker.is_running() {
            return Process::Elsewhere;
        }
        self.ended
            .lock()
            .unwrap()
            .get(&worker.name)
            .cloned()
            .unwrap_or(Process::Off)
    }

    /// The command that runs `worker`, in its run `run`, as a background agent dialing the
    /// owner at `ticket`.
    fn command(&self, worker: &Profile, run: &str, ticket: &str) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(&self.launch.exe);
        // This worker belongs to its boss's supervisor, not to the sign-in service.
        tokio::process::Command::env_remove(&mut cmd, crate::service::SERVICE_ENV);
        cmd.env(SUPERVISED_RUN, run)
            .env(SUPERVISED_RUN_OF, &worker.dir);
        cmd.arg("--name").arg(&worker.name);
        cmd.arg("--supervised-by").arg(&self.owner.name);
        let providers = &worker.config.providers;
        if !providers.is_empty() {
            let list: Vec<String> = providers.iter().map(Provider::to_string).collect();
            cmd.arg("--providers").arg(list.join(",")).arg("--serve");
            if let Some(bridge) = &self.launch.bridge
                && providers.iter().any(|p| *p != Provider::Copilot)
            {
                cmd.arg("--bridge").arg(bridge);
            }
        }
        if self.launch.network == Network::Local {
            let ip = self.launch.ip.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
            cmd.args(["--network", "local", "--listen"])
                .arg(SocketAddr::new(ip, 0).to_string());
        }
        cmd.arg("--peer").arg(ticket);
        // Its own process group: Ctrl+C in the owner's terminal is for the owner,
        // which then stops its workers cleanly.
        #[cfg(windows)]
        cmd.creation_flags(0x0000_0200); // CREATE_NEW_PROCESS_GROUP
        #[cfg(unix)]
        cmd.process_group(0);
        cmd
    }

    /// Starts `owner`'s worker `name` as a background agent that dials this one; its
    /// output goes to `agent.log` in its profile folder. Should it stop on its own, it
    /// starts again after a wait (see [`Waits::restart`]), until it is stopped. Fails when it
    /// was stopped before its process started, or hasn't started within [`START_WAIT`].
    pub async fn start(self: &Arc<Self>, name: &str) -> Result<()> {
        match self.launch_within(name, START_WAIT).await? {
            Launched::Outside => {
                if let Some(why) = self.gave_up_on(name) {
                    bail!("'{name}' can't start again yet: {why}");
                }
                bail!("'{name}' is already running, started outside this agent")
            }
            Launched::Cancelled => Err(not_started_error(name)),
            Launched::Started => Ok(()),
        }
    }

    /// Starts worker `name` as [`Self::start`] does, or with `restart`, as that start
    /// again, unless a stop or another start cancelled it.
    async fn launch(self: &Arc<Self>, name: &str, restart: Option<u64>) -> Result<Launched> {
        self.launch_apart(name, restart, Arc::default(), |log| {
            std::fs::File::create(log)
        })
        .await
    }

    /// [`Self::launch`] of worker `name`, waited for at most `within`. A start that takes longer
    /// goes on if a stop finds it by then, and starts nothing if not.
    async fn launch_within(self: &Arc<Self>, name: &str, within: Duration) -> Result<Launched> {
        let given_up = Arc::new(AtomicBool::new(false));
        let start = self.launch_apart(name, None, given_up.clone(), |log| {
            std::fs::File::create(log)
        });
        if let Ok(started) = tokio::time::timeout(within, start).await {
            return started;
        }
        let running = self.running.lock().unwrap();
        given_up.store(true, Ordering::Release);
        let within = wait_in_words(within);
        if running.contains_key(name) {
            bail!(
                "'{name}' hasn't started within {within}, as its log or its program doesn't open: it runs once they do, unless it is stopped before"
            );
        }
        bail!("'{name}' isn't started: its profile couldn't be read within {within}")
    }

    /// [`Self::launch_with`] on a thread of its own: what it waits for may be stuck, which must
    /// hold up neither this runtime nor its end. The start goes on if this is dropped.
    async fn launch_apart(
        self: &Arc<Self>,
        name: &str,
        restart: Option<u64>,
        given_up: Arc<AtomicBool>,
        open_log: impl FnOnce(&Path) -> io::Result<std::fs::File> + Send + 'static,
    ) -> Result<Launched> {
        let (done, started) = oneshot::channel();
        let (this, worker) = (self.clone(), name.to_owned());
        let runtime = tokio::runtime::Handle::current();
        std::thread::Builder::new()
            .name("proofkin-worker-start".into())
            .spawn(move || {
                let _runtime = runtime.enter();
                let launched = this.launch_with(&worker, restart, &given_up, open_log);
                drop(this);
                let _ = done.send(launched);
            })
            .with_context(|| format!("starting '{name}'"))?;
        started
            .await
            .with_context(|| format!("the start of '{name}' failed"))?
    }

    /// [`Self::launch`], unless `given_up` by the time a stop would find it, with `open_log` to
    /// open the worker's log. That and the start of the process may block, so no lock is held
    /// meanwhile: a stop finds the worker running, and its limits hold.
    fn launch_with(
        self: &Arc<Self>,
        name: &str,
        restart: Option<u64>,
        given_up: &AtomicBool,
        open_log: impl FnOnce(&Path) -> io::Result<std::fs::File>,
    ) -> Result<Launched> {
        let owner = self.owner.reload()?;
        let worker = worker_of(&owner, name)?;
        if let Some(p) = worker
            .config
            .providers
            .iter()
            .find(|p| !owner.is_configured(**p))
        {
            bail!(
                "'{}' isn't signed in to {p}, and '{name}' runs on its sign-ins: {}",
                owner.name,
                owner.login_hint(*p)
            );
        }
        let ticket = Ticket {
            name: owner.name.clone(),
            addr: self.agent.addr(),
        }
        .encode();
        let (worker_input, input) = io::pipe()?;
        never_blocks(&input)?;
        let input = Input::new(input)?;
        let input_run = input.run();
        let (kill, kill_rx) = oneshot::channel();
        let (ended_tx, ended) = watch::channel(false);
        let run = new_run();
        // Before the lock, which a stop needs: this look may block.
        let outside = worker.is_running();
        // Held until it's recorded, so two starts can't both run it.
        let mut running = self.running.lock().unwrap();
        let mut restarts = self.restarts.lock().unwrap();
        if let Some(turn) = restart
            && restarts.get(name).is_none_or(|r| r.pending != Some(turn))
        {
            return Ok(Launched::Cancelled);
        }
        if running.contains_key(name) {
            if let Some(why) = self.gave_up_on(name) {
                bail!("'{name}' can't start again yet: {why}");
            }
            bail!("'{name}' is already running");
        }
        // Looked at under the lock, as the stop of all does after it says so: either that finds
        // this start, or this start finds it.
        if self.closing.load(Ordering::Acquire) || given_up.load(Ordering::Acquire) {
            return Ok(Launched::Cancelled);
        }
        if outside {
            return Ok(Launched::Outside);
        }
        running.insert(
            name.to_owned(),
            Running {
                worker: worker.clone(),
                run: run.clone(),
                since_ms: now_ms(),
                input,
                kill: Some(kill),
                ended,
                stopping: false,
            },
        );
        // This start is in place of one that waits.
        let replaced = restart.is_none().then(|| restarts.remove(name)).flatten();
        self.gave_up.lock().unwrap().remove(name);
        drop(restarts);
        drop(running);
        let log_path = log_path(&worker);
        let spawned = self.spawn(&worker, &run, &ticket, worker_input, &log_path, open_log);
        let (mut child, mut output) = match spawned {
            Ok(Some(spawned)) => spawned,
            failed => {
                if let Err(error) = revoke(&self.permits, &worker, &run) {
                    eprintln!(
                        "could not take back digital worker {name}'s leave to run: {error:#}"
                    );
                }
                let stopped = self.not_started(name, replaced);
                let _ = ended_tx.send(true);
                return match failed {
                    Err(error) if !stopped => Err(error),
                    _ => Ok(Launched::Cancelled),
                };
            }
        };
        let first = child.id();
        // A start again keeps its wait, which grows if it stops on its own again soon.
        if let Some(next) = self.restarts.lock().unwrap().get_mut(name) {
            next.pending = None;
        }
        self.ended.lock().unwrap().remove(name);
        let this = self.clone();
        let name = name.to_owned();
        let profile = worker.clone();
        tokio::spawn(async move {
            let left = |status| until_not_replaced(&profile, first, status);
            let end_left = || end_replacement(&profile, first, &run);
            let status = wait(&mut child, kill_rx, output.closed(), left, end_left).await;
            drop(input_run);
            // Before the worker can start again, which empties the log.
            output.retire().await;
            this.finished(&name, status, &log_path);
            let _ = ended_tx.send(true);
        });
        let _ = self.changed.send(worker.name);
        Ok(Launched::Started)
    }

    /// Starts `worker`'s process for its run `run`, with its output going to `log_path`, unless
    /// a stop asked for its end while the log opened: then there is none. One that a stop comes
    /// too late for finds that `run` isn't permitted any more, and doesn't run the worker.
    fn spawn(
        &self,
        worker: &Profile,
        run: &str,
        ticket: &str,
        input: io::PipeReader,
        log_path: &Path,
        open_log: impl FnOnce(&Path) -> io::Result<std::fs::File>,
    ) -> Result<Option<(Child, Output)>> {
        let log = open_log(log_path).with_context(|| format!("creating {}", log_path.display()))?;
        {
            let _permits = self.permits.lock().unwrap();
            worker.permit_run(run)?;
        }
        // After the permit is given: a stop that took it back before asked for the end first.
        let stopping = self
            .running
            .lock()
            .unwrap()
            .get(&worker.name)
            .is_some_and(|r| r.stopping);
        if stopping {
            return Ok(None);
        }
        let output_log = log.try_clone()?;
        let (output, worker_output) = io::pipe()?;
        let child = self
            .command(worker, run, ticket)
            .stdin(Stdio::from(input))
            .stdout(Stdio::from(worker_output))
            .stderr(Stdio::from(log))
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("starting {}", self.launch.exe.display()))?;
        Ok(Some((child, Output::keep(output, output_log)?)))
    }

    /// Takes back the run of worker `name`, whose process didn't start. Returns whether a stop
    /// asked for its end meanwhile. If none did, the start again it `replaced` is still due.
    fn not_started(self: &Arc<Self>, name: &str, replaced: Option<Restart>) -> bool {
        let mut running = self.running.lock().unwrap();
        let stopped = running.remove(name).is_some_and(|r| r.stopping);
        let mut restarts = self.restarts.lock().unwrap();
        if stopped {
            restarts.remove(name);
            let stopped = Process::Stopped { at_ms: now_ms() };
            self.ended.lock().unwrap().insert(name.to_owned(), stopped);
        } else if let Some(replaced) = replaced {
            let due = replaced.pending.is_some();
            restarts.insert(name.to_owned(), replaced);
            // Its time may have come meanwhile, and passed.
            if due && !self.closing.load(Ordering::Acquire) {
                self.restart_later(&mut restarts, name);
            }
        }
        drop(restarts);
        drop(running);
        let _ = self.changed.send(name.to_owned());
        stopped
    }

    /// Schedules the next start again of worker `name`, after a start that failed. Returns the
    /// wait before it.
    fn restart_later(
        self: &Arc<Self>,
        restarts: &mut HashMap<String, Restart>,
        name: &str,
    ) -> Duration {
        let wait = self.schedule_restart(restarts, name, Duration::ZERO);
        if let Some(Process::Exited { restart_at_ms, .. }) =
            self.ended.lock().unwrap().get_mut(name)
        {
            *restart_at_ms = Some(now_ms() + wait.as_millis());
        }
        wait
    }

    /// Records how worker `name`'s process ended: stopped (by this agent, or going
    /// offline), or on its own, when it starts again after a wait.
    fn finished(self: &Arc<Self>, name: &str, status: Option<ExitStatus>, log: &Path) {
        // The log is read outside the lock, for an end on its own only: until the lock is
        // taken again, a stop still finds the worker running.
        let stopping = self
            .running
            .lock()
            .unwrap()
            .get(name)
            .is_some_and(|r| r.stopping);
        let log = if stopping {
            String::new()
        } else {
            log_tail(log, LOG_TAIL_LINES)
        };
        let at_ms = now_ms();
        let mut running = self.running.lock().unwrap();
        let ended = running.remove(name);
        let stopped = ended
            .as_ref()
            .is_some_and(|r| r.stopping || r.worker.reload().is_ok_and(|w| w.config.standby));
        let mut restarts = self.restarts.lock().unwrap();
        let process = if stopped {
            restarts.remove(name);
            Process::Stopped { at_ms }
        } else {
            let restart_at_ms = ended
                .filter(|_| !self.closing.load(Ordering::Acquire))
                .map(|r| {
                    let ran = at_ms.saturating_sub(r.since_ms);
                    let ran = Duration::from_millis(u64::try_from(ran).unwrap_or(u64::MAX));
                    at_ms + self.schedule_restart(&mut restarts, name, ran).as_millis()
                });
            Process::Exited {
                at_ms,
                code: status.and_then(|s| s.code()),
                log,
                restart_at_ms,
            }
        };
        self.ended.lock().unwrap().insert(name.to_owned(), process);
        drop(restarts);
        drop(running);
        let _ = self.changed.send(name.to_owned());
    }

    /// Schedules the start again of worker `name`, which stopped on its own after
    /// running for `ran`. Returns the wait before it.
    fn schedule_restart(
        self: &Arc<Self>,
        restarts: &mut HashMap<String, Restart>,
        name: &str,
        ran: Duration,
    ) -> Duration {
        let retry = self.waits.restart;
        let next = restarts.entry(name.to_owned()).or_insert(Restart {
            wait: retry.initial,
            pending: None,
        });
        let (wait, after) = restart_waits(&retry, next.wait, ran);
        let turn = self.turns.fetch_add(1, Ordering::Relaxed);
        *next = Restart {
            wait: after,
            pending: Some(turn),
        };
        let this = Arc::downgrade(self);
        let name = name.to_owned();
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            if let Some(this) = this.upgrade() {
                this.restart(&name, turn).await;
            }
        });
        wait
    }

    /// Starts again worker `name`, which stopped on its own, unless its start again
    /// `turn` was cancelled (it was stopped or started meanwhile) or is no longer wanted.
    async fn restart(self: &Arc<Self>, name: &str, turn: u64) {
        let wanted = !self.closing.load(Ordering::Acquire)
            && worker_of(&self.owner, name).is_ok_and(|w| !w.config.standby);
        if !wanted {
            self.cancel_restart(name, Some(turn));
            return;
        }
        match self.launch(name, Some(turn)).await {
            Ok(Launched::Started | Launched::Cancelled) => {}
            Ok(Launched::Outside) => {
                self.cancel_restart(name, Some(turn));
                if worker_of(&self.owner, name).is_ok_and(|w| w.config.start_with_owner) {
                    self.watch_outside(name);
                }
            }
            Err(error) => {
                let mut restarts = self.restarts.lock().unwrap();
                if restarts.get(name).is_none_or(|r| r.pending != Some(turn)) {
                    return;
                }
                let wait = self.restart_later(&mut restarts, name);
                drop(restarts);
                let _ = self.changed.send(name.to_owned());
                self.agent.report_worker_control(
                    true,
                    format!(
                        "Digital worker {name} could not start again: {error:#}; it tries again in {}",
                        wait_in_words(wait)
                    ),
                );
            }
        }
    }

    /// Forgets worker `name`'s start again (only `turn`, if given). Returns whether one
    /// was waiting.
    fn cancel_restart(&self, name: &str, turn: Option<u64>) -> bool {
        let mut restarts = self.restarts.lock().unwrap();
        let waiting = restarts
            .get(name)
            .and_then(|r| r.pending)
            .is_some_and(|pending| turn.is_none_or(|turn| turn == pending));
        if waiting {
            restarts.remove(name);
            if let Some(Process::Exited { restart_at_ms, .. }) =
                self.ended.lock().unwrap().get_mut(name)
            {
                *restart_at_ms = None;
            }
            drop(restarts);
            let _ = self.changed.send(name.to_owned());
        }
        waiting
    }

    /// Running workers drain on their own work lock and then exit as on Stop.
    pub async fn set_availability(
        self: &Arc<Self>,
        name: &str,
        state: ControlState,
        now: bool,
    ) -> Result<ControlStatus> {
        self.set_availability_with(name, state, now, None, None)
            .await
    }

    pub(crate) async fn set_availability_with(
        self: &Arc<Self>,
        name: &str,
        state: ControlState,
        now: bool,
        origin: Option<ControlOrigin>,
        on_wait: Option<&mut (dyn FnMut(usize) + Send)>,
    ) -> Result<ControlStatus> {
        let worker = worker_of(&self.owner, name)?;
        let follow = on_wait.is_some();
        if follow
            && state == ControlState::Online
            && worker.config.standby
            && worker.config.availability_requester == Some(self.agent.id())
        {
            // An Offline step is done at standby; a supervised worker may still be exiting.
            self.wait_offline_exit(&worker).await?;
        }
        if matches!(
            self.process(&worker),
            Process::Running { since_ms: _ } | Process::Elsewhere
        ) {
            return self
                .agent
                .request_peer_control_with(name, state, now, origin, on_wait)
                .await;
        }
        match state {
            ControlState::Online => {
                worker.set_availability(state, self.agent.id(), true, false, false)?;
                self.start(name).await?;
            }
            ControlState::Offline => {
                worker.set_availability(state, self.agent.id(), true, false, false)?;
                // One waiting to start again after stopping on its own stays stopped.
                self.cancel_restart(name, None);
            }
            ControlState::Paused => bail!("bring digital worker {name} online before pausing it"),
        }
        crate::audit::AuditLog::new(worker.audit_path()).record_control(
            &self.owner.name,
            Some(self.agent.id()),
            state,
            ControlStatus::Applied,
            origin,
        );
        let text = if state == ControlState::Online {
            format!("Starting digital worker {name}")
        } else {
            format!("Digital worker {name} is offline")
        };
        self.agent.report_worker_control(false, text);
        let _ = self.changed.send(name.to_owned());
        if follow && state == ControlState::Online {
            let id = worker.identity()?.public();
            tokio::time::timeout(Duration::from_secs(30), async {
                while !self
                    .agent
                    .peers()
                    .iter()
                    .any(|peer| peer.id == id && !peer.availability.standby)
                {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .with_context(|| format!("digital worker {name} did not connect after starting"))?;
        }
        Ok(ControlStatus::Applied)
    }

    async fn wait_offline_exit(&self, worker: &Profile) -> Result<()> {
        let supervised = self.running.lock().unwrap().contains_key(&worker.name);
        if supervised {
            let within = self.waits.quit + self.waits.unlock;
            tokio::time::timeout(within, async {
                while matches!(
                    self.process(worker),
                    Process::Running { since_ms: _ } | Process::Elsewhere
                ) {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .with_context(|| {
                let on = if self.running.lock().unwrap().contains_key(&worker.name) {
                    "its process to end"
                } else {
                    "its profile's lock, which a process still holds"
                };
                format!(
                    "digital worker {} did not finish going offline, so it isn't started again: gave up after {} waiting for {on}",
                    worker.name,
                    wait_in_words(within)
                )
            })?;
        }
        Ok(())
    }

    /// Asks a worker this agent started to change whether it takes new work.
    pub async fn set_paused(&self, name: &str, paused: bool) -> Result<()> {
        let not_running = || format!("'{name}' isn't running, or wasn't started by this agent");
        let (worker, input, mut ended) = {
            let running = self.running.lock().unwrap();
            let r = running
                .get(name)
                .filter(|r| !r.stopping)
                .with_context(not_running)?;
            (r.worker.clone(), r.input.clone(), r.ended.clone())
        };
        // Use the same control path as the Workers card when the worker supports it,
        // so the pause remains attributable to this agent rather than the worker itself.
        if self
            .agent
            .peers()
            .iter()
            .any(|peer| peer.name == name && peer.can_control)
        {
            let state = if paused {
                ControlState::Paused
            } else {
                ControlState::Online
            };
            self.agent.request_peer_control(name, state, false).await?;
            let _ = self.changed.send(name.to_owned());
            return Ok(());
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            let command = if paused { "/pause\n" } else { "/resume\n" };
            input.send(command).await.with_context(not_running)??;
            // If connected, wait for Load as well as the profile write: the worker
            // has applied the setting and this agent will schedule with it.
            let received = || {
                self.agent
                    .peers()
                    .iter()
                    .find(|peer| peer.name == name)
                    .is_none_or(|peer| peer.load.is_some_and(|load| load.paused == paused))
            };
            while worker.reload()?.config.paused != paused || !received() {
                tokio::select! {
                    _ = ended.wait_for(|ended| *ended) => bail!("'{name}' stopped"),
                    () = tokio::time::sleep(Duration::from_millis(100)) => {}
                }
            }
            Ok::<(), anyhow::Error>(())
        })
        .await
        .with_context(|| format!("'{name}' did not answer the pause control"))??;
        let _ = self.changed.send(name.to_owned());
        Ok(())
    }

    /// Stops worker `name` if this agent started it: asks it to quit (it says
    /// goodbye to its peers), and ends it if it hasn't quit after a while. Then it
    /// waits until the worker's instance lock is free, so a worker it stopped can be
    /// deleted or started again at once. One waiting to start again, after it stopped on
    /// its own, doesn't. Returns whether it was running here, or waiting to.
    ///
    /// Each wait has a limit (see [`Waits`]). When the worker's process or its profile's lock
    /// outlasts its own, this fails, naming it, and [`Self::start`] refuses to start the
    /// worker while it may still hold the profile.
    ///
    /// A process of the worker that this can't reach, as it is still being started or waits to
    /// replace the worker's own for an upgrade, doesn't run the worker after this: its leave to
    /// use the profile is taken back (see [`Profile::revoke_run`]).
    pub async fn stop(&self, name: &str) -> Result<bool> {
        self.stop_with(name, Profile::is_running).await
    }

    /// [`Self::stop`], with `held` to look whether an agent holds a worker's instance lock. That
    /// may block, so it runs on a thread of its own, and no lock is held meanwhile.
    async fn stop_with(
        &self,
        name: &str,
        held: impl Fn(&Profile) -> bool + Clone + Send + 'static,
    ) -> Result<bool> {
        let found = {
            let mut running = self.running.lock().unwrap();
            if let Some(r) = running.get_mut(name) {
                r.stopping = true;
                Ok((
                    r.worker.clone(),
                    r.run.clone(),
                    r.input.clone(),
                    r.ended.clone(),
                ))
            } else {
                let waiting = self
                    .restarts
                    .lock()
                    .unwrap()
                    .remove(name)
                    .is_some_and(|r| r.pending.is_some());
                if waiting {
                    let stopped = Process::Stopped { at_ms: now_ms() };
                    self.ended.lock().unwrap().insert(name.to_owned(), stopped);
                    let _ = self.changed.send(name.to_owned());
                }
                Err(waiting)
            }
        };
        let (worker, run, input, mut ended) = match found {
            Ok(run) => run,
            Err(waiting) => {
                self.still_holds(name, held).await?;
                return Ok(waiting);
            }
        };
        // The worker's end answers it: nothing waits for the write.
        drop(input.send(QUIT));
        let revoked = self.revoke_apart(&worker, run);
        let waits = self.waits;
        if tokio::time::timeout(waits.quit, ended.wait_for(|e| *e))
            .await
            .is_err()
        {
            // Without waiting for the peers: what holds them may be stuck.
            let on = match self.agent.connected_now(name) {
                Some(true) => "its tasks to stop and its connection to close",
                Some(false) => {
                    "its process, and those it started that keep its output open, to end"
                }
                None => "it to end",
            };
            self.agent.report_worker_control(
                true,
                format!(
                    "The stop of digital worker {name} gave up after {} waiting for {on}: it ends its process now",
                    wait_in_words(waits.quit)
                ),
            );
            // Taken only now: a stop dropped while it waited, as when the page that asked for
            // it closes, leaves it to the next one. Only this run's: it may have ended just now,
            // and another run of the worker be stopping in its place.
            let kill = {
                let mut running = self.running.lock().unwrap();
                let stopping = running
                    .get_mut(name)
                    .filter(|r| r.stopping && r.ended.same_channel(&ended));
                stopping.and_then(|r| r.kill.take())
            };
            if let Some(kill) = kill {
                let _ = kill.send(());
            }
            if tokio::time::timeout(waits.end, ended.wait_for(|e| *e))
                .await
                .is_err()
            {
                let _ = until_revoked(revoked).await;
                return Err(self.give_up(
                    name,
                    &ended,
                    format!(
                        "the stop of digital worker {name} gave up on its process, which still ran {} after it was ended",
                        wait_in_words(waits.end)
                    ),
                ));
            }
        }
        // Before the look at the lock: see `Profile::permits_run`.
        if let Err(why) = until_revoked(revoked).await {
            return Err(self.give_up(
                name,
                &ended,
                format!(
                    "the stop of digital worker {name} gave up on taking back its leave to run, so a process of it that still starts may run it: {why:#}"
                ),
            ));
        }
        // Another run of the worker started only once the lock was free, and may hold it now.
        let taken_again = || started_again(&self.running.lock().unwrap(), name, &ended);
        let on = match until_unlocked(&worker, waits.unlock, taken_again, held).await {
            Ok(true) => None,
            Ok(false) => Some(format!(
                "which another process still held {} after the worker's own ended",
                wait_in_words(waits.unlock)
            )),
            Err(why) => Some(format!("as it can't tell whether that is free: {why:#}")),
        };
        if let Some(on) = on {
            return Err(self.give_up(
                name,
                &ended,
                format!("the stop of digital worker {name} gave up on its profile's lock, {on}"),
            ));
        }
        let running = self.running.lock().unwrap();
        if !started_again(&running, name, &ended) {
            self.gave_up.lock().unwrap().remove(name);
        }
        Ok(true)
    }

    /// Fails when an earlier stop of worker `name` ended its process, but not what holds its
    /// profile, and that may still hold it.
    async fn still_holds(
        &self,
        name: &str,
        held: impl Fn(&Profile) -> bool + Send + 'static,
    ) -> Result<()> {
        let Some(why) = self.gave_up_on(name) else {
            return Ok(());
        };
        let (owner, worker) = (self.owner.clone(), name.to_owned());
        let look = move || worker_of(&owner, &worker).is_ok_and(|worker| held(&worker));
        let held = look_apart(self.waits.unlock, look).await;
        // It may have been started again meanwhile.
        if self.gave_up_on(name).as_ref() != Some(&why) {
            return Ok(());
        }
        match held {
            Ok(false) => Ok(()),
            Ok(true) => bail!("{why}"),
            Err(error) => bail!("{why}; whether its profile is free by now is unknown: {error:#}"),
        }
    }

    /// Takes back the leave of `worker`'s run `run` to use its profile, on a thread of its own:
    /// the disk it is on may be stuck.
    fn revoke_apart(&self, worker: &Profile, run: String) -> oneshot::Receiver<Result<()>> {
        let (done, revoked) = oneshot::channel();
        let (permits, worker) = (self.permits.clone(), worker.clone());
        let started = std::thread::Builder::new()
            .name("proofkin-worker-stop".into())
            .spawn(move || {
                let _ = done.send(revoke(&permits, &worker, &run));
            });
        if let Err(error) = started {
            eprintln!("could not start the thread that ends a digital worker's run: {error}");
        }
        revoked
    }

    /// Keeps why the stop of worker `name`'s run whose end `ended` tells gave up, for the
    /// worker's next start to say, unless it started again since.
    fn give_up(&self, name: &str, ended: &watch::Receiver<bool>, why: String) -> anyhow::Error {
        let running = self.running.lock().unwrap();
        if !started_again(&running, name, ended) {
            let mut gave_up = self.gave_up.lock().unwrap();
            gave_up.insert(name.to_owned(), why.clone());
        }
        anyhow!(why)
    }

    /// Why the last stop of worker `name` gave up, if it did.
    fn gave_up_on(&self, name: &str) -> Option<String> {
        self.gave_up.lock().unwrap().get(name).cloned()
    }

    /// Starts the owner's workers that start with it. Returns each one's outcome. One
    /// found running outside this agent is left there if it connects to this agent
    /// within [`Waits::to_connect`]; if not, it is ended there and started here.
    pub async fn start_all(self: &Arc<Self>) -> Vec<(String, Result<()>)> {
        let starts = workers_of(&self.owner)
            .unwrap_or_default()
            .into_iter()
            .filter(|w| w.config.start_with_owner && !w.config.standby)
            .map(|w| async move {
                let started = match self.launch_within(&w.name, START_WAIT).await {
                    Ok(Launched::Outside) => {
                        self.watch_outside(&w.name);
                        Err(anyhow!(
                            "'{}' is already running, started outside this agent: unless it connects to this agent within {}, it is ended there and started here",
                            w.name,
                            wait_in_words(self.waits.to_connect)
                        ))
                    }
                    Ok(Launched::Cancelled) => Err(not_started_error(&w.name)),
                    Ok(Launched::Started) => Ok(()),
                    Err(error) => Err(error),
                };
                (w.name, started)
            });
        futures_util::future::join_all(starts).await
    }

    /// Watches worker `name`, which starts with this agent but runs outside it. Once it
    /// connects to this agent, it is left there; if it stops there, it is started here;
    /// if it does neither within [`Waits::to_connect`], it is ended there and started
    /// here, where it runs supervised.
    fn watch_outside(self: &Arc<Self>, name: &str) {
        let id = match worker_of(&self.owner, name).and_then(|w| w.identity()) {
            Ok(key) => key.public(),
            Err(error) => {
                self.agent.report_worker_control(
                    true,
                    format!(
                        "Digital worker {name} runs outside this agent, which can't tell whether it connects: {error:#}"
                    ),
                );
                return;
            }
        };
        if !self.outside.lock().unwrap().insert(name.to_owned()) {
            return;
        }
        let this = Arc::downgrade(self);
        let name = name.to_owned();
        let deadline = tokio::time::Instant::now() + self.waits.to_connect;
        tokio::spawn(async move {
            while let Some(supervisor) = this.upgrade() {
                if !supervisor.look_outside(&name, id, deadline).await {
                    supervisor.outside.lock().unwrap().remove(&name);
                    return;
                }
                drop(supervisor);
                tokio::time::sleep(OUTSIDE_POLL).await;
            }
        });
    }

    /// One look at worker `name` (its key `id`), running outside this agent, which
    /// takes it over at `deadline`. Returns whether to look again.
    async fn look_outside(
        self: &Arc<Self>,
        name: &str,
        id: EndpointId,
        deadline: tokio::time::Instant,
    ) -> bool {
        let Ok(worker) = worker_of(&self.owner, name) else {
            return false;
        };
        if self.closing.load(Ordering::Acquire)
            || !worker.config.start_with_owner
            || worker.config.standby
            || self.running.lock().unwrap().contains_key(name)
        {
            return false;
        }
        if self.agent.peers().iter().any(|peer| peer.id == id) {
            self.agent.report_worker_control(
                false,
                format!(
                    "Digital worker {name} runs outside this agent and is connected to it: it is left there"
                ),
            );
            return false;
        }
        if !worker.is_running() {
            let (warn, text) = match self.launch(name, None).await {
                Ok(Launched::Outside) => return true,
                Ok(Launched::Cancelled) => return false,
                Ok(Launched::Started) => (
                    false,
                    format!("Digital worker {name} stopped outside this agent: it runs here now"),
                ),
                Err(error) => (
                    true,
                    format!(
                        "Digital worker {name} stopped outside this agent, and could not start here: {error:#}"
                    ),
                ),
            };
            self.agent.report_worker_control(warn, text);
            return false;
        }
        if tokio::time::Instant::now() < deadline {
            return true;
        }
        let waited = wait_in_words(self.waits.to_connect);
        let taken_over = match end_outside(&worker).await {
            Ok(()) => self.start(name).await,
            Err(error) => Err(error),
        };
        let text = match taken_over {
            Ok(()) => format!(
                "Digital worker {name} ran outside this agent and didn't connect to it within {waited}: it was ended there and runs here now"
            ),
            Err(error) => format!(
                "Digital worker {name} runs outside this agent and didn't connect to it within {waited}, but it could not be taken over: {error:#}. Stop it there (/quit or Ctrl+C), then start it here (Digital workers, or proofkin peers online {name})"
            ),
        };
        self.agent.report_worker_control(true, text);
        false
    }

    /// Stops every worker this agent started, and those waiting to start again, when its
    /// owner's agent stops: from then on, none starts. Says on stderr which stops gave up, and
    /// on what.
    pub async fn stop_all(&self) {
        self.closing.store(true, Ordering::Release);
        let mut names: Vec<String> = self.running.lock().unwrap().keys().cloned().collect();
        names.extend(
            self.restarts
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, r)| r.pending.is_some())
                .map(|(name, _)| name.clone()),
        );
        names.sort();
        names.dedup();
        let stops = futures_util::future::join_all(names.iter().map(|n| self.stop(n))).await;
        for error in stops.into_iter().filter_map(Result::err) {
            eprintln!("{error:#}");
        }
    }
}

/// Why worker `name`, whose start came to [`Launched::Cancelled`], doesn't run.
fn not_started_error(name: &str) -> anyhow::Error {
    anyhow!("'{name}' isn't started: it was stopped, or this agent is stopping")
}

/// A name for a run of a worker, which no other run has.
fn new_run() -> String {
    data_encoding::HEXLOWER.encode(&iroh::SecretKey::generate().to_bytes()[..16])
}

/// Which run of digital worker `profile` this process is part of, if the worker's owner's agent
/// started it, or the process that it replaces. That run may use the profile only while
/// [`Profile::permits_run`] says so.
pub fn supervised_run(profile: &Profile) -> Option<String> {
    let of = std::env::var_os(SUPERVISED_RUN_OF)?;
    same_folder(Path::new(&of), &profile.dir)
        .then(|| std::env::var(SUPERVISED_RUN).ok())
        .flatten()
}

/// Takes back the leave of `worker`'s run `run` to use its profile, if a later one doesn't have
/// it by now: `permits` keeps one from getting it meanwhile.
fn revoke(permits: &Mutex<()>, worker: &Profile, run: &str) -> Result<()> {
    let _permits = permits.lock().unwrap();
    worker.revoke_run(run)
}

/// Waits for what [`Supervisor::revoke_apart`] gave, for at most [`REVOKE_WAIT`].
async fn until_revoked(revoked: oneshot::Receiver<Result<()>>) -> Result<()> {
    tokio::time::timeout(REVOKE_WAIT, revoked)
        .await
        .with_context(|| {
            format!(
                "its profile's folder didn't answer within {}",
                wait_in_words(REVOKE_WAIT)
            )
        })?
        .context("the thread that does it didn't run")?
}

/// Whether another run of worker `name` is in place of the one whose end `ended` tells.
fn started_again(
    running: &HashMap<String, Running>,
    name: &str,
    ended: &watch::Receiver<bool>,
) -> bool {
    running
        .get(name)
        .is_some_and(|r| !r.ended.same_channel(ended))
}

/// The wait before a worker that stopped on its own starts again, given the wait its last
/// stop set and how long it ran; and the wait its next stop starts from.
fn restart_waits(
    retry: &crate::service::Retry,
    wait: Duration,
    ran: Duration,
) -> (Duration, Duration) {
    let wait = retry.after_run(wait, ran);
    (wait, (wait * 2).min(retry.max))
}

/// A wait as the feed says it: "5 s", "2 min".
pub(crate) fn wait_in_words(wait: Duration) -> String {
    let secs = wait.as_secs_f64().ceil() as u64;
    if secs < 120 {
        format!("{secs} s")
    } else {
        format!("{} min", secs.div_ceil(60))
    }
}

/// Ends the process that runs `worker` outside this agent, and the processes it started,
/// then waits for its instance lock to be free.
async fn end_outside(worker: &Profile) -> Result<()> {
    let recorded = worker
        .instance_process()
        .context("it didn't record its process (an older Proofkin may run it)")?;
    tokio::task::spawn_blocking(move || end_recorded(recorded)).await??;
    let deadline = tokio::time::Instant::now() + OUTSIDE_END_WAIT;
    while worker.is_running() {
        ensure!(
            tokio::time::Instant::now() < deadline,
            "it was ended, but its instance lock is still held"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}

/// Ends `recorded`'s process and those it started, if it is still the process that
/// recorded itself (one with its ID that started when it says) and isn't this one.
fn end_recorded(recorded: InstanceProcess) -> Result<()> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    ensure!(
        recorded.pid != std::process::id(),
        "it runs in this process"
    );
    let mut system = System::new().map_err(|e| anyhow!("could not list processes: {e}"))?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().without_tasks(),
    );
    let pid = Pid::from_u32(recorded.pid);
    // Start times are in whole seconds, which the system may round either way.
    let started = system
        .process(pid)
        .filter(|p| crate::evidence::process_is_live(p))
        .map(sysinfo::Process::start_time)
        .filter(|started| started.abs_diff(recorded.started) <= 1)
        .context("the process it recorded has ended (an older Proofkin may run it)")?;
    let protected = HashSet::from([Pid::from_u32(std::process::id())]);
    crate::evidence::end_process_trees(&mut system, &[pid], &protected, |p| {
        p.start_time() >= started
    });
    Ok(())
}

/// The input of a digital worker run by its owner's agent, line by line. It closes when
/// that agent stops or ends, and the worker then stops; should it still run
/// [`INPUT_CLOSED_GRACE`] later, it ends itself, so it never runs on unsupervised.
pub fn owner_input() -> mpsc::UnboundedReceiver<io::Result<String>> {
    let grace = input_closed_grace();
    read_owner_input(io::stdin(), grace, move || {
        crate::watchdog::say(&format!(
            "the owner's agent closed this digital worker's input {} s ago, and it hasn't stopped since: ending it",
            grace.as_secs()
        ));
        std::process::exit(1);
    })
}

/// [`INPUT_CLOSED_GRACE`], or `PROOFKIN_TEST_INPUT_CLOSED_GRACE_MS` milliseconds in tests.
fn input_closed_grace() -> Duration {
    std::env::var("PROOFKIN_TEST_INPUT_CLOSED_GRACE_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map_or(INPUT_CLOSED_GRACE, Duration::from_millis)
}

/// Reads `input` line by line on a thread of its own. Once it closes, or can't be read,
/// waits `grace`, then calls `end`.
fn read_owner_input(
    input: impl io::Read + Send + 'static,
    grace: Duration,
    end: impl FnOnce() + Send + 'static,
) -> mpsc::UnboundedReceiver<io::Result<String>> {
    use std::io::BufRead;
    let (lines, received) = mpsc::unbounded_channel();
    let failed = lines.clone();
    let reader = std::thread::Builder::new()
        .name("proofkin-owner-input".into())
        .spawn(move || {
            for line in io::BufReader::new(input).lines() {
                let unreadable = line.is_err();
                // Its agent may have stopped listening while it stops: read on until the
                // input closes all the same.
                let _ = lines.send(line);
                if unreadable {
                    break;
                }
            }
            drop(lines);
            std::thread::sleep(grace);
            end();
        });
    if let Err(error) = reader {
        let _ = failed.send(Err(error));
    }
    received
}

/// Ends this process, a digital worker its owner took offline, should it still run
/// [`OFFLINE_STOP_WAIT`] after its work was done: its owner's agent only waits for its end. On
/// a thread of its own, so what the stop is stuck on can't hold it up.
pub fn end_if_stuck_offline(agent: &Agent) {
    let end = |why: &str| {
        crate::watchdog::say(why);
        std::process::exit(1);
    };
    limit_offline_stop(agent, OFFLINE_STOP_WAIT, end, |limit| {
        std::thread::Builder::new()
            .name("proofkin-offline-stop".into())
            .spawn(limit)
            .map(drop)
    });
}

/// Calls `end` after `within`, with what the stop of the digital worker `agent` gave up on. It
/// doesn't keep `agent` meanwhile, which would hold up the very stop it limits. `start` runs
/// the limit on a thread of its own. When it can't, this runtime does, which holds unless the
/// runtime itself is stuck: ending the worker at once instead would lose what its connections
/// still carry, such as its last task's result (#3219).
fn limit_offline_stop(
    agent: &Agent,
    within: Duration,
    end: impl Fn(&str) + Clone + Send + 'static,
    start: impl FnOnce(Box<dyn FnOnce() + Send>) -> io::Result<()>,
) {
    let ending = || {
        let (name, stops_on) = (agent.name().to_owned(), agent.stops_on());
        let end = end.clone();
        move || {
            end(&format!(
                "digital worker {name} went offline {} s ago, and its stop gave up on {}: ending it",
                within.as_secs(),
                stops_on()
            ));
        }
    };
    let on_thread = ending();
    let started = start(Box::new(move || {
        std::thread::sleep(within);
        on_thread();
    }));
    if let Err(error) = started {
        crate::watchdog::say(&format!(
            "digital worker {}: could not start the thread that limits how long its stop takes, so its runtime does: {error}",
            agent.name()
        ));
        let on_runtime = ending();
        tokio::spawn(async move {
            tokio::time::sleep(within).await;
            on_runtime();
        });
    }
}

/// Waits until no agent holds `worker`'s instance lock, or `taken_again` says that one took it
/// since it was free, for at most `within`. Returns whether it was free, as `held` tells, and
/// fails when that never did.
async fn until_unlocked(
    worker: &Profile,
    within: Duration,
    taken_again: impl Fn() -> bool,
    held: impl Fn(&Profile) -> bool + Clone + Send + 'static,
) -> Result<bool> {
    let deadline = tokio::time::Instant::now() + within;
    let mut was_held = false;
    loop {
        let (worker, held) = (worker.clone(), held.clone());
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match look_apart(left, move || held(&worker)).await {
            Ok(false) => return Ok(true),
            Ok(true) => was_held = true,
            Err(_) if was_held => {}
            Err(error) => return Err(error),
        }
        if taken_again() {
            return Ok(true);
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(false);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// What `look` finds in a worker's profile, waited for at most `within`. It looks on a thread of
/// its own: what it waits for may be stuck, which must hold up neither this runtime nor its end.
async fn look_apart(
    within: Duration,
    look: impl FnOnce() -> bool + Send + 'static,
) -> Result<bool> {
    let (done, looked) = oneshot::channel();
    std::thread::Builder::new()
        .name("proofkin-worker-look".into())
        .spawn(move || {
            let _ = done.send(look());
        })
        .context("starting the thread that looks at it")?;
    tokio::time::timeout(within, looked)
        .await
        .with_context(|| {
            format!(
                "its profile's folder didn't answer within {}",
                wait_in_words(within)
            )
        })?
        .context("the thread that looks at it failed")
}

/// A worker's output, copied to its log until every process that has the output closed it, or
/// this is retired or dropped. The copy has a thread of its own: on Windows a pipe is read by a
/// blocking call, and a tokio runtime that ends waits for those on its own threads, for as long
/// as any process keeps the output open (#4663). It reads only what is there, so a process that
/// keeps the output open can't hold the thread, the pipe and the log once the run is over.
struct Output {
    retired: Arc<AtomicBool>,
    copied: oneshot::Receiver<io::Result<()>>,
}

impl Output {
    fn keep(output: io::PipeReader, log: std::fs::File) -> io::Result<Self> {
        let retired = Arc::new(AtomicBool::new(false));
        let (closed, copied) = oneshot::channel();
        let retire = retired.clone();
        std::thread::Builder::new()
            .name("proofkin-worker-output".into())
            .spawn(move || {
                // The pipe and the log are closed before this says so.
                let _ = closed.send(copy_output(output, log, &retire));
            })?;
        Ok(Self { retired, copied })
    }

    /// Waits until every process that has the output closed it.
    async fn closed(&mut self) -> io::Result<()> {
        (&mut self.copied).await.unwrap_or(Ok(()))
    }

    /// Ends the copy, once it has what was written until now, though a process may still have
    /// the output open. The pipe and the log are closed after it.
    async fn retire(mut self) {
        self.retired.store(true, Ordering::Release);
        if !self.copied.is_terminated()
            && let Err(error) = self.closed().await
        {
            eprintln!("could not keep the worker's output: {error}");
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.retired.store(true, Ordering::Release);
    }
}

/// Copies `output` to `log` until it closes, or until `retired`, then only what it still holds.
fn copy_output(
    mut output: io::PipeReader,
    mut log: std::fs::File,
    retired: &AtomicBool,
) -> io::Result<()> {
    use std::io::{Read, Write};
    let mut buffer = [0; 8 * 1024];
    let mut left = OUTPUT_HELD;
    let mut idle = Duration::from_millis(1);
    loop {
        let last = retired.load(Ordering::Acquire);
        if !readable(&output, if last { Duration::ZERO } else { idle })? {
            if last {
                return Ok(());
            }
            idle = (idle * 2).min(OUTPUT_POLL);
            continue;
        }
        let room = if last {
            left.min(buffer.len())
        } else {
            buffer.len()
        };
        let read = match output.read(&mut buffer[..room]) {
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if read == 0 {
            return Ok(());
        }
        log.write_all(&buffer[..read])?;
        idle = Duration::from_millis(1);
        if last {
            left -= read;
            if left == 0 {
                return Ok(());
            }
        }
    }
}

/// Whether a read of `pipe` returns at once, with what it holds or because it closed. Waits up
/// to `within` when it doesn't.
#[cfg(unix)]
fn readable(pipe: &io::PipeReader, within: Duration) -> io::Result<bool> {
    use std::os::fd::AsRawFd;
    let mut asked = libc::pollfd {
        fd: pipe.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let within = libc::c_int::try_from(within.as_millis()).unwrap_or(libc::c_int::MAX);
    loop {
        // SAFETY: `asked` is one writable pollfd, whose descriptor `pipe` keeps open.
        match unsafe { libc::poll(&mut asked, 1, within) } {
            -1 => {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
            ready => return Ok(ready > 0),
        }
    }
}

/// Whether a read of `pipe` returns at once, with what it holds or because it closed. Waits
/// `within` when it doesn't.
#[cfg(windows)]
fn readable(pipe: &io::PipeReader, within: Duration) -> io::Result<bool> {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn PeekNamedPipe(
            pipe: *mut c_void,
            buffer: *mut c_void,
            size: u32,
            read: *mut u32,
            available: *mut u32,
            left: *mut u32,
        ) -> i32;
    }
    let mut available = 0u32;
    // SAFETY: the handle is the open pipe's; no buffer is given, and `available` is writable.
    let peeked = unsafe {
        PeekNamedPipe(
            pipe.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut available,
            std::ptr::null_mut(),
        )
    };
    if peeked == 0 {
        let error = io::Error::last_os_error();
        // Closed: a read says so.
        return if error.kind() == io::ErrorKind::BrokenPipe {
            Ok(true)
        } else {
            Err(error)
        };
    }
    if available == 0 && !within.is_zero() {
        std::thread::sleep(within);
    }
    Ok(available > 0)
}

/// Waits for a worker's process to end, or ends it when `kill` says so. A replacement
/// inherits the old worker's pipes: its input is kept open for it after the process has
/// ended, until its output closes, or until `left`, given how the process ended, finds that
/// no replacement has them. After a `kill`, `end_left` ends the replacement that may already
/// be in the process's place.
async fn wait<L: Future<Output = ()>, E: Future<Output = ()>>(
    child: &mut Child,
    kill: oneshot::Receiver<()>,
    output: impl Future<Output = io::Result<()>>,
    left: impl FnOnce(Option<ExitStatus>) -> L,
    end_left: impl FnOnce() -> E,
) -> Option<ExitStatus> {
    tokio::select! {
        status = async {
            let mut output = std::pin::pin!(async {
                if let Err(error) = output.await {
                    eprintln!("could not keep the worker's output: {error}");
                }
            });
            let mut closed = false;
            let status = loop {
                tokio::select! {
                    status = child.wait() => break status.ok(),
                    () = &mut output, if !closed => closed = true,
                }
            };
            if !closed {
                tokio::select! {
                    () = output => {}
                    () = left(status) => {}
                }
            }
            status
        } => status,
        Ok(()) = kill => {
            let _ = child.kill().await;
            let status = child.wait().await.ok();
            end_left().await;
            status
        }
    }
}

/// The process that runs `worker` in place of its process `first`, as it recorded itself.
fn replacement(worker: &Profile, first: Option<u32>) -> Option<InstanceProcess> {
    worker
        .instance_process()
        .filter(|recorded| runs_instead(recorded, first))
}

/// Whether `recorded` still runs, and isn't process `first`.
fn runs_instead(recorded: &InstanceProcess, first: Option<u32>) -> bool {
    // Start times are in whole seconds, which the system may round either way.
    Some(recorded.pid) != first
        && InstanceProcess::of(recorded.pid)
            .is_some_and(|now| now.started.abs_diff(recorded.started) <= 1)
}

/// Ends the replacement that runs `worker` in place of its process `first`, as after an upgrade,
/// and the processes it started: `first` is the only one its supervisor has a handle to. It may
/// run the worker before `first` has ended. Only one that recorded itself as part of the run
/// `run`: an agent that someone else started with the profile since isn't this run's to end. One
/// that still waits for the worker's lock hasn't recorded itself, and ends without running the
/// worker once it sees that its run isn't permitted any more.
async fn end_replacement(worker: &Profile, first: Option<u32>, run: &str) {
    let recorded = worker.instance_process_of(run);
    let Some(recorded) = recorded.filter(|recorded| runs_instead(recorded, first)) else {
        return;
    };
    let ended = tokio::task::spawn_blocking(move || end_recorded(recorded)).await;
    if let Err(error) = ended.unwrap_or_else(|error| Err(error.into())) {
        eprintln!(
            "could not end the process that runs digital worker {} in place of its first: {error:#}",
            worker.name
        );
    }
}

/// Waits until no replacement runs `worker`, whose process `first` ended with `status` while
/// its output stayed open. Only a process that recorded itself in the worker's profile, or
/// holds its lock, is one: any other that a worker started may keep the output open for good.
async fn until_not_replaced(worker: &Profile, first: Option<u32>, status: Option<ExitStatus>) {
    // A worker that restarts ends as one asked to quit does.
    if !status.is_some_and(|status| status.success()) {
        return;
    }
    let mut deadline = tokio::time::Instant::now() + HANDOVER_WAIT;
    loop {
        if replacement(worker, first).is_some() {
            deadline = tokio::time::Instant::now() + HANDOVER_WAIT;
        } else {
            // One that went offline isn't replaced.
            let offline = worker.reload().is_ok_and(|w| w.config.standby);
            // The lock tells of an older Proofkin, which doesn't record itself.
            if (offline || tokio::time::Instant::now() >= deadline) && !worker.is_running() {
                return;
            }
        }
        tokio::time::sleep(HANDOVER_POLL).await;
    }
}

/// Where a worker its owner's agent starts writes its output.
pub(crate) fn log_path(worker: &Profile) -> PathBuf {
    worker.dir.join("agent.log")
}

/// The end of the log at `path`, in whole lines (at most [`LOG_END_BYTES`]; empty when there is
/// no log), and whether earlier lines were left out.
pub(crate) fn log_end(path: &Path) -> io::Result<(String, bool)> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((String::new(), false)),
        Err(e) => return Err(e),
    };
    let start = file.metadata()?.len().saturating_sub(LOG_END_BYTES);
    // From the byte before, so a line that starts right there is kept whole.
    file.seek(SeekFrom::Start(start.saturating_sub(1)))?;
    let mut end = Vec::new();
    file.take(LOG_END_BYTES + 1).read_to_end(&mut end)?;
    if start > 0 {
        let line = end.iter().position(|b| *b == b'\n').map_or(0, |at| at + 1);
        end.drain(..line);
    }
    Ok((String::from_utf8_lossy(&end).into_owned(), start > 0))
}

/// The last `lines` lines of the log at `path` (at most 4000 characters).
fn log_tail(path: &Path, lines: usize) -> String {
    let text = std::fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let all: Vec<&str> = text.lines().collect();
    let tail = all[all.len().saturating_sub(lines)..].join("\n");
    let chars: Vec<char> = tail.chars().collect();
    chars[chars.len().saturating_sub(4000)..].iter().collect()
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::SquadStore;
    use crate::profile::ProfileConfig;

    fn owner_in(root: &Path, config: ProfileConfig) -> Profile {
        let mut owner = Profile::open_in(root, "boss").unwrap();
        owner.config = config;
        owner.save().unwrap();
        owner
    }

    fn addr() -> EndpointAddr {
        EndpointAddr::new(iroh::SecretKey::generate().public())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn supervision_keeps_the_replacement_workers_input_open() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::time::timeout;

        let script = r#"exec 3<&0; (read -r line <&3; echo $line) &"#;
        let mut child = tokio::process::Command::new("sh")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = child.stdout.take().unwrap();
        let within = Duration::from_secs(5);
        assert!(
            timeout(within, child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
        let (_force_kill, kill) = oneshot::channel();
        let mut captured = Vec::new();
        {
            let ended = wait(
                &mut child,
                kill,
                async { output.read_to_end(&mut captured).await.map(drop) },
                |_| std::future::pending(),
                || std::future::ready(()),
            );
            tokio::pin!(ended);
            assert!(
                timeout(Duration::from_millis(100), &mut ended)
                    .await
                    .is_err()
            );
            input.write_all(&[b'q', 10]).await.unwrap();
            assert!(timeout(within, ended).await.unwrap().unwrap().success());
        }
        assert_eq!(captured, [b'q', 10]);
    }

    #[test]
    fn workers_are_refused_what_they_could_not_run_with() {
        let root = tempfile::tempdir().unwrap();
        let owner = owner_in(root.path(), ProfileConfig::default());
        let spec = |name: &str| WorkerSpec {
            name: name.into(),
            ..WorkerSpec::default()
        };
        let refused = |spec: WorkerSpec, allowlist: &TrustStore| {
            create(&owner, addr(), allowlist, &spec)
                .err()
                .map(|e| e.to_string())
                .unwrap_or_default()
        };
        let none = TrustStore::default();
        assert!(refused(spec("../x"), &none).contains("letters, digits"));
        assert!(refused(spec("boss"), &none).contains("owner's name"));
        let mut allowlist = TrustStore::default();
        allowlist.allow(TrustedPeer {
            name: "alice".into(),
            id: iroh::SecretKey::generate().public(),
            addrs: Default::default(),
            can_delegate: false,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: 1,
            access: Access::ReadOnly,
            shares: Vec::new(),
            m365: None,
            own: false,
            github: None,
            agents: Vec::new(),
        });
        assert!(refused(spec("alice"), &allowlist).contains("already on your allowlist"));
        let copilot = WorkerSpec {
            providers: vec![Provider::Copilot],
            ..spec("helper")
        };
        assert!(
            refused(copilot, &none).contains("isn't signed in to copilot"),
            "workers run on their owner's sign-ins"
        );
        let data = WorkerSpec {
            folders: vec![DATA_SHARE.into()],
            ..spec("helper")
        };
        assert!(refused(data, &none).contains("its own data folder"));
        let unknown = WorkerSpec {
            folders: vec!["repo".into()],
            ..spec("helper")
        };
        assert!(refused(unknown, &none).contains("no folder 'repo'"));
        let long = WorkerSpec {
            role: Some("x".repeat(MAX_ROLE_CHARS + 1)),
            ..spec("helper")
        };
        assert!(refused(long, &none).contains("at most"));
        assert!(
            !root.path().join("helper").exists(),
            "nothing is left behind"
        );

        // A digital worker can't own workers.
        let mut worker = Profile::open_in(root.path(), "aide").unwrap();
        worker.config = ProfileConfig {
            owner: Some("boss".into()),
            ..ProfileConfig::default()
        };
        worker.save().unwrap();
        assert!(
            create(&worker, addr(), &none, &spec("sub"))
                .unwrap_err()
                .to_string()
                .contains("only owners can create workers")
        );
        assert_eq!(
            workers_of(&owner)
                .unwrap()
                .iter()
                .map(|w| w.name.as_str())
                .collect::<Vec<_>>(),
            ["aide"]
        );
        assert!(worker_of(&owner, "boss").is_err(), "not a worker of boss");
    }

    #[test]
    fn a_profiles_folder_that_cant_be_listed_isnt_one_with_no_profiles() {
        let root = tempfile::tempdir().unwrap();
        owner_in(root.path(), ProfileConfig::default());
        assert_eq!(
            profile_names(std::fs::read_dir(root.path())).unwrap(),
            ["boss"]
        );
        let none = std::fs::read_dir(root.path().join("none"));
        assert!(profile_names(none).unwrap().is_empty());
        let denied = Err(io::Error::from(io::ErrorKind::PermissionDenied));
        assert!(profile_names(denied).is_err());
    }

    /// Another command takes the folders from what the worker's owner may do between the change
    /// and its undoing, or lowers the access.
    #[test]
    fn undoing_a_change_of_a_workers_folders_keeps_what_another_command_took_since() {
        for lowers in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let owner = owner_in(root.path(), ProfileConfig::default());
            let worker = owner.create_digital_worker("helper", None).unwrap();
            worker
                .update_shares(|shares| {
                    for name in ["desk", "lab"] {
                        let path = root.path().join(name);
                        std::fs::create_dir(&path)?;
                        shares.add(name, &path, Access::WorkspaceWrite)?;
                    }
                    Ok(())
                })
                .unwrap();
            worker
                .update_trust(|trust| {
                    trust.allow(TrustedPeer {
                        name: "boss".into(),
                        id: iroh::SecretKey::generate().public(),
                        addrs: Default::default(),
                        can_delegate: true,
                        can_upgrade: false,
                        can_control: false,
                        paused: false,
                        tasks_per_hour: 1,
                        access: Access::WorkspaceWrite,
                        shares: vec!["desk".into(), "lab".into()],
                        m365: None,
                        own: true,
                        github: None,
                        agents: Vec::new(),
                    });
                    Ok(())
                })
                .unwrap();
            let before = worker.shares().unwrap();
            let mut shares = before.clone();
            shares.remove("desk").unwrap();
            let saved = save_folders(&owner, &worker, shares, vec!["desk".into()]).unwrap();
            worker
                .update_trust(|trust| {
                    let entry = trust.peers.iter_mut().find(|p| p.name == "boss").unwrap();
                    if lowers {
                        entry.access = Access::ReadOnly;
                    } else {
                        entry.shares.clear();
                    }
                    Ok(())
                })
                .unwrap();
            let error = saved.undo(&worker, anyhow!("not recorded"));
            assert_eq!(error.to_string(), "not recorded");
            assert_eq!(worker.shares().unwrap(), before);
            let trust = worker.trust().unwrap();
            let entry = trust.get_by_name("boss").unwrap();
            if lowers {
                assert_eq!(entry.access, Access::ReadOnly);
                assert_eq!(entry.shares, ["desk", "lab"]);
            } else {
                assert_eq!(entry.access, Access::WorkspaceWrite);
                assert!(entry.shares.is_empty());
            }
        }
    }

    #[test]
    fn a_profile_runs_in_one_agent_at_a_time() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "solo").unwrap();
        assert!(!profile.is_running());
        let lock = profile.lock_instance().unwrap();
        assert!(profile.is_running());
        assert!(
            profile
                .lock_instance()
                .unwrap_err()
                .to_string()
                .contains("already running")
        );
        drop(lock);
        assert!(!profile.is_running());
        let _again = profile.lock_instance().unwrap();
    }

    #[test]
    fn leaving_squads_removes_those_left_empty() {
        let mut squads = SquadStore::default();
        squads
            .set("qa", vec!["helper".into(), "alice".into()])
            .unwrap();
        squads.set("solo", vec!["helper".into()]).unwrap();
        squads.set("dev", vec!["bob".into()]).unwrap();
        assert_eq!(squads.remove_member("helper"), ["qa", "solo"]);
        assert_eq!(squads.get("qa").unwrap().members, ["alice"]);
        assert!(squads.get("solo").is_none());
        assert_eq!(squads.get("dev").unwrap().members, ["bob"]);
        assert!(squads.remove_member("helper").is_empty());
    }

    #[test]
    fn the_last_lines_of_a_log_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("agent.log");
        let text: String = (1..=50).map(|n| format!("line {n}\n")).collect();
        std::fs::write(&log, text).unwrap();
        let tail = log_tail(&log, 3);
        assert_eq!(tail, "line 48\nline 49\nline 50");
        assert_eq!(log_tail(&dir.path().join("none"), 3), "");
    }

    #[test]
    fn a_worker_ends_itself_a_grace_after_its_owners_input_closes() {
        use std::io::Write;
        let (input, mut owner) = std::io::pipe().unwrap();
        let grace = Duration::from_millis(500);
        let (ended, end) = std::sync::mpsc::channel();
        let mut lines = read_owner_input(input, grace, move || {
            let _ = ended.send(std::time::Instant::now());
        });
        owner.write_all(b"/peers\n").unwrap();
        assert_eq!(lines.blocking_recv().unwrap().unwrap(), "/peers");
        assert!(
            end.recv_timeout(grace * 2).is_err(),
            "it runs on while its input is open"
        );
        let closed = std::time::Instant::now();
        drop(owner);
        assert!(
            lines.blocking_recv().is_none(),
            "it stops reading once its input closes"
        );
        let at = end.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(
            at - closed >= grace,
            "it ended {:?} after its input closed",
            at - closed
        );
    }

    /// What [`stuck_worker`] gives.
    struct Stuck {
        agent: Agent,
        events: mpsc::UnboundedReceiver<crate::agent::Event>,
        supervisor: Arc<Supervisor>,
        worker: Profile,
        /// Gets what ends the worker's process.
        killed: oneshot::Receiver<()>,
        /// Never says that the worker's process ended.
        _ended: watch::Sender<bool>,
    }

    /// An owner's agent whose worker `helper` runs in a process that never ends, whatever
    /// asks it to, and whose waits are short. Nothing can start with its [`Launch`].
    async fn stuck_worker(root: &Path) -> Stuck {
        let owner = owner_in(root, ProfileConfig::default());
        let worker = owner.create_digital_worker("helper", None).unwrap();
        let mut config = crate::agent::AgentConfig::new("boss", iroh::SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, events) = Agent::bind(config).await.unwrap();
        let launch = Launch {
            exe: root.join("no-such-program"),
            network: Network::Local,
            ip: None,
            bridge: None,
        };
        let short = Duration::from_millis(20);
        let waits = Waits {
            quit: short,
            end: short,
            // A look at the lock takes a moment on a busy machine.
            unlock: Duration::from_secs(2),
            ..Waits::default()
        };
        let supervisor = Supervisor::with_waits(owner, agent.clone(), launch, waits);
        let (ended_tx, ended) = watch::channel(false);
        let (kill, killed) = oneshot::channel();
        let running = Running {
            worker: worker.clone(),
            run: new_run(),
            since_ms: 1,
            input: Input::new(io::sink()).unwrap(),
            kill: Some(kill),
            ended,
            stopping: false,
        };
        supervisor
            .running
            .lock()
            .unwrap()
            .insert("helper".into(), running);
        Stuck {
            agent,
            events,
            supervisor,
            worker,
            killed,
            _ended: ended_tx,
        }
    }

    #[tokio::test]
    async fn a_stop_that_gives_up_names_the_worker_and_on_what_and_no_second_copy_starts() {
        for (connected, first) in [
            (false, "its process, and those it started"),
            (true, "its tasks to stop and its connection to close"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut stuck = stuck_worker(root.path()).await;
            let id = stuck.worker.identity().unwrap().public();
            let _sent = connected.then(|| stuck.agent.stand_in("helper", id, Vec::new(), None));

            let error = stuck.supervisor.stop("helper").await.unwrap_err();
            let error = error.to_string();
            assert!(
                error.contains("the stop of digital worker helper gave up on its process"),
                "{error}"
            );
            let warned = std::iter::from_fn(|| stuck.events.try_recv().ok()).any(|event| {
                matches!(event, crate::agent::Event::PeerControl { warn: true, text }
                    if text.contains("The stop of digital worker helper gave up")
                        && text.contains(first))
            });
            assert!(warned, "the feed says it gave up on {first}");

            let refused = stuck.supervisor.start("helper").await;
            let refused = refused.unwrap_err().to_string();
            assert_eq!(refused, format!("'helper' can't start again yet: {error}"));
            assert_eq!(
                stuck.supervisor.process(&stuck.worker),
                Process::Running { since_ms: 1 },
                "the process it gave up on is still the worker's"
            );
            assert!(!log_path(&stuck.worker).exists(), "nothing was started");
            stuck.agent.shutdown().await;
        }
    }

    /// The page that asked for a stop may close before the stop ends the worker.
    #[tokio::test]
    async fn a_stop_after_one_that_was_dropped_still_ends_the_workers_process() {
        let root = tempfile::tempdir().unwrap();
        let mut stuck = stuck_worker(root.path()).await;
        {
            let mut dropped = std::pin::pin!(stuck.supervisor.stop("helper"));
            assert!(futures_util::poll!(&mut dropped).is_pending());
        }
        stuck.supervisor.stop("helper").await.unwrap_err();
        assert_eq!(stuck.killed.try_recv(), Ok(()), "its process was ended");
        stuck.agent.shutdown().await;
    }

    /// The run a stop waits for may end just after the stop's time is up, and another start and
    /// be stopped before the stop ends it.
    #[tokio::test]
    async fn a_stop_whose_worker_was_started_again_leaves_the_new_run_its_own_time_to_quit() {
        let root = tempfile::tempdir().unwrap();
        let stuck = stuck_worker(root.path()).await;
        let (_ended, ended) = watch::channel(false);
        let (kill, mut killed) = oneshot::channel();
        {
            let mut earlier = std::pin::pin!(stuck.supervisor.stop("helper"));
            assert!(futures_util::poll!(&mut earlier).is_pending());
            let next = Running {
                worker: stuck.worker.clone(),
                run: new_run(),
                since_ms: 2,
                input: Input::new(io::sink()).unwrap(),
                kill: Some(kill),
                ended,
                stopping: true,
            };
            stuck
                .supervisor
                .running
                .lock()
                .unwrap()
                .insert("helper".into(), next);
            earlier.await.unwrap_err();
        }
        assert_eq!(
            killed.try_recv(),
            Err(oneshot::error::TryRecvError::Empty),
            "the new run was ended by the stop of the one before it"
        );
        stuck.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_retired_run_keeps_what_it_wrote_and_lets_go_of_output_still_held_open() {
        use std::io::Write;
        let root = tempfile::tempdir().unwrap();
        let log = root.path().join("agent.log");
        let (output, mut held) = io::pipe().unwrap();
        let output = Output::keep(output, std::fs::File::create(&log).unwrap()).unwrap();
        held.write_all(b"its last line\n").unwrap();
        tokio::time::timeout(Duration::from_secs(30), output.retire())
            .await
            .expect("it waited for the output to close");
        assert!(held.write_all(b"late\n").is_err(), "the pipe is closed");
        assert_eq!(std::fs::read(&log).unwrap(), b"its last line\n");
    }

    /// Any process that a worker started may keep its output open: only one that runs the
    /// worker in its place keeps the worker running (#4663).
    #[tokio::test(start_paused = true)]
    async fn a_worker_that_quit_is_waited_for_only_while_a_replacement_runs_it() {
        let root = tempfile::tempdir().unwrap();
        let owner = owner_in(root.path(), ProfileConfig::default());
        let worker = owner.create_digital_worker("helper", None).unwrap();
        // This process ran the worker last, and doesn't hold its lock any more.
        drop(worker.lock_instance().unwrap());
        let me = std::process::id();
        let quit = Some(ExitStatus::default());
        let waited = async |first, status| {
            let since = tokio::time::Instant::now();
            let left = until_not_replaced(&worker, Some(first), status);
            let left = tokio::time::timeout(HANDOVER_WAIT * 5, left).await;
            left.ok().map(|()| since.elapsed())
        };

        let at_once = Some(Duration::ZERO);
        assert_eq!(waited(me + 1, quit).await, None, "a replacement runs it");
        assert_eq!(waited(me + 1, None).await, at_once, "it failed");
        let alone = waited(me, quit).await.expect("nothing replaced it");
        assert!(alone >= HANDOVER_WAIT, "one may still come: {alone:?}");

        let id = owner.identity().unwrap().public();
        worker
            .set_availability(ControlState::Offline, id, true, false, false)
            .unwrap();
        assert_eq!(waited(me, quit).await, at_once, "it is offline");
        let _lock = worker.lock_instance().unwrap();
        assert_eq!(waited(me, quit).await, None, "its lock is still held");
    }

    #[tokio::test]
    async fn a_restart_that_gives_up_names_the_worker_and_on_what_and_starts_nothing() {
        for (process_ends, on) in [
            (false, "waiting for its process to end"),
            (true, "waiting for its profile's lock"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let stuck = stuck_worker(root.path()).await;
            let (worker, supervisor) = (&stuck.worker, &stuck.supervisor);
            worker
                .set_availability(ControlState::Offline, stuck.agent.id(), true, false, false)
                .unwrap();
            let _lock = worker.lock_instance().unwrap();
            let mut waiting = |_: usize| {};
            let online = ControlState::Online;
            let restart =
                supervisor.set_availability_with("helper", online, false, None, Some(&mut waiting));
            // Its process ends once the restart waits for it, but its lock stays held.
            let (restarted, ()) = tokio::join!(restart, async {
                if process_ends {
                    supervisor.running.lock().unwrap().remove("helper");
                }
            });
            let error = restarted.unwrap_err().to_string();
            assert!(
                error.contains("digital worker helper did not finish going offline")
                    && error.contains("it isn't started again")
                    && error.contains(on),
                "{error}"
            );
            assert!(worker.reload().unwrap().config.standby, "it stays offline");
            assert!(!log_path(worker).exists(), "nothing was started");
            stuck.agent.shutdown().await;
        }
    }

    #[tokio::test]
    async fn a_digital_worker_stuck_going_offline_is_ended_and_says_what_its_stop_gave_up_on() {
        for (connected, on) in [(false, "its process"), (true, "its connection")] {
            let root = tempfile::tempdir().unwrap();
            let stuck = stuck_worker(root.path()).await;
            let id = stuck.worker.identity().unwrap().public();
            let _sent = connected.then(|| stuck.agent.stand_in("peer", id, Vec::new(), None));
            let (ended, end) = std::sync::mpsc::channel();
            let end_it = move |why: &str| ended.send(why.to_owned()).unwrap();
            limit_offline_stop(&stuck.agent, Duration::ZERO, end_it, |limit| {
                std::thread::Builder::new().spawn(limit).map(drop)
            });
            let why = end.recv_timeout(Duration::from_secs(30)).unwrap();
            assert!(
                why.starts_with("digital worker boss went offline")
                    && why.contains(&format!("gave up on {on}: ending it")),
                "{why}"
            );
            stuck.agent.shutdown().await;
        }
    }

    #[tokio::test]
    async fn a_digital_worker_going_offline_has_a_limit_even_without_a_thread_for_it() {
        let root = tempfile::tempdir().unwrap();
        let stuck = stuck_worker(root.path()).await;
        let (ended, mut end) = mpsc::unbounded_channel();
        let end_it = move |why: &str| ended.send(why.to_owned()).unwrap();
        limit_offline_stop(&stuck.agent, Duration::ZERO, end_it, |_| {
            Err(io::ErrorKind::WouldBlock.into())
        });
        let why = tokio::time::timeout(Duration::from_secs(30), end.recv());
        let why = why.await.expect("it has no limit").unwrap();
        assert!(why.starts_with("digital worker boss went offline"), "{why}");
        stuck.agent.shutdown().await;
    }

    /// A start may be stuck on what it opens or on the process it starts: a stop doesn't wait
    /// for it past its limits, and the worker doesn't start once it goes on.
    #[tokio::test]
    async fn a_stop_during_a_start_that_is_stuck_gives_up_in_time_and_the_worker_never_starts() {
        let root = tempfile::tempdir().unwrap();
        let stuck = stuck_worker(root.path()).await;
        stuck.supervisor.running.lock().unwrap().remove("helper");
        let (opening, opens) = oneshot::channel();
        let (go_on, goes_on) = std::sync::mpsc::channel::<()>();
        let supervisor = stuck.supervisor.clone();
        // On this test's one thread: a start that blocks it holds up the stop too.
        let start = tokio::spawn(async move {
            let open_log = move |log: &Path| {
                opening.send(()).unwrap();
                // At most this long, so that a stop that waits for it fails the test.
                let _ = goes_on.recv_timeout(Duration::from_secs(20));
                std::fs::File::create(log)
            };
            supervisor
                .launch_apart("helper", None, Arc::default(), open_log)
                .await
        });
        opens.await.unwrap();
        stuck.supervisor.stop_all().await;
        let stopped = stuck.supervisor.stop("helper").await;
        let refused = stuck.supervisor.start("helper").await;
        let refused = refused.unwrap_err().to_string();
        assert!(go_on.send(()).is_ok(), "the stop waited for the start");
        let error = stopped.unwrap_err().to_string();
        assert!(error.contains("gave up on its process"), "{error}");
        assert_eq!(refused, format!("'helper' can't start again yet: {error}"));
        // Its program isn't there: a start that went on would fail.
        assert_eq!(start.await.unwrap().unwrap(), Launched::Cancelled);
        assert!(matches!(
            stuck.supervisor.process(&stuck.worker),
            Process::Stopped { .. }
        ));
        stuck.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_start_that_fails_leaves_the_start_again_that_was_due() {
        let root = tempfile::tempdir().unwrap();
        let stuck = stuck_worker(root.path()).await;
        let supervisor = &stuck.supervisor;
        supervisor.running.lock().unwrap().remove("helper");
        supervisor.schedule_restart(
            &mut supervisor.restarts.lock().unwrap(),
            "helper",
            Duration::ZERO,
        );
        let error = supervisor.start("helper").await.unwrap_err().to_string();
        assert!(error.contains("no-such-program"), "{error}");
        assert_eq!(supervisor.process(&stuck.worker), Process::Off);
        assert!(
            supervisor.cancel_restart("helper", None),
            "it isn't due any more"
        );
        stuck.agent.shutdown().await;
    }

    /// The run a stop waits for may end, and another start, before the stop looks at the lock.
    #[tokio::test]
    async fn a_stop_doesnt_take_the_lock_of_the_next_run_for_that_of_the_one_it_stopped() {
        let root = tempfile::tempdir().unwrap();
        let stuck = stuck_worker(root.path()).await;
        let (_ended, ended) = watch::channel(false);
        let mut stop = std::pin::pin!(stuck.supervisor.stop("helper"));
        assert!(futures_util::poll!(&mut stop).is_pending());
        let _lock = stuck.worker.lock_instance().unwrap();
        let next = Running {
            worker: stuck.worker.clone(),
            run: new_run(),
            since_ms: 2,
            input: Input::new(io::sink()).unwrap(),
            kill: None,
            ended,
            stopping: false,
        };
        stuck
            .supervisor
            .running
            .lock()
            .unwrap()
            .insert("helper".into(), next);
        stuck._ended.send(true).unwrap();
        assert!(stop.await.unwrap(), "the run it was asked to stop ended");
        assert_eq!(stuck.supervisor.gave_up_on("helper"), None);
        stuck.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_run_that_is_over_lets_go_of_input_that_is_full_and_held_open() {
        let (_held, pipe) = io::pipe().unwrap();
        never_blocks(&pipe).unwrap();
        let input = Input::new(pipe).unwrap();
        let run = input.run();
        // More than a pipe holds, and all still waited for.
        let _asked: Vec<_> = (0..200_000).map(|_| input.send("/pause\n")).collect();
        let mut last = input.send("/pause\n");
        let waits = tokio::time::timeout(Duration::from_millis(500), &mut last).await;
        assert!(waits.is_err(), "it has room for all: {waits:?}");
        drop(run);
        let answer = tokio::time::timeout(Duration::from_secs(30), last).await;
        let answer = answer.expect("its thread still waits for room");
        assert!(answer.is_err(), "it was written: {answer:?}");
    }

    /// A pause that timed out must not reach the worker once its input has room again, and what
    /// was written of it must not spoil the `/quit` that follows.
    #[tokio::test]
    async fn a_line_its_asker_gave_up_on_never_reaches_the_worker_and_quit_still_does() {
        /// Takes as many bytes as it has room for.
        struct Narrow {
            room: Arc<Mutex<usize>>,
            got: Arc<Mutex<Vec<u8>>>,
        }
        impl io::Write for Narrow {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                let mut room = self.room.lock().unwrap();
                let taken = bytes.len().min(*room);
                if taken == 0 {
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                *room -= taken;
                self.got.lock().unwrap().extend(&bytes[..taken]);
                Ok(taken)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let (room, got) = (Arc::new(Mutex::new(3)), Arc::default());
        let input = Input::new(Narrow {
            room: room.clone(),
            got: Arc::clone(&got),
        })
        .unwrap();
        let in_part = input.send("/pause\n");
        let queued = input.send("/resume\n");
        tokio::time::timeout(Duration::from_secs(30), async {
            while got.lock().unwrap().len() < 3 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("nothing was written");
        drop((in_part, queued));
        let quit = input.send(QUIT);
        *room.lock().unwrap() = 1000;
        let quit = tokio::time::timeout(Duration::from_secs(30), quit).await;
        quit.expect("it wasn't written").unwrap().unwrap();
        let got = String::from_utf8(got.lock().unwrap().clone()).unwrap();
        assert_eq!(got, "/pa?\n/quit\n");
    }

    /// What holds the peers may be stuck, such as on the OS credential store. The stop has a
    /// runtime of its own here: the agent's tasks wait for the peers too, and would block this one.
    #[tokio::test]
    async fn a_stop_ends_the_workers_process_though_the_peers_are_locked() {
        let root = tempfile::tempdir().unwrap();
        let mut stuck = stuck_worker(root.path()).await;
        let agent = stuck.agent.clone();
        let (locking, locked) = std::sync::mpsc::channel();
        let (let_go, lets_go) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            agent.with_peers_locked(|| {
                locking.send(()).unwrap();
                // At most this long, so that a stop that waits for it fails the test.
                let _ = lets_go.recv_timeout(Duration::from_secs(20));
            });
        });
        locked.recv().unwrap();
        let supervisor = stuck.supervisor.clone();
        let stop = std::thread::spawn(move || {
            let mut runtime = tokio::runtime::Builder::new_current_thread();
            let runtime = runtime.enable_all().build().unwrap();
            runtime.block_on(supervisor.stop("helper"))
        });
        stop.join().unwrap().unwrap_err();
        assert!(let_go.send(()).is_ok(), "the stop waited for the peers");
        holder.join().unwrap();
        assert_eq!(stuck.killed.try_recv(), Ok(()), "its process was ended");
        stuck.agent.shutdown().await;
    }

    /// To look at a profile's lock may block, as on a stuck disk: no other stop, nor this
    /// test's one thread, waits for that.
    #[tokio::test]
    async fn a_look_at_the_lock_that_is_stuck_holds_up_neither_its_stop_nor_others() {
        for earlier in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let stuck = stuck_worker(root.path()).await;
            let supervisor = &stuck.supervisor;
            stuck._ended.send(true).unwrap();
            let on = if earlier {
                supervisor.running.lock().unwrap().remove("helper");
                let why = "an earlier stop gave up";
                let mut gave_up = supervisor.gave_up.lock().unwrap();
                gave_up.insert("helper".into(), why.into());
                why
            } else {
                "gave up on its profile's lock"
            };
            let (looking, looks) = std::sync::mpsc::channel();
            let stop = supervisor.stop_with("helper", move |_: &Profile| {
                let _ = looking.send(());
                std::thread::sleep(Duration::from_secs(20));
                false
            });
            let since = std::time::Instant::now();
            let (stopped, ()) = tokio::join!(stop, async {
                while looks.try_recv().is_err() {
                    assert!(since.elapsed() < Duration::from_secs(10), "it never looked");
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                assert!(
                    supervisor.running.try_lock().is_ok(),
                    "other stops wait for it"
                );
                assert!(!supervisor.stop("other").await.unwrap());
            });
            let took = since.elapsed();
            let error = stopped.unwrap_err().to_string();
            assert!(
                error.contains(on) && error.contains("didn't answer within 2 s"),
                "{error}"
            );
            assert!(took < Duration::from_secs(15), "it waited: {took:?}");
            stuck.agent.shutdown().await;
        }
    }

    #[tokio::test]
    async fn a_start_once_the_owners_agent_stops_fails_and_starts_nothing() {
        let root = tempfile::tempdir().unwrap();
        let stuck = stuck_worker(root.path()).await;
        stuck.supervisor.running.lock().unwrap().remove("helper");
        stuck.supervisor.stop_all().await;
        let error = stuck.supervisor.start("helper").await.unwrap_err();
        assert_eq!(error.to_string(), not_started_error("helper").to_string());
        assert_eq!(stuck.supervisor.process(&stuck.worker), Process::Off);
        assert!(!log_path(&stuck.worker).exists(), "nothing was started");
        stuck.agent.shutdown().await;
    }

    /// Who asked for a start that is stuck is told in time, and a stop still finds the start.
    #[tokio::test]
    async fn a_start_that_is_stuck_is_waited_for_only_so_long_and_can_be_stopped() {
        let root = tempfile::tempdir().unwrap();
        let stuck = stuck_worker(root.path()).await;
        let supervisor = &stuck.supervisor;
        supervisor.running.lock().unwrap().remove("helper");
        let permits = supervisor.permits.clone();
        let (holding, held) = oneshot::channel();
        let (let_go, lets_go) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let _permits = permits.lock().unwrap();
            holding.send(()).unwrap();
            let _ = lets_go.recv_timeout(Duration::from_secs(60));
        });
        held.await.unwrap();
        let late = supervisor.launch_within("helper", Duration::from_secs(2));
        let late = late.await.unwrap_err().to_string();
        assert!(late.contains("hasn't started within 2 s"), "{late}");
        let stopped = supervisor.stop("helper").await.unwrap_err().to_string();
        assert!(stopped.contains("gave up on its process"), "{stopped}");
        let_go.send(()).unwrap();
        holder.join().unwrap();
        tokio::time::timeout(Duration::from_secs(30), async {
            while !matches!(supervisor.process(&stuck.worker), Process::Stopped { .. }) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the start never went on");
        stuck.agent.shutdown().await;
    }

    /// A process of the stopped run that comes later finds that it may not run the worker, even
    /// when the stop gave up; a later run isn't touched.
    #[tokio::test]
    async fn a_stop_takes_back_its_own_runs_leave_to_use_the_profile() {
        let root = tempfile::tempdir().unwrap();
        let stuck = stuck_worker(root.path()).await;
        let worker = &stuck.worker;
        let run = stuck.supervisor.running.lock().unwrap()["helper"]
            .run
            .clone();
        worker.permit_run(&run).unwrap();
        assert!(worker.permits_run(&run).unwrap());
        stuck.supervisor.stop("helper").await.unwrap_err();
        assert!(!worker.permits_run(&run).unwrap());

        worker.permit_run("next").unwrap();
        worker.revoke_run(&run).unwrap();
        assert!(worker.permits_run("next").unwrap());
        assert!(!worker.permits_run(&run).unwrap());
        stuck.agent.shutdown().await;
    }

    #[test]
    fn restart_waits_start_over_after_a_long_run() {
        let ms = Duration::from_millis;
        let retry = crate::service::Retry {
            initial: ms(300),
            max: ms(1200),
            reset_after: ms(60_000),
        };
        // After the longest wait, a short run waits as long again; a long one, the first.
        assert_eq!(
            restart_waits(&retry, ms(1200), ms(59_999)),
            (ms(1200), ms(1200))
        );
        assert_eq!(
            restart_waits(&retry, ms(1200), ms(60_000)),
            (ms(300), ms(600))
        );
    }

    fn runs_a_minute() -> std::process::Child {
        let mut command = std::process::Command::new(if cfg!(windows) { "ping" } else { "sleep" });
        if cfg!(windows) {
            command.args(["-n", "60", "127.0.0.1"]);
        } else {
            command.arg("60");
        }
        command.stdout(Stdio::null()).spawn().unwrap()
    }

    /// Someone may start the worker by hand while what an ended run started keeps its output
    /// open: a stop of that run isn't for that agent.
    #[tokio::test]
    async fn a_stop_ends_only_a_replacement_that_is_part_of_its_own_run() {
        let root = tempfile::tempdir().unwrap();
        let owner = owner_in(root.path(), ProfileConfig::default());
        let worker = owner.create_digital_worker("helper", None).unwrap();
        let mut child = runs_a_minute();
        let process = InstanceProcess::of(child.id()).expect("the system says when it started");
        let record = |run: Option<&str>| {
            let mut record = serde_json::to_value(process).unwrap();
            if let Some(run) = run {
                record["run"] = run.into();
            }
            std::fs::write(worker.dir.join("agent.pid"), record.to_string()).unwrap();
        };
        for other in [None, Some("another")] {
            record(other);
            end_replacement(&worker, None, "this").await;
            std::thread::sleep(Duration::from_millis(500));
            let ended = child.try_wait().unwrap();
            assert!(ended.is_none(), "{other:?}: {ended:?}");
        }
        record(Some("this"));
        end_replacement(&worker, None, "this").await;
        let ended = (0..100).find_map(|_| {
            std::thread::sleep(Duration::from_millis(100));
            child.try_wait().unwrap()
        });
        assert!(ended.is_some(), "the run's own replacement still runs");
    }

    #[test]
    fn a_process_is_ended_only_while_it_is_the_one_that_recorded_itself() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "recorded").unwrap();
        assert_eq!(profile.instance_process(), None);
        let lock = profile.lock_instance().unwrap();
        let me = InstanceProcess::current().expect("the system says when this process started");
        assert_eq!(profile.instance_process(), Some(me));
        drop(lock);
        assert!(
            end_recorded(me)
                .unwrap_err()
                .to_string()
                .contains("this process")
        );

        let mut child = runs_a_minute();
        let recorded = InstanceProcess::of(child.id()).expect("the system says when it started");
        // Another process given its ID later.
        let reused = InstanceProcess {
            started: recorded.started + 60,
            ..recorded
        };
        let refused = format!("{:#}", end_recorded(reused).unwrap_err());
        assert!(refused.contains("has ended"), "{refused}");
        assert!(child.try_wait().unwrap().is_none(), "it was left alone");
        end_recorded(recorded).unwrap();
        let ended = (0..100).find_map(|_| {
            std::thread::sleep(Duration::from_millis(100));
            child.try_wait().unwrap()
        });
        assert!(
            ended.is_some(),
            "the process that recorded itself was ended"
        );
    }
}
