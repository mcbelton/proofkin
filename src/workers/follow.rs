//! Digital workers follow their owner's shared folders (#4327). A worker's folder is a copy of
//! its owner's: when the owner stops sharing the folder, moves it, or changes what tasks may do
//! there, [`update_shares`] changes the copies too, whichever way the owner changed it. A copy
//! never starts with more access than its owner's folder: [`at_start`] lowers one that has more
//! before the worker takes any task.
//!
//! A worker has its owner's folder when its folder has the same name and path. A folder of that
//! name at another path is the worker's own, and so is its data folder.
//!
//! What a worker has to follow is kept before its owner's folders are saved, until it has
//! followed. What it couldn't is tried again, by its owner's agent (see [`retry`]), as the worker
//! starts and before a release is placed on it (see [`record_missed`]). Until it has followed, it
//! takes no task (see [`admits`]).
//!
//! A worker that runs a factory agent's release gets only the checks its release asks for, and
//! what it lost, or where its folder moved, is in its deployment's record too (see
//! [`crate::factory::store::DeploymentRecord::followed`]). Its folders follow even while that
//! can't be recorded: what isn't is kept, before they do, and tried again, and recorded before a
//! release is placed again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use super::{listed, profile_names, save_folders};
use crate::check_history::now_ms;
use crate::factory::deploy::{folders_changed, followed_checks, saved_pin};
use crate::factory::store::{FolderChange, FolderHow, ToolsLost};
use crate::mcp::{ArgRule, McpServer};
use crate::profile::{Profile, same_folder};
use crate::shares::{DATA_SHARE, Share, ShareStore};
use crate::store::{FileLock, KeptLock, write_atomic, write_atomic_private};

/// What is said about workers' folders where no agent hears it, until the owner's agent says it.
const NOTES: &str = "worker-folder-notes.json";
/// The changes of an owner's shared folders that its workers haven't followed yet, and those
/// their deployments don't record yet.
const PENDING: &str = "worker-folders-pending.json";
/// The most notes kept for an owner's agent that doesn't run: the oldest go first.
const MAX_NOTES: usize = 100;

/// What a change of an owner's shared folders came to on its digital workers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Followed {
    pub changed: Vec<Changed>,
    pub failed: Vec<Failed>,
    /// Workers whose folders followed, but whose deployment couldn't record it yet.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unrecorded: Vec<Failed>,
}

/// A worker's folder that followed its owner's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Changed {
    pub worker: String,
    pub folder: String,
    /// What changed, in words.
    pub changes: Vec<String>,
}

/// A worker that couldn't be updated, or its deployment's record, and why.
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
    /// What happened: a line for each worker's folder that changed, for each worker that
    /// couldn't be updated, and for each whose deployment couldn't record it.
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
                "Digital worker {0} couldn't follow the change to your shared folders: {1}. It \
                 takes no task until it has. It is tried again while your agent runs, and when \
                 {0} starts",
                f.worker, f.error
            );
            Note::new(true, text)
        });
        let unrecorded = self.unrecorded.iter().map(unrecorded_note);
        changed.chain(failed).chain(unrecorded).collect()
    }

    fn add(&mut self, other: Followed) {
        self.changed.extend(other.changed);
        self.failed.extend(other.failed);
        self.unrecorded.extend(other.unrecorded);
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

fn unrecorded_note(worker: &Failed) -> Note {
    let text = format!(
        "Digital worker {0}'s folders changed, but its deployment couldn't record it: {1}. It is \
         tried again while your agent runs, when {0} starts and before a release is deployed on \
         it again",
        worker.worker, worker.error
    );
    Note::new(true, text)
}

/// Changes `owner`'s shared folders with `change`, as [`Profile::update_shares`] does, and has
/// its digital workers follow. Fails only when the owner's own folders weren't changed, as when
/// it can't tell which workers follow them or keep what those have to follow: a worker that can't
/// be updated is named in the answer and tried again later, and the others are updated all the
/// same.
pub fn update_shares<T>(
    owner: &Profile,
    change: impl FnOnce(&mut ShareStore) -> Result<T>,
) -> Result<(T, ShareStore, Followed)> {
    // The owner's lock is held until its workers follow, so two changes reach them in order.
    ShareStore::update_then(
        &owner.shares_path(),
        owner.data_folder(),
        change,
        |before, after, save| follow(owner, before, after, save),
    )
}

/// A folder of the owner's that changed: as it was, and as it is now if it is still shared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Change {
    before: Share,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    after: Option<Share>,
    /// Kept before the owner's folders were saved with it: whether they were isn't known.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unsaved: bool,
}

/// Those of `changes` that were made, by the owner's shared folders `now`: not one kept for
/// folders that were never saved with it, as when the program ended before.
fn made(changes: &[Change], now: &ShareStore) -> Vec<Change> {
    let never = |change: &Change| {
        change.unsaved
            && now
                .get(&change.before.name)
                .is_some_and(|now| !differs(now, &change.before))
    };
    changes
        .iter()
        .filter(|change| !never(change))
        .map(|change| Change {
            unsaved: false,
            ..change.clone()
        })
        .collect()
}

/// Has `owner`'s workers follow as its folders go from `before` to `after`, which `save` saves.
/// What they have to follow is kept first, so none takes a task between the two, whatever fails.
fn follow(
    owner: &Profile,
    before: &ShareStore,
    after: &ShareStore,
    save: &dyn Fn() -> Result<()>,
) -> Result<Followed> {
    const NOT_KEPT: &str = "your shared folders stay as they were: what your digital workers have \
                            to follow couldn't be kept";
    let mut followed = Followed::default();
    let changes: Vec<Change> = before
        .shares
        .iter()
        // A digital worker has no workers.
        .filter(|share| owner.config.owner.is_none() && share.name != DATA_SHARE)
        .map(|share| Change {
            before: share.clone(),
            after: after.get(&share.name).cloned(),
            unsaved: true,
        })
        .filter(|c| {
            c.after
                .as_ref()
                .is_none_or(|after| differs(&c.before, after))
        })
        .collect();
    if changes.is_empty() {
        save()?;
        return Ok(followed);
    }
    let (workers, mut failed) = workers_and_unread(owner).context(
        "your shared folders stay as they were: which digital workers follow them can't be read",
    )?;
    if workers.is_empty() && failed.is_empty() {
        save()?;
        return Ok(followed);
    }
    let pending = read_pending(owner).context(NOT_KEPT)?;
    let missed = |worker: &str| -> Vec<Change> {
        let earlier = pending.get(worker).map(|m| made(&m.changes, before));
        let earlier = earlier.unwrap_or_default().into_iter();
        earlier.chain(changes.iter().cloned()).collect()
    };
    // One that nothing changes for goes on taking tasks.
    let workers: Vec<Profile> = workers
        .into_iter()
        .filter(|worker| {
            pending.contains_key(&worker.name)
                || planned(worker, &missed(&worker.name)).map_or(true, |p| !p.changed.is_empty())
        })
        .collect();
    let names: Vec<String> = workers
        .iter()
        .map(|worker| worker.name.clone())
        .chain(failed.iter().map(|worker| worker.worker.clone()))
        .collect();
    change_pending(owner, |pending| {
        for name in &names {
            pending.entry(name.clone()).or_default().changes = missed(name);
        }
    })
    .context(NOT_KEPT)?;
    if let Err(error) = save() {
        let undone = owner.shares().and_then(|now| {
            change_pending(owner, |pending| {
                for name in &names {
                    if let Some(missed) = pending.get_mut(name) {
                        missed.changes = made(&missed.changes, &now);
                    }
                }
            })
        });
        return Err(match undone {
            Ok(()) => error,
            Err(e) => error.context(format!(
                "{} take no task until your agent runs and settles it ({e:#})",
                listed(&names)
            )),
        });
    }
    let mut settled = Vec::new();
    for worker in workers {
        match follow_on(owner, &worker, &missed(&worker.name)) {
            Ok(now) => {
                followed.add(now);
                settled.push(worker.name);
            }
            Err(e) => failed.push(Failed {
                worker: worker.name,
                error: format!("{e:#}"),
            }),
        }
    }
    let kept = change_pending(owner, |pending| {
        clear_changes(pending, &settled);
        for name in &names {
            if let Some(missed) = pending.get_mut(name) {
                for change in &mut missed.changes {
                    change.unsaved = false;
                }
            }
        }
    });
    if let Err(e) = kept {
        failed.extend(settled.into_iter().map(|worker| Failed {
            worker,
            error: format!("its folders did, but that couldn't be saved: {e:#}"),
        }));
    }
    followed.failed = failed;
    Ok(followed)
}

/// What is still to be done for a worker, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Missed {
    /// What it couldn't follow yet: it takes no task meanwhile.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    changes: Vec<Change>,
    /// What changed in its folders that its deployment doesn't record yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    records: Vec<Unrecorded>,
}

/// Changes of a worker's folders for its deployment to record, as made `by`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Unrecorded {
    by: String,
    changes: Vec<FolderChange>,
}

/// What is still to be done for each worker, by name.
type Pending = BTreeMap<String, Missed>;

/// Forgets what the workers `settled` couldn't follow, not what isn't recorded.
fn clear_changes(pending: &mut Pending, settled: &[String]) {
    for name in settled {
        if let Some(missed) = pending.get_mut(name) {
            missed.changes.clear();
        }
    }
}

fn read_pending(owner: &Profile) -> Result<Pending> {
    pending_in(&owner.dir.join(PENDING))
}

fn pending_in(path: &Path) -> Result<Pending> {
    let text = match std::fs::read(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Pending::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    serde_json::from_slice(&text).with_context(|| format!("reading {}", path.display()))
}

fn change_pending(owner: &Profile, change: impl FnOnce(&mut Pending)) -> Result<()> {
    let path = owner.dir.join(PENDING);
    let _lock = FileLock::acquire(&path)?;
    let mut pending = pending_in(&path)?;
    let was = pending.clone();
    change(&mut pending);
    pending.retain(|_, missed| *missed != Missed::default());
    if pending == was {
        return Ok(());
    }
    if pending.is_empty() {
        return std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()));
    }
    write_atomic_private(&path, &serde_json::to_vec_pretty(&pending)?)
}

/// Saves `shares` as `worker`'s (see [`save_folders`]), with `changes`, how its folders change by
/// `by`, kept first for its deployment to record (see [`record`]): what it lost is never only in
/// its folders, where a release placed again would give it back. The caller holds the locks of
/// the owner's shares and the worker's.
fn save_recorded(
    owner: &Profile,
    worker: &Profile,
    shares: ShareStore,
    removed: Vec<String>,
    changes: Vec<FolderChange>,
    by: &str,
) -> Result<()> {
    let keeps = keep_records(owner, worker, changes, by)?;
    let Err(error) = save_folders(owner, worker, shares, removed) else {
        return Ok(());
    };
    if keeps {
        let undone = change_pending(owner, |pending| {
            if let Some(missed) = pending.get_mut(&worker.name) {
                missed.records.pop();
            }
        });
        if let Err(e) = undone {
            return Err(error.context(format!(
                "its deployment will record a change that wasn't made: {e:#}"
            )));
        }
    }
    Err(error)
}

/// Keeps `changes` of `worker`'s folders, made `by`, for its deployment to record, and says
/// whether it did: not for a worker that runs no release, which has no record.
fn keep_records(
    owner: &Profile,
    worker: &Profile,
    changes: Vec<FolderChange>,
    by: &str,
) -> Result<bool> {
    if changes.is_empty() || matches!(saved_pin(worker), Ok(None)) {
        return Ok(false);
    }
    change_pending(owner, |pending| {
        let missed = pending.entry(worker.name.clone()).or_default();
        missed.records.push(Unrecorded {
            by: by.to_owned(),
            changes,
        });
    })
    .context("keeping what its deployment has to record")?;
    Ok(true)
}

/// Has the deployment `worker` runs record what it doesn't yet of how its folders changed. What
/// it can't stays kept and is tried again, and said: the folders stay as they are, since undoing
/// them would give back what they lost. The caller holds the lock of the owner's shares.
fn record(owner: &Profile, worker: &Profile) -> Option<Failed> {
    let mut error = None;
    let earlier = match read_pending(owner) {
        Ok(mut pending) => pending.remove(&worker.name).unwrap_or_default().records,
        Err(e) => {
            error = Some(format!("{e:#}"));
            Vec::new()
        }
    };
    let mut left = earlier.clone();
    while let Some(next) = left.first() {
        if let Err(e) = folders_changed(owner, worker, &next.changes, &next.by) {
            error = Some(format!("{e:#}"));
            break;
        }
        left.remove(0);
    }
    if left != earlier {
        let kept = change_pending(owner, |pending| {
            pending.entry(worker.name.clone()).or_default().records = left;
        });
        if let Err(e) = kept {
            let kept = format!("what is left to record couldn't be kept: {e:#}");
            error = Some(match error {
                Some(error) => format!("{error}; and {kept}"),
                None => kept,
            });
        }
    }
    error.map(|error| Failed {
        worker: worker.name.clone(),
        error,
    })
}

/// Has `worker` follow the `changes` kept for it, and forgets them. The caller holds the lock of
/// the owner's shares.
fn follow_missed(owner: &Profile, worker: &Profile, changes: &[Change]) -> Result<Followed> {
    let followed = follow_on(owner, worker, &made(changes, &owner.shares()?))?;
    change_pending(owner, |pending| {
        clear_changes(pending, std::slice::from_ref(&worker.name));
    })?;
    Ok(followed)
}

/// Points what is kept for `owner`'s workers to follow at the new paths of folders that moved,
/// with their owner's and the workers' records of them (see [`crate::work_dir`]): `moved` gives
/// the path of one that did.
pub(crate) fn retarget_missed(
    owner: &Profile,
    moved: impl Fn(&Path) -> Option<PathBuf>,
) -> Result<()> {
    if !owner.dir.join(PENDING).exists() {
        return Ok(());
    }
    change_pending(owner, |pending| {
        for change in pending.values_mut().flat_map(|m| &mut m.changes) {
            for share in std::iter::once(&mut change.before).chain(&mut change.after) {
                if let Some(path) = moved(&share.path) {
                    share.path = path;
                }
            }
        }
    })
}

/// Has the deployment `worker` runs record that its owner's `folders` moved on it, and the
/// owner's agent say so, once both have them at their new paths (see [`crate::work_dir`]).
pub(crate) fn moved_with_owner(owner: &Profile, worker: &Profile, folders: &[Share]) -> Result<()> {
    let _owners = KeptLock::acquire(&owner.shares_path())?;
    let mut followed = Followed::default();
    let mut records = Vec::new();
    for folder in folders {
        let step = moved_to(folder);
        records.extend(step.record);
        followed.changed.push(Changed {
            worker: worker.name.clone(),
            folder: folder.name.clone(),
            changes: vec![step.said],
        });
    }
    if keep_records(owner, worker, records, &owner.name)? {
        followed.unrecorded.extend(record(owner, worker));
    }
    followed.tell(owner)
}

/// Has `worker` follow what it couldn't yet of its owner's changes, and its deployment record
/// what it doesn't yet of how its folders changed, or fails: a release placed on it goes by that
/// record, and one placed over a folder that didn't follow would hide what it missed. The caller
/// holds the lock of the owner's shares.
pub(crate) fn record_missed(owner: &Profile, worker: &Profile) -> Result<()> {
    let missed = read_pending(owner)?.remove(&worker.name);
    let changes = missed.map(|missed| missed.changes).unwrap_or_default();
    let failed = if changes.is_empty() {
        record(owner, worker)
    } else {
        let mut followed = follow_missed(owner, worker, &changes)
            .with_context(|| format!("{} can't follow your shared folders yet", worker.name))?;
        followed.told(owner);
        followed.unrecorded.pop()
    };
    if let Some(failed) = failed {
        bail!(
            "{}'s deployment couldn't record how its folders changed: {}",
            failed.worker,
            failed.error
        );
    }
    Ok(())
}

/// Forgets what a worker named `name` couldn't follow: a new one takes the name.
pub(super) fn forget(owner: &Profile, name: &str) -> Result<()> {
    if !owner.dir.join(PENDING).exists() {
        return Ok(());
    }
    change_pending(owner, |pending| {
        pending.remove(name);
    })
}

/// Refuses tasks for digital worker `worker` until it has followed its owner's shared folders:
/// what it couldn't follow would still let them do more than its owner allows now.
pub(crate) fn admits(worker: &Profile) -> Result<()> {
    let Some(owner) = &worker.config.owner else {
        return Ok(());
    };
    let pending = pending_in(&worker.dir.with_file_name(owner).join(PENDING)).map_err(|_| {
        anyhow!(
            "{} takes no task: it can't read {PENDING} in its owner's profile folder, which says \
             whether it follows its owner's shared folders",
            worker.name
        )
    })?;
    if pending
        .get(&worker.name)
        .is_some_and(|missed| !missed.changes.is_empty())
    {
        bail!(
            "{} takes no task yet: it couldn't follow a change to its owner's shared folders, \
             which is tried again",
            worker.name
        );
    }
    Ok(())
}

/// Has the workers of `owner` that couldn't follow a change of its shared folders try again, and
/// their deployments record what they couldn't, and says what changed on those that did. One that
/// still can't is tried again next time.
pub(crate) fn retry(owner: &Profile) -> Result<Followed> {
    let mut followed = Followed::default();
    if read_pending(owner)?.is_empty() {
        return Ok(followed);
    }
    let _owners = KeptLock::acquire(&owner.shares_path())?;
    let shares = owner.shares()?;
    let root = owner.dir.parent().context("profile has no parent folder")?;
    let (mut settled, mut ended) = (Vec::new(), Vec::new());
    for (name, missed) in read_pending(owner)? {
        // A worker that is gone, or another's by now, has nothing to follow.
        let gone = !root.join(&name).join("profile.json").is_file();
        let worker = match Profile::open_in(root, &name) {
            _ if gone => None,
            Ok(worker) => Some(worker).filter(|w| w.config.owner.as_ref() == Some(&owner.name)),
            Err(_) => continue,
        };
        let Some(worker) = worker else {
            ended.push(name);
            continue;
        };
        let Ok(mut now) = follow_on(owner, &worker, &made(&missed.changes, &shares)) else {
            continue;
        };
        if now.changed.is_empty() {
            // It was said when its folders changed.
            now.unrecorded.clear();
        }
        followed.add(now);
        settled.push(name);
    }
    change_pending(owner, |pending| {
        clear_changes(pending, &settled);
        pending.retain(|name, _| !ended.contains(name));
    })?;
    Ok(followed)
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
/// allowlist still says are its own. Fails when it can't tell which they are.
fn workers_and_unread(owner: &Profile) -> Result<(Vec<Profile>, Vec<Failed>)> {
    let root = owner.dir.parent().context("profile has no parent folder")?;
    let names = profile_names(std::fs::read_dir(root))
        .with_context(|| format!("listing the profiles in {}", root.display()))?;
    let (mut workers, mut unread) = (Vec::new(), Vec::new());
    for name in names {
        let saved = root.join(&name).join("profile.json");
        match Profile::open_in(root, &name) {
            Ok(p) if p.config.owner.as_ref() == Some(&owner.name) && saved.is_file() => {
                workers.push(p);
            }
            Err(e) if saved.exists() => unread.push(Failed {
                worker: name,
                error: format!("{e:#}"),
            }),
            _ => {}
        }
    }
    if !unread.is_empty() {
        let trust = owner.trust()?;
        unread.retain(|f| trust.get_by_name(&f.worker).is_some_and(|peer| peer.own));
    }
    Ok((workers, unread))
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

/// What following its owner's changes makes of a worker's folders.
struct Planned {
    shares: ShareStore,
    changed: Vec<Changed>,
    records: Vec<FolderChange>,
    removed: Vec<String>,
}

/// What `worker`'s folders come to once its copies of its owner's follow `changes`. Fails if one
/// can't.
fn planned(worker: &Profile, changes: &[Change]) -> Result<Planned> {
    let mut shares = worker.shares()?;
    let mut changed = Vec::new();
    let mut records = Vec::new();
    let mut removed = Vec::new();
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
        if change.after.is_none() {
            removed.push(folder.clone());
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
    Ok(Planned {
        shares,
        changed,
        records,
        removed,
    })
}

/// Has `worker`'s copies of its owner's folders follow `changes`: all of them, or none if one
/// can't. Then has its deployment record what changed (see [`record`]).
fn follow_on(owner: &Profile, worker: &Profile, changes: &[Change]) -> Result<Followed> {
    let lock = FileLock::acquire(&worker.shares_path())?;
    let Planned {
        shares,
        changed,
        records,
        removed,
    } = planned(worker, changes)?;
    if !changed.is_empty() {
        save_recorded(owner, worker, shares, removed, records, &owner.name)?;
    }
    drop(lock);
    Ok(Followed {
        changed,
        failed: Vec::new(),
        unrecorded: record(owner, worker).into_iter().collect(),
    })
}

/// Has `worker`'s copy in `shares` follow its owner's folder, and says what changed.
fn follow_folder(worker: &Profile, shares: &mut ShareStore, change: &Change) -> Result<Vec<Step>> {
    let before = &change.before;
    let name = &before.name;
    let Some(after) = &change.after else {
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
        steps.push(moved_to(after));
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
                steps.extend(follow_pause(shares, name, server, before, after)?);
            }
        }
    }
    Ok(steps)
}

/// That a worker's copy moved to where its owner shares the folder now, `theirs`.
fn moved_to(theirs: &Share) -> Step {
    Step {
        said: format!("moved to {}", theirs.path.display()),
        record: Some(FolderChange::new(
            &theirs.name,
            FolderHow::Moved,
            "moved to where its owner shares it now",
        )),
    }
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
    // A server of the worker's own, under the name of one of its owner's, stays as it is.
    if after == Some(before) || !copy.same_server(before) {
        return Ok(Vec::new());
    }
    let step = |said: String, tools: Option<ToolsLost>| {
        let mut step = Step::narrowed(folder, said);
        if let Some(record) = &mut step.record {
            record.server = Some(name.to_owned());
            record.tools = tools;
        }
        step
    };
    let kept = after
        // Another server under the same name isn't the one the worker's copy runs.
        .filter(|after| before.same_server(after))
        .and_then(|after| narrowed(copy, before, after).map(|kept| (kept, after)));
    let Some((mut kept, after)) = kept else {
        shares.remove_mcp(folder, name)?;
        return Ok(vec![step(format!("MCP server {name} removed"), None)]);
    };
    let mut steps = Vec::new();
    if kept != *copy {
        let tools = if kept.tools.is_empty() {
            "those that change nothing".to_owned()
        } else {
            listed(&kept.tools)
        };
        let said = format!("MCP server {name} offers only {tools} now");
        steps.push(step(said, Some(tools_lost(copy, &kept))));
    }
    // One set up on the worker, from the same plugin with values of its own, isn't its owner's.
    let given = copy.given_from.is_some() || copy.from == before.from;
    if given && !kept.same_connection(after) {
        kept.connect_as(after);
        // Paused already, so no pause of its owner's comes with this change (see [`follow_pause`]).
        if before.paused && after.paused && !kept.paused {
            kept.paused = true;
            kept.paused_by_owner = true;
        }
        // Its deployment records nothing: a release placed again takes its owner's.
        steps.push(Step::said(format!(
            "MCP server {name} starts as its owner's does now"
        )));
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

/// Pauses MCP server `name` of the worker's folder `folder` as its owner's went from `before` to
/// `after`, or offers it again, and says so. A pause of the worker's own stays when its owner
/// resumes theirs, which is said too. Its deployment records nothing: the server stays, and a
/// release placed again takes its owner's pause with it.
fn follow_pause(
    shares: &mut ShareStore,
    folder: &str,
    name: &str,
    before: &McpServer,
    after: &McpServer,
) -> Result<Option<Step>> {
    let mine = shares
        .get(folder)
        .and_then(|share| share.mcp.get(name))
        .filter(|mine| mine.same_server(after));
    let Some(mine) = mine else {
        return Ok(None);
    };
    let follow = |mine: &mut bool, by_owner: &mut bool, theirs: bool| {
        if theirs && !*mine {
            (*mine, *by_owner) = (true, true);
        } else if !theirs && *by_owner {
            (*mine, *by_owner) = (false, false);
        }
    };
    let mut now = mine.clone();
    if before.paused != after.paused {
        follow(&mut now.paused, &mut now.paused_by_owner, after.paused);
    }
    if before.plugin_off != after.plugin_off {
        follow(
            &mut now.plugin_off,
            &mut now.plugin_off_by_owner,
            after.plugin_off,
        );
    }
    const STAYS_PAUSED: &str = "stays paused: it was paused on the worker itself";
    let said = |state: &str| Some(Step::said(format!("MCP server {name} {state}")));
    if off(&now) == off(mine) {
        let resumed = before.paused && !after.paused;
        let plugin_on = before.plugin_off && !after.plugin_off;
        return Ok(if plugin_on && now.plugin_off {
            said("stays off with its plugin, which was turned off on the worker itself")
        } else if resumed && now.paused {
            said(STAYS_PAUSED)
        } else {
            None
        });
    }
    let state = match off(&now) {
        (_, true) => "off with its plugin",
        (true, _) if mine.paused && !now.paused_by_owner => STAYS_PAUSED,
        (true, _) if mine.paused => "stays paused",
        (true, _) => "paused",
        _ => "offered again",
    };
    shares.edit_mcp(folder, name, |mine| {
        mine.paused_as(&now);
        Ok(())
    })?;
    Ok(said(state))
}

/// The tools `copy` has and `kept`, what is left of it, hasn't.
fn tools_lost(copy: &McpServer, kept: &McpServer) -> ToolsLost {
    use crate::workiq::changes::TOOLS;
    let mut lost: Vec<String> = copy
        .tools
        .iter()
        .filter(|tool| !kept.tools.contains(tool))
        .cloned()
        .collect();
    // One that had all the server's, and keeps only some, lost all but those.
    let some_of_all = copy.tools.is_empty() && !kept.tools.is_empty();
    if copy.changes && !kept.changes && !some_of_all {
        lost.extend(TOOLS.map(str::to_owned));
        lost.sort();
        lost.dedup();
    }
    ToolsLost {
        lost,
        left: kept.tools.clone(),
    }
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

/// Has `worker` follow what it couldn't yet of its owner's changes, then lowers each folder it
/// shares with more access than its owner now allows in the same folder (name and path), before
/// it takes any task, and has the owner's agent say so in its feed. A worker that runs a factory
/// agent's release also loses the MCP servers and tools its owner's folder no longer offers,
/// which its deployment records with the lower access, takes the tighter limits of the others,
/// and has those its owner paused, or whose plugin is off, paused too. Returns those lines for
/// the worker's own feed. A folder its owner doesn't share stays as it is. Fails when the
/// folders can't be compared or changed: a worker must not start with more access than its
/// owner allows. When only its deployment can't record it, it starts, and says so.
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
    // The owner's first, as when its workers follow: a change of its folders comes before this
    // or after it, so it isn't compared with folders that change meanwhile.
    let _owners = KeptLock::acquire(&owner.shares_path())?;
    let mut notes = Vec::new();
    let missed = read_pending(owner)?.remove(&worker.name);
    if let Some(missed) = missed.filter(|missed| !missed.changes.is_empty()) {
        let mut followed = follow_missed(owner, worker, &missed.changes)
            .context("following the changes of its owner's shared folders it missed")?;
        // Tried again, and said, in [`lower_copies`].
        followed.unrecorded.clear();
        notes.extend(followed.notes());
    }
    notes.extend(lower_copies(worker, owner)?);
    Ok(notes)
}

/// [`lower_wider`], for a worker that has followed all changes. The caller holds the lock of the
/// owner's shares.
fn lower_copies(worker: &Profile, owner: &Profile) -> Result<Vec<Note>> {
    let lock = FileLock::acquire(&worker.shares_path())?;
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
            let paused = match offered {
                Some(theirs)
                    if (theirs.paused && !copy.paused)
                        || (theirs.plugin_off && !copy.plugin_off) =>
                {
                    follow_pause(&mut mine, &share.name, server, copy, theirs)
                        .with_context(in_folder)?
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
        save_recorded(owner, worker, mine, Vec::new(), records, &worker.name)?;
    }
    drop(lock);
    let unrecorded = record(owner, worker);
    notes.extend(unrecorded.as_ref().map(unrecorded_note));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Access;
    use std::time::Duration;

    /// An owner that shares folders `desk` and `lab` in `root`, and its worker, which has both.
    fn owner_and_worker(root: &Path) -> (Profile, Profile) {
        let owner = Profile::open_in(root, "boss").unwrap();
        owner.save().unwrap();
        let worker = owner.create_digital_worker("helper", None).unwrap();
        for name in ["desk", "lab"] {
            let path = root.join("folders").join(name);
            std::fs::create_dir_all(&path).unwrap();
            for profile in [&owner, &worker] {
                let share = |shares: &mut ShareStore| {
                    shares.add(name, &path, Access::WorkspaceWrite).map(drop)
                };
                profile.update_shares(share).unwrap();
            }
        }
        (owner, worker)
    }

    fn lower_desk(shares: &mut ShareStore) -> Result<()> {
        let desk = shares.shares.iter_mut().find(|s| s.name == "desk");
        desk.unwrap().max_access = Access::ReadOnly;
        Ok(())
    }

    /// Whether `worker` has its owner's changes: `lab` gone, and `desk` lowered.
    fn has_followed(worker: &Profile) -> bool {
        let shares = worker.shares().unwrap();
        let desk = shares.get("desk").unwrap();
        shares.get("lab").is_none() && desk.max_access == Access::ReadOnly
    }

    #[test]
    fn a_worker_takes_no_task_until_it_followed_every_change_it_missed() {
        // Its owner's agent tries again, or it starts.
        for starts in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (owner, worker) = owner_and_worker(root.path());
            assert!(admits(&worker).is_ok());
            let good = std::fs::read(worker.shares_path()).unwrap();
            std::fs::write(worker.shares_path(), "not JSON").unwrap();
            let (_, _, told) =
                update_shares(&owner, |shares| shares.remove("lab").map(drop)).unwrap();
            assert_eq!(told.failed.len(), 1);
            let (_, _, told) = update_shares(&owner, lower_desk).unwrap();
            assert_eq!(told.failed.len(), 1);
            let refused = admits(&worker).unwrap_err().to_string();
            assert!(refused.contains("couldn't follow a change"), "{refused}");
            assert_eq!(retry(&owner).unwrap(), Followed::default());
            assert!(at_start(&worker).is_err());
            assert!(admits(&worker).is_err());

            std::fs::write(worker.shares_path(), good).unwrap();
            assert!(!has_followed(&worker));
            let changed = if starts {
                at_start(&worker).unwrap().len()
            } else {
                retry(&owner).unwrap().changed.len()
            };
            assert_eq!(changed, 2);
            assert!(has_followed(&worker));
            assert!(admits(&worker).is_ok());
            assert!(!owner.dir.join(PENDING).exists());
        }
    }

    #[test]
    fn a_later_change_brings_what_a_worker_missed_before_with_it() {
        let root = tempfile::tempdir().unwrap();
        let (owner, worker) = owner_and_worker(root.path());
        let good = std::fs::read(worker.shares_path()).unwrap();
        std::fs::write(worker.shares_path(), "not JSON").unwrap();
        update_shares(&owner, |shares| shares.remove("lab").map(drop)).unwrap();
        std::fs::write(worker.shares_path(), good).unwrap();
        let (_, _, told) = update_shares(&owner, lower_desk).unwrap();
        assert_eq!((told.changed.len(), told.failed.len()), (2, 0));
        assert!(has_followed(&worker));
        assert!(admits(&worker).is_ok());
    }

    /// What the worker has to follow is kept before its owner's folders are saved, so it takes no
    /// task in between, and is forgotten when they weren't.
    #[test]
    fn a_worker_takes_no_task_from_before_its_owners_folders_are_saved() {
        let root = tempfile::tempdir().unwrap();
        let (owner, worker) = owner_and_worker(root.path());
        let before = owner.shares().unwrap();
        let mut after = before.clone();
        lower_desk(&mut after).unwrap();
        after.remove("lab").unwrap();
        let fails = || {
            assert!(admits(&worker).is_err());
            bail!("the disk is full")
        };
        let error = follow(&owner, &before, &after, &fails).unwrap_err();
        assert_eq!(error.to_string(), "the disk is full");
        assert!(admits(&worker).is_ok());
        assert!(!owner.dir.join(PENDING).exists());

        // The program ends just before the folders are saved, or just after.
        for saved in [false, true] {
            let ends = || {
                if saved {
                    after.save(&owner.shares_path())?;
                }
                panic!("ended")
            };
            let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                follow(&owner, &before, &after, &ends)
            }));
            assert!(ended.is_err());
            assert!(admits(&worker).is_err(), "saved: {saved}");
            retry(&owner).unwrap();
            assert!(admits(&worker).is_ok(), "saved: {saved}");
            assert_eq!(worker.shares().unwrap().get("lab").is_none(), saved);
        }
        assert!(has_followed(&worker));
    }

    #[test]
    fn an_owners_folders_stay_as_they_were_when_what_workers_follow_cant_be_kept() {
        let root = tempfile::tempdir().unwrap();
        let (owner, worker) = owner_and_worker(root.path());
        let before = (owner.shares().unwrap(), worker.shares().unwrap());
        std::fs::write(owner.dir.join(PENDING), "not JSON").unwrap();
        let error = update_shares(&owner, lower_desk).unwrap_err();
        assert!(
            format!("{error:#}").starts_with("your shared folders stay as they were"),
            "{error:#}"
        );
        assert_eq!((owner.shares().unwrap(), worker.shares().unwrap()), before);
    }

    #[test]
    fn a_worker_starts_only_once_a_change_of_its_owners_folders_has_ended() {
        let root = tempfile::tempdir().unwrap();
        let (owner, worker) = owner_and_worker(root.path());
        let mut starting = None;
        update_shares(&owner, |shares| {
            let worker = worker.clone();
            let started = std::thread::spawn(move || at_start(&worker).map(|_| ()));
            // Long enough for it to compare the folders, were it not to wait for this change.
            std::thread::sleep(Duration::from_millis(500));
            assert!(!started.is_finished());
            starting = Some(started);
            lower_desk(shares)
        })
        .unwrap();
        starting.unwrap().join().unwrap().unwrap();
        let desk = worker.shares().unwrap().get("desk").cloned();
        assert_eq!(desk.unwrap().max_access, Access::ReadOnly);
    }
}
