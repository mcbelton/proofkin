//! The work folder: where a profile's worktrees and clones live (issue #2268). Without one they
//! are next to the profiles folder, as they always were: `~/.proofkin-worktrees/<profile>` and
//! `~/.proofkin-repos/<profile>` (under `PROOFKIN_HOME` when it names another folder). On Windows
//! that is the system drive, where Defender scans every file a build writes as it is written. A
//! work folder moves them, on a Dev Drive say, with no junction: `<folder>/worktrees/<profile>`
//! and `<folder>/repos/<profile>`.
//!
//! It is the profile's own setting (`proofkin profile set work-dir`), else `PROOFKIN_WORK_DIR`
//! for the profiles of the Proofkin home the program runs with (see [`Profile::work_dir`]). The
//! profile's setting wins: every program reads it the same, from the profile, where a variable
//! can differ between the environment the agent starts in and a terminal's.
//!
//! [`set`] changes the profile's setting and moves its worktrees and clones there: it points its
//! shared folders and linked repositories at their new paths, and those of the other profiles
//! that point into them (its digital workers share its folders at their paths), and repairs the
//! links git keeps between a repository and its worktrees, so no task is left pointing at a
//! folder that is gone. It is refused while the profile's agent, or one of those profiles',
//! runs, or a task or check works in one of their worktrees, and a move that fails puts back
//! what it moved. A change of `PROOFKIN_WORK_DIR` moves nothing: clones made before stay at the
//! paths their folders were shared with, and new worktrees start in the new folder; setting the
//! profile's own moves what is left. [`ready`] checks the work folder as an agent starts.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};

use crate::github::RepoStore;
use crate::profile::{InstanceLock, Profile, REPOS, WORKTREES, WorkDir, WorkDirFrom};
use crate::shares::DATA_SHARE;
use crate::work_folders::{Finding, Status, plain};
use crate::worktree::{NumberedWorktree, git_blocking, numbered_worktrees};

/// A work folder, for the messages that ask for one.
const EXAMPLE: &str = if cfg!(windows) {
    r"D:\proofkin"
} else {
    "/work/proofkin"
};

/// What changing a profile's work folder did (see [`set`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub profile: String,
    /// Its work folder now; none: next to the profiles folder.
    pub dir: Option<WorkDir>,
    pub worktrees: PathBuf,
    pub repos: PathBuf,
    /// What moved, in order.
    pub moved: Vec<Moved>,
    /// The other profiles whose shared folders or linked repositories followed what moved,
    /// such as its digital workers (see [`Followers`]).
    pub followers: Vec<String>,
    /// How many worktrees a stopped agent left behind had their links repaired.
    pub repaired: usize,
    /// What it left as it was, and why.
    pub notes: Vec<String>,
}

/// A folder [`set`] moved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    pub from: PathBuf,
    pub to: PathBuf,
    /// Copied to another drive, and the original removed, rather than renamed.
    pub copied: bool,
}

impl Change {
    /// What the command line says of it.
    pub fn lines(&self) -> Vec<String> {
        let name = &self.profile;
        let mut lines = vec![match &self.dir {
            Some(WorkDir {
                path,
                from: WorkDirFrom::Profile,
            }) => format!(
                "profile '{name}': its work folder is {}, its own setting",
                path.display()
            ),
            Some(WorkDir {
                path,
                from: WorkDirFrom::Env,
            }) => format!(
                "profile '{name}': it has no work folder of its own, so PROOFKIN_WORK_DIR's \
                 applies: {}",
                path.display()
            ),
            None => format!(
                "profile '{name}': it has no work folder; its worktrees and clones are next to \
                 the profiles folder"
            ),
        }];
        lines.push(format!("  its worktrees: {}", self.worktrees.display()));
        lines.push(format!("  its clones:    {}", self.repos.display()));
        if self.moved.is_empty() {
            lines.push("  nothing to move".to_owned());
        }
        for moved in &self.moved {
            let copied = if moved.copied {
                " (copied to the other drive)"
            } else {
                ""
            };
            lines.push(format!(
                "  moved {} to {}{copied}",
                moved.from.display(),
                moved.to.display()
            ));
        }
        if self.repaired > 0 {
            lines.push(format!(
                "  repaired git's links of {} worktree{} a stopped agent left behind",
                self.repaired,
                if self.repaired == 1 { "" } else { "s" }
            ));
        }
        lines.extend(self.notes.iter().map(|note| format!("  note: {note}")));
        if !self.moved.is_empty() {
            lines.push(format!(
                "Its shared folders and linked repositories point at their new paths. Check the \
                 new folders with: proofkin doctor --profile {name} (a rustup directory override \
                 set on the old ones doesn't follow them)"
            ));
            if !self.followers.is_empty() {
                let named: Vec<String> = self
                    .followers
                    .iter()
                    .map(|other| format!("'{other}'"))
                    .collect();
                lines.push(format!(
                    "So do those of profile {} that pointed into them.",
                    named.join(", ")
                ));
            }
        }
        lines
    }
}

/// Sets `profile`'s work folder to `dir` (none: back to `PROOFKIN_WORK_DIR`, else next to the
/// profiles folder) and moves its worktrees and clones there, so every path to them still
/// works: its shared folders and linked repositories point at their new paths, and so do those
/// of the other profiles that point into them (see [`Followers`]), and git's links between a
/// repository and the worktrees a stopped agent left behind are repaired. Refused, changing
/// nothing, while its agent or one of those profiles' runs, while a task or check works in one
/// of their worktrees, or while a `proofkin join` of it waits to finish; and for a folder that
/// isn't an absolute path Proofkin can make and write in, or whose worktrees or clones would be
/// in its worktrees and clones where they are now, one of its shared folders, or a folder tasks
/// may not use. A folder of the same name already in the new place stays where it is, which
/// the change says. A move that fails puts back what it moved and keeps the setting as it was.
pub fn set(profile: &Profile, dir: Option<&Path>) -> Result<Change> {
    set_with(profile, dir, profile.work_dir_env().as_deref(), relocate)
}

/// Checks, as an agent starts with `profile`, that its work folder, if it has one, can be used:
/// an absolute path, which it makes if it isn't there and writes in, outside the folders tasks
/// may not use. So its tasks never start in a work folder that is gone. Fails saying what set it
/// and how to fix it. Without its drive, an agent on Windows starts and takes no work
/// ([`crate::agent::WorkDrive`]).
pub fn ready(profile: &Profile) -> Result<()> {
    let env = profile.work_dir_env();
    let Some(set) = profile.work_dir_setting_with(env.as_deref()) else {
        return Ok(());
    };
    let roots = [
        profile.worktrees_dir_with(env.as_deref()),
        profile.repos_dir_with(env.as_deref()),
    ];
    let usable = check(&set.path)
        .and_then(|_| refuse_denied(&roots, &crate::llm::policy::home_secret_paths()));
    let name = &profile.name;
    usable.with_context(|| match set.from {
        WorkDirFrom::Profile => format!(
            "profile '{name}''s work folder {} can't be used: fix it, or change it: proofkin \
             profile set work-dir <folder> --profile {name} (empty: back to the default)",
            set.path.display()
        ),
        WorkDirFrom::Env => format!(
            "PROOFKIN_WORK_DIR={} can't be profile '{name}''s work folder: fix or unset it where \
             the agent starts, or give the profile a work folder of its own, which wins: \
             proofkin profile set work-dir <folder> --profile {name}",
            set.path.display()
        ),
    })
}

/// Checks that `dir` can be a work folder, making it if it isn't there: an absolute path that
/// Proofkin can make and write in. Returns it as it is saved.
pub fn check(dir: &Path) -> Result<PathBuf> {
    let dir = absolute(dir)?;
    make_and_write(&dir)?;
    Ok(dir)
}

/// Doctor's line on `profile`'s work folder, with `env` as `PROOFKIN_WORK_DIR`: what set it, and
/// whether its agent can use it. None without one: the lines after it say where its worktrees
/// and clones are. It changes nothing.
pub(crate) fn finding(profile: &Profile, env: Option<&OsStr>) -> Option<Finding> {
    let set = profile.work_dir_setting_with(env)?;
    let name = &profile.name;
    let path = set.path.display();
    let from = match (set.from, env) {
        (WorkDirFrom::Profile, Some(_)) => {
            "the profile's own setting, which wins over PROOFKIN_WORK_DIR"
        }
        (WorkDirFrom::Profile, None) => "the profile's own setting",
        (WorkDirFrom::Env, _) => "PROOFKIN_WORK_DIR",
    };
    let fix = format!("proofkin profile set work-dir <folder> --profile {name}");
    let (status, detail) = if !set.path.is_absolute() {
        (
            Status::Miss,
            format!(
                "{path} ({from}) isn't an absolute path: the agent won't start with it, and the \
                 worktrees and clones stay next to the profiles folder. Fix: an absolute path \
                 such as {EXAMPLE}: {fix}"
            ),
        )
    } else if set.path.is_dir() {
        (
            Status::Ok,
            format!(
                "{path} ({from}): the worktrees in {}, the clones in {}",
                profile.worktrees_dir_with(env).display(),
                profile.repos_dir_with(env).display()
            ),
        )
    } else if set.path.ancestors().skip(1).any(Path::is_dir) {
        (
            Status::Note,
            format!("{path} ({from}) isn't made yet: the agent makes it as it starts"),
        )
    } else {
        (
            Status::Miss,
            format!(
                "{path} ({from}) isn't there, nor is its drive: the agent takes no work until \
                 it is (mount the drive), or change it: {fix}"
            ),
        )
    };
    Some(Finding {
        status,
        what: "work folder",
        detail,
    })
}

/// How [`relocate`] moved a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum How {
    /// Renamed, on the same drive.
    Renamed,
    /// Copied to another drive. The original goes once the change is saved.
    Copied,
}

/// Moves a folder or file from one path to another that isn't there (see [`relocate`]).
pub(crate) type Mover = fn(&Path, &Path) -> Result<How>;

/// Moves `from` to `to`, which isn't there: renames it, or on another drive copies it, keeping
/// `from` (see [`copy_beside`]).
pub(crate) fn relocate(from: &Path, to: &Path) -> Result<How> {
    match rename(from, to) {
        Ok(()) => Ok(How::Renamed),
        Err(error) if error.kind() == ErrorKind::CrossesDevices => {
            copy_beside(from, to)?;
            Ok(How::Copied)
        }
        Err(error) => {
            Err(error).with_context(|| format!("moving {} to {}", from.display(), to.display()))
        }
    }
}

/// [`set`] with `env` as `PROOFKIN_WORK_DIR`, moving each folder with `mover`.
pub(crate) fn set_with(
    profile: &Profile,
    dir: Option<&Path>,
    env: Option<&OsStr>,
    mover: Mover,
) -> Result<Change> {
    let dir = dir.map(absolute).transpose()?;
    let Some(_held) = profile.hold_instance()? else {
        bail!(
            "profile '{}''s agent is running: its tasks and checks work in its worktrees and \
             clones, and it keeps the work folder it started with. Stop it, change its work \
             folder, then start it again (a digital worker stops with its owner's agent)",
            profile.name
        );
    };
    set_held(profile, dir.as_deref(), env, mover, &Followers::default())
}

/// [`set_with`] by a caller that holds `profile`'s instance lock already (see
/// [`Profile::hold_instance`]), and those of `held`, as `proofkin setup work-drive` does while
/// it copies the folders first (see [`crate::work_drive`] and [`check_change`]). It holds the
/// other profiles whose records follow the folders itself (see [`Followers`]).
pub(crate) fn set_held(
    profile: &Profile,
    dir: Option<&Path>,
    env: Option<&OsStr>,
    mover: Mover,
    held: &Followers,
) -> Result<Change> {
    let dir = dir.map(absolute).transpose()?;
    let profile = profile.reload()?;
    let mut after = profile.clone();
    after.config.work_dir.clone_from(&dir);
    let plans = plans(&profile, &after, env);
    refuse_change(&profile, &plans)?;
    // Held, with those `held` holds, until the change is done.
    let (_holding, followers) = hold_followers(&profile, &plans, env, held)?;
    let everyone: Vec<&Profile> = std::iter::once(&profile).chain(&followers).collect();
    if let Some(dir) = &dir {
        make_and_write(dir)?;
    }
    let entries = entries(&plans)?;

    let mut done: Vec<Done> = Vec::new();
    let mut notes = Vec::new();
    let moving = (|| -> Result<()> {
        for entry in &entries {
            if fs::symlink_metadata(&entry.to).is_ok() {
                notes.push(format!(
                    "{} stays where it is: {} is there already",
                    entry.from.display(),
                    entry.to.display()
                ));
                continue;
            }
            let target = entry.to.parent().context("a folder with no parent")?;
            fs::create_dir_all(target).with_context(|| format!("making {}", target.display()))?;
            // A link that leads nowhere moves as it is.
            let from_real = real(&entry.from).unwrap_or_else(|_| entry.from.clone());
            let how = mover(&entry.from, &entry.to)?;
            let to_real = real(&entry.to).unwrap_or_else(|_| entry.to.clone());
            done.push(Done {
                kind: entry.kind,
                from: entry.from.clone(),
                to: entry.to.clone(),
                from_real: from_real.clone(),
                to_real: to_real.clone(),
                how,
            });
            retarget(&everyone, &from_real, &to_real)?;
        }
        profile.save_work_dir(dir.as_deref())
    })();
    if let Err(error) = moving {
        let stuck = put_back(&everyone, &done);
        let what = format!("could not change profile '{}''s work folder", profile.name);
        return Err(match stuck.as_slice() {
            [] => error.context(format!("{what}; nothing changed")),
            stuck => error.context(format!(
                "{what}; it put back what it moved but these, which stay where they are now: {}",
                stuck.join("; ")
            )),
        });
    }

    record_moved(&everyone, &done, &mut notes);
    for copied in done.iter().filter(|moved| moved.how == How::Copied) {
        if let Err(error) = remove(&copied.from) {
            notes.push(format!(
                "the old copy {} stays: {error}; remove it once nothing has it open",
                copied.from.display()
            ));
        }
    }
    let shared: Vec<PathBuf> = everyone
        .iter()
        .filter_map(|profile| profile.shares().ok())
        .flat_map(|shares| shares.shares.into_iter().map(|share| share.path))
        .collect();
    for source in plans.iter().flat_map(|plan| &plan.sources) {
        // Only an empty one goes, and never one a shared folder names.
        if !shared.iter().any(|path| same(path, source)) {
            let _ = fs::remove_dir(source);
        }
    }
    let repaired = repair(&after, &followers, env, &done, &mut notes);
    Ok(Change {
        profile: profile.name.clone(),
        dir: after.work_dir_with(env),
        worktrees: after.worktrees_dir_with(env),
        repos: after.repos_dir_with(env),
        moved: done
            .iter()
            .map(|moved| Moved {
                from: moved.from.clone(),
                to: moved.to.clone(),
                copied: moved.how == How::Copied,
            })
            .collect(),
        followers: followers.iter().map(|other| other.name.clone()).collect(),
        repaired,
        notes,
    })
}

/// Refuses a change of `profile`'s work folder by `plans`, changing nothing: while a `proofkin
/// join` of it waits to finish, while a task or check works in one of its worktrees, or for a
/// folder whose worktrees or clones would overlap what they mustn't (see [`refuse_overlaps`]).
fn refuse_change(profile: &Profile, plans: &[Plan]) -> Result<()> {
    ensure!(
        !profile.dir.join(crate::join::PENDING_FILE).exists(),
        "a proofkin join of profile '{}' didn't finish, and it prepared its folders where they \
         are: run that proofkin join command again to finish it, then change its work folder",
        profile.name
    );
    refuse_busy(profile, plans)?;
    refuse_overlaps(profile, plans, &crate::llm::policy::home_secret_paths())
}

/// Refuses, as [`set`] would and changing nothing, setting `profile`'s work folder to `dir`
/// with `env` as `PROOFKIN_WORK_DIR`, for any reason but its agent running (see
/// [`refuse_change`] and [`hold_followers`]): so a setup that moves the folders there refuses
/// before it starts. It holds the other profiles whose records follow the folders, which
/// keeps their agents stopped while the caller holds what it returns (see [`Followers`]).
pub(crate) fn check_change(
    profile: &Profile,
    dir: &Path,
    env: Option<&OsStr>,
) -> Result<Followers> {
    let dir = absolute(dir)?;
    let mut after = profile.clone();
    after.config.work_dir = Some(dir);
    let plans = plans(profile, &after, env);
    refuse_change(profile, &plans)?;
    let (holding, _) = hold_followers(profile, &plans, env, &Followers::default())?;
    Ok(holding)
}

/// A folder or file of a profile's worktrees or clones that setting its work folder moves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingMove {
    pub from: PathBuf,
    pub to: PathBuf,
}

/// What setting `profile`'s work folder to `dir`, with `env` as `PROOFKIN_WORK_DIR`, would
/// move now: each folder and file of its worktrees and clones wherever they are (see
/// [`plans`]), and where it goes; none whose new place holds something already, which stays
/// where it is. As [`set_held`] moves them, the first of those going to one place moves there
/// and the others stay: a caller that copies each beside its place first copies that one.
pub(crate) fn pending(
    profile: &Profile,
    dir: &Path,
    env: Option<&OsStr>,
) -> Result<Vec<PendingMove>> {
    let dir = absolute(dir)?;
    let mut after = profile.clone();
    after.config.work_dir = Some(dir);
    let found = entries(&plans(profile, &after, env))?;
    let mut moves: Vec<PendingMove> = Vec::new();
    for entry in found {
        let taken = moves.iter().any(|moving| same(&moving.to, &entry.to));
        if !taken && fs::symlink_metadata(&entry.to).is_err() {
            moves.push(PendingMove {
                from: entry.from,
                to: entry.to,
            });
        }
    }
    Ok(moves)
}

/// `dir` as a work folder is saved: without `.` parts or a separator at its end. Refused
/// unless it is an absolute path with no `..` in it: one relative to where a command ran means
/// nothing to the agent.
fn absolute(dir: &Path) -> Result<PathBuf> {
    ensure!(
        dir.is_absolute(),
        "the work folder must be an absolute path, such as {EXAMPLE}; {} isn't one",
        dir.display()
    );
    ensure!(
        !dir.components().any(|part| part == Component::ParentDir),
        "name the work folder without '..': {}",
        dir.display()
    );
    Ok(dir.components().collect())
}

/// Makes `dir` if it isn't there, and writes a file in it and removes it: Proofkin can use it.
fn make_and_write(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)
        .with_context(|| format!("Proofkin can't make the work folder {}", dir.display()))?;
    let probe = dir.join(format!(".proofkin-write-check-{}", uuid::Uuid::new_v4()));
    fs::write(&probe, b"proofkin")
        .with_context(|| format!("Proofkin can't write in the work folder {}", dir.display()))?;
    fs::remove_file(&probe).with_context(|| format!("removing {}", probe.display()))
}

/// Where a profile's folders of one kind go, and where they may be now.
struct Plan {
    kind: &'static str,
    target: PathBuf,
    /// Each place there is but `target`: where the profile keeps them now, then next to the
    /// profiles folder and in `PROOFKIN_WORK_DIR`'s folder, where some may be from before.
    sources: Vec<PathBuf>,
}

/// The plans that take `profile`'s worktrees and clones to where `after`, the profile with
/// its new setting, keeps them.
fn plans(profile: &Profile, after: &Profile, env: Option<&OsStr>) -> Vec<Plan> {
    [WORKTREES, REPOS]
        .into_iter()
        .map(|kind| {
            let target = after.work_folder_with(kind, env);
            let in_env = env
                .map(Path::new)
                .filter(|env| env.is_absolute())
                .map(|env| env.join(kind).join(&profile.name));
            let places = [
                Some(profile.work_folder_with(kind, env)),
                Some(profile.default_work_folder(kind)),
                in_env,
            ];
            let mut sources: Vec<PathBuf> = Vec::new();
            for place in places.into_iter().flatten() {
                let new = !sources.iter().any(|source| same(source, &place));
                if place.is_dir() && !same(&place, &target) && new {
                    sources.push(place);
                }
            }
            Plan {
                kind,
                target,
                sources,
            }
        })
        .collect()
}

/// Refuses while a task or check works in one of the profile's worktrees there to move.
fn refuse_busy(profile: &Profile, plans: &[Plan]) -> Result<()> {
    let sources = plans
        .iter()
        .filter(|plan| plan.kind == WORKTREES)
        .flat_map(|plan| &plan.sources);
    if let Some(busy) = busy_in(sources) {
        bail!(
            "a task or check works in profile '{}''s worktree {} ({}) now: change its work \
             folder once it is done",
            profile.name,
            busy.name,
            busy.checkout.display()
        );
    }
    Ok(())
}

/// A numbered worktree in one of the worktrees folders `dirs` that a task or check works in.
fn busy_in<'a>(dirs: impl IntoIterator<Item = &'a PathBuf>) -> Option<NumberedWorktree> {
    dirs.into_iter().find_map(|dir| {
        numbered_worktrees(dir)
            .into_iter()
            .find(NumberedWorktree::in_use)
    })
}

/// The other profiles of a profiles folder whose shared folders or linked repositories point
/// into a profile's worktrees or clones that a change of its work folder moves, as its digital
/// workers' do (each shares its owner's folders at their paths): their records follow the
/// folders as they move. Each is held while this is, so no agent starts with it meanwhile (see
/// [`Profile::hold_instance`]).
#[derive(Default)]
pub(crate) struct Followers {
    held: Vec<(Profile, InstanceLock)>,
}

/// Holds the other profiles in `profile`'s profiles folder whose records point into `plans`'
/// sources (see [`Followers`]), but those `held` holds already: what it holds, and every such
/// profile. Refused while one's agent runs or a task or check works in one of its worktrees,
/// with `env` as `PROOFKIN_WORK_DIR`: its tasks work in the folders that move, and what they
/// wrote there after a folder was copied would go with the original.
fn hold_followers(
    profile: &Profile,
    plans: &[Plan],
    env: Option<&OsStr>,
    held: &Followers,
) -> Result<(Followers, Vec<Profile>)> {
    let sources: Vec<&PathBuf> = plans.iter().flat_map(|plan| &plan.sources).collect();
    let mut holding = Followers::default();
    let mut found = Vec::new();
    let Some(root) = profile.dir.parent().filter(|_| !sources.is_empty()) else {
        return Ok((holding, found));
    };
    let owner = &profile.name;
    for name in Profile::list_in(root) {
        if name == *owner {
            continue;
        }
        let other = Profile::open_in(root, &name)?;
        if !points_into(&other, &sources)? {
            continue;
        }
        let known = held.held.iter().any(|(held, _)| held.name == name);
        if !known {
            let Some(lock) = other.hold_instance()? else {
                bail!(
                    "profile '{name}''s agent is running, and its shared folders point into \
                     profile '{owner}''s worktrees or clones, which this moves: its tasks work \
                     in them. Stop it, change the work folder, then start it again"
                );
            };
            holding.held.push((other.clone(), lock));
        }
        let mut dirs = vec![
            other.worktrees_dir_with(env),
            other.default_work_folder(WORKTREES),
        ];
        dirs.dedup();
        if let Some(busy) = busy_in(&dirs) {
            bail!(
                "a task or check works in profile '{name}''s worktree {} ({}) now, and its \
                 shared folders point into profile '{owner}''s worktrees or clones, which this \
                 moves: change the work folder once it is done",
                busy.name,
                busy.checkout.display()
            );
        }
        found.push(other);
    }
    Ok((holding, found))
}

/// Whether one of `profile`'s shared folders or linked repositories is in one of `folders`.
fn points_into(profile: &Profile, folders: &[&PathBuf]) -> Result<bool> {
    let inside = |path: &Path| folders.iter().any(|folder| within(path, folder));
    let reading = || format!("reading profile '{}''s folders", profile.name);
    let shares = profile.shares().with_context(reading)?;
    let shared = shares
        .shares
        .iter()
        .any(|share| share.name != DATA_SHARE && inside(&share.path));
    let repos = RepoStore::load(&profile.repos_path()).with_context(reading)?;
    Ok(shared || repos.repos.iter().any(|repo| inside(&repo.path)))
}

/// Refuses a work folder whose worktrees or clones would be in, or hold, the profile's
/// worktrees and clones where they are now (they can't move into themselves), would be in one
/// of its shared folders (its peers would find them there), or in or around a folder tasks may
/// not use (`denied`).
fn refuse_overlaps(profile: &Profile, plans: &[Plan], denied: &[PathBuf]) -> Result<()> {
    let shares = profile.shares()?;
    let sources: Vec<&PathBuf> = plans.iter().flat_map(|plan| &plan.sources).collect();
    for plan in plans {
        let target = &plan.target;
        let clash = sources
            .iter()
            .find(|source| within(target, source) || within(source, target));
        if let Some(source) = clash {
            bail!(
                "{} would go to {}, in or around {}, where the profile keeps its worktrees or \
                 clones now: pick a work folder outside them",
                what(plan.kind),
                target.display(),
                source.display()
            );
        }
        if let Some(share) = shares
            .shares
            .iter()
            .find(|share| within(target, &share.path))
        {
            bail!(
                "{} would go to {}, in the folder '{}' the profile shares ({}): pick a work \
                 folder outside its shared folders",
                what(plan.kind),
                target.display(),
                share.name,
                share.path.display()
            );
        }
    }
    let targets: Vec<PathBuf> = plans.iter().map(|plan| plan.target.clone()).collect();
    refuse_denied(&targets, denied)
}

/// Refuses `roots` in or around a folder tasks may not use: of `denied`, such as the profiles
/// folder and the credentials in the home folder (see
/// [`crate::llm::policy::home_secret_paths`]).
fn refuse_denied(roots: &[PathBuf], denied: &[PathBuf]) -> Result<()> {
    for root in roots {
        if let Some(denied) = denied
            .iter()
            .find(|denied| within(root, denied) || within(denied, root))
        {
            bail!(
                "{} would be in or around {}, which tasks may not use: pick another work folder",
                root.display(),
                denied.display()
            );
        }
    }
    Ok(())
}

fn what(kind: &str) -> &'static str {
    match kind {
        WORKTREES => "the worktrees",
        _ => "the clones",
    }
}

/// A folder or file to move: from a place in a plan's sources to the same name in its target.
struct Entry {
    kind: &'static str,
    from: PathBuf,
    to: PathBuf,
}

/// What `plans` move, read before anything moves: each folder and file in their sources.
fn entries(plans: &[Plan]) -> Result<Vec<Entry>> {
    let mut found = Vec::new();
    for plan in plans {
        for source in &plan.sources {
            let mut names = fs::read_dir(source)
                .and_then(|read| {
                    read.map(|entry| entry.map(|entry| entry.file_name()))
                        .collect::<std::io::Result<Vec<OsString>>>()
                })
                .with_context(|| format!("reading {}", source.display()))?;
            names.sort();
            found.extend(names.into_iter().map(|name| Entry {
                kind: plan.kind,
                from: source.join(&name),
                to: plan.target.join(&name),
            }));
        }
    }
    Ok(found)
}

/// A folder that moved, with where it was and is with its links followed, as the profile's
/// records of it have it.
struct Done {
    kind: &'static str,
    from: PathBuf,
    to: PathBuf,
    from_real: PathBuf,
    to_real: PathBuf,
    how: How,
}

/// Puts back what moved, the last first, with the records of `profiles` that point at it: a
/// change that fails leaves things as they were. Says what it couldn't put back.
fn put_back(profiles: &[&Profile], done: &[Done]) -> Vec<String> {
    let mut stuck = Vec::new();
    for moved in done.iter().rev() {
        let back = match moved.how {
            How::Renamed => rename(&moved.to, &moved.from)
                .map_err(anyhow::Error::from)
                .and_then(|()| retarget(profiles, &moved.to_real, &moved.from_real)),
            How::Copied => retarget(profiles, &moved.to_real, &moved.from_real)
                .and_then(|()| remove(&moved.to).map_err(anyhow::Error::from)),
        };
        if let Err(error) = back {
            stuck.push(format!(
                "{} (now {}): {error:#}",
                moved.from.display(),
                moved.to.display()
            ));
        }
    }
    stuck
}

/// Has the deployment of each digital worker among `profiles` record which of its owner's folders
/// `done` moved on it, and its owner's agent say so (see [`crate::workers::follow`]). What
/// couldn't be goes to `notes`.
fn record_moved(profiles: &[&Profile], done: &[Done], notes: &mut Vec<String>) {
    for worker in profiles {
        let Some(owner) = &worker.config.owner else {
            continue;
        };
        let recorded = (|| -> Result<()> {
            let root = worker
                .dir
                .parent()
                .context("profile has no parent folder")?;
            let owner = Profile::open_in(root, owner)?;
            let theirs = owner.shares()?;
            let mut moved = worker.shares()?.shares;
            moved.retain(|share| {
                share.name != DATA_SHARE
                    && done.iter().any(|done| within(&share.path, &done.to_real))
                    && crate::workers::shared_by_owner(&theirs, share)
            });
            if moved.is_empty() {
                return Ok(());
            }
            crate::workers::follow::moved_with_owner(&owner, worker, &moved)
        })();
        if let Err(error) = recorded {
            notes.push(format!(
                "digital worker {}'s folders moved, but that couldn't be recorded: {error:#}",
                worker.name
            ));
        }
    }
}

/// Points the records of folders in `from` that each of `profiles` keeps (its shared folders,
/// its linked repositories, and what its digital workers have to follow) at the same folders in
/// `to`, where they are now.
fn retarget(profiles: &[&Profile], from: &Path, to: &Path) -> Result<()> {
    profiles
        .iter()
        .try_for_each(|profile| retarget_one(profile, from, to))
}

/// [`retarget`] for one profile.
fn retarget_one(profile: &Profile, from: &Path, to: &Path) -> Result<()> {
    let moves = |path: &Path| rebase(path, from, to);
    let shared = profile
        .shares()?
        .shares
        .iter()
        .any(|share| share.name != DATA_SHARE && moves(&share.path).is_some());
    if shared {
        profile.update_shares(|store| {
            for share in &mut store.shares {
                if share.name != DATA_SHARE
                    && let Some(path) = moves(&share.path)
                {
                    share.path = path;
                }
            }
            Ok(())
        })?;
    }
    if profile.config.owner.is_none() {
        crate::workers::follow::retarget_missed(profile, moves)?;
    }
    let path = profile.repos_path();
    let mut repos = RepoStore::load(&path)?;
    let mut linked = false;
    for repo in &mut repos.repos {
        if let Some(moved) = moves(&repo.path) {
            repo.path = moved;
            linked = true;
        }
    }
    if linked {
        repos.save(&path)?;
    }
    Ok(())
}

/// `path` in `to` where it was in `from`, if it was there, comparing names as this machine
/// does (in any case on Windows).
pub(crate) fn rebase(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let mut rest = path.components();
    for part in from.components() {
        let other = rest.next()?;
        let same = part == other
            || cfg!(windows)
                && part.as_os_str().to_string_lossy().to_lowercase()
                    == other.as_os_str().to_string_lossy().to_lowercase();
        if !same {
            return None;
        }
    }
    match rest.as_path() {
        rest if rest.as_os_str().is_empty() => Some(to.to_path_buf()),
        rest => Some(to.join(rest)),
    }
}

/// Repairs the links git keeps between the repository of each of the profile's folders shared
/// with worktrees and the worktrees a stopped agent left behind, where one or the other moved:
/// the repository's record of each worktree's path, and each worktree's of its repository.
/// The worktrees of `followers` (see [`Followers`]), which stay where they are, have their
/// links to a repository that moved repaired too. Returns how many of the profile's own
/// worktrees it repaired; what git couldn't do goes to `notes`.
fn repair(
    profile: &Profile,
    followers: &[Profile],
    env: Option<&OsStr>,
    done: &[Done],
    notes: &mut Vec<String>,
) -> usize {
    let shares = match profile.shares() {
        Ok(shares) => shares,
        Err(error) => {
            notes.push(format!(
                "git's links of the worktrees a stopped agent left behind weren't repaired: \
                 {error:#}"
            ));
            return 0;
        }
    };
    let left: Vec<NumberedWorktree> = numbered_worktrees(&profile.worktrees_dir_with(env))
        .into_iter()
        .filter(|worktree| worktree.checkout.join(".git").is_file())
        .collect();
    let repository_moved = |path: &Path| {
        done.iter().any(|moved| {
            moved.kind == REPOS && rebase(path, &moved.to_real, &moved.to_real).is_some()
        })
    };
    let mut repaired = 0;
    let mut repositories: Vec<PathBuf> = Vec::new();
    for share in shares.shares.iter().filter(|share| share.worktrees) {
        let named = |path: &Path| path.file_name() == Some(OsStr::new(&share.name));
        let folder_moved = done
            .iter()
            .any(|moved| moved.kind == WORKTREES && named(&moved.to));
        let checkouts: Vec<String> = left
            .iter()
            .filter(|worktree| folder_moved && named(&worktree.folder))
            .map(|worktree| worktree.checkout.to_string_lossy().into_owned())
            .collect();
        let moved = repository_moved(&share.path);
        if checkouts.is_empty() && !moved {
            continue;
        }
        let mut args = vec!["worktree", "repair"];
        args.extend(checkouts.iter().map(String::as_str));
        match git_blocking(&share.path, Path::new(".no-hooks"), &args) {
            Ok(_) => repaired += checkouts.len(),
            Err(error) => notes.push(format!(
                "git couldn't repair the links of folder '{}''s worktrees: {error:#}",
                share.name
            )),
        }
        repositories.push(share.path.clone());
    }
    // A repair in a repository repairs every worktree git has a record of, the followers'
    // among them: here, those of a repository that moved which only a follower shares.
    for follower in followers {
        let Ok(shares) = follower.shares() else {
            continue;
        };
        for share in shares.shares.iter().filter(|share| share.worktrees) {
            let known = repositories.iter().any(|path| same(path, &share.path));
            if known || !repository_moved(&share.path) {
                continue;
            }
            let args = ["worktree", "repair"];
            if let Err(error) = git_blocking(&share.path, Path::new(".no-hooks"), &args) {
                notes.push(format!(
                    "git couldn't repair the links of profile '{}''s worktrees of folder '{}': \
                     {error:#}",
                    follower.name, share.name
                ));
            }
            repositories.push(share.path.clone());
        }
    }
    repaired
}

/// `path` with its links followed, as the profile's records have the folders they name (see
/// [`crate::shares::ShareStore::add_with`]).
fn real(path: &Path) -> Result<PathBuf> {
    let real = fs::canonicalize(path).with_context(|| format!("finding {}", path.display()))?;
    Ok(crate::shares::plain_path(real))
}

/// `path` as the file system resolves it, for comparing paths: its longest part that exists
/// with its links followed, then the rest as given; in lower case on Windows, where case
/// doesn't matter.
fn resolved(path: &Path) -> PathBuf {
    let mut existing = path;
    let mut rest: Vec<&OsStr> = Vec::new();
    let found = loop {
        if let Ok(real) = fs::canonicalize(existing) {
            break plain(&real);
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name);
                existing = parent;
            }
            _ => {
                rest.clear();
                break path.to_path_buf();
            }
        }
    };
    let joined = rest.iter().rev().fold(found, |path, name| path.join(name));
    if cfg!(windows) {
        PathBuf::from(joined.to_string_lossy().to_lowercase())
    } else {
        joined
    }
}

/// Whether `path` is `folder` or in it, as the file system resolves them (in any case on
/// Windows).
pub(crate) fn within(path: &Path, folder: &Path) -> bool {
    resolved(path).starts_with(resolved(folder))
}

fn same(a: &Path, b: &Path) -> bool {
    resolved(a) == resolved(b)
}

/// Renames `from` to `to`, trying again for a moment while Windows denies it: a scanner or an
/// indexer may hold one of its files open for a moment.
pub(crate) fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Err(error)
                if cfg!(windows) && error.kind() == ErrorKind::PermissionDenied && tries < 20 =>
            {
                tries += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            renamed => return renamed,
        }
    }
}

/// Copies `from` to `to` on another drive, into a folder beside `to` that becomes `to` once the
/// copy is whole: `to` is never half there.
fn copy_beside(from: &Path, to: &Path) -> Result<()> {
    let name = to.file_name().context("a folder with no name")?;
    let part = to.with_file_name(format!(
        ".{}.moving-{}",
        name.to_string_lossy(),
        uuid::Uuid::new_v4()
    ));
    if let Err(error) = copy_tree(from, &part).and_then(|()| rename(&part, to)) {
        let _ = remove(&part);
        return Err(error)
            .with_context(|| format!("copying {} to {}", from.display(), to.display()));
    }
    Ok(())
}

/// Copies `from` to `to`, which isn't there: folders, files with their permissions and their
/// modification times (git's index and builds go by them), and links as links.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        return copy_link(from, to);
    }
    if meta.is_dir() {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        return fs::set_permissions(to, meta.permissions());
    }
    fs::copy(from, to)?;
    times_handle(to)?.set_modified(meta.modified()?)
}

/// A handle that may set `path`'s times, read-only as it may be.
#[cfg(windows)]
fn times_handle(path: &Path) -> std::io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_WRITE_ATTRIBUTES: what setting a file's times takes, granted for a read-only one too.
    fs::OpenOptions::new().access_mode(0x100).open(path)
}

/// A handle that may set `path`'s times: its owner sets them through any.
#[cfg(not(windows))]
fn times_handle(path: &Path) -> std::io::Result<fs::File> {
    fs::File::open(path)
}

#[cfg(unix)]
fn copy_link(from: &Path, to: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(fs::read_link(from)?, to)
}

#[cfg(windows)]
fn copy_link(from: &Path, to: &Path) -> std::io::Result<()> {
    let target = fs::read_link(from)?;
    if fs::metadata(from).is_ok_and(|meta| meta.is_dir()) {
        std::os::windows::fs::symlink_dir(target, to)
    } else {
        std::os::windows::fs::symlink_file(target, to)
    }
}

/// Removes the folder, file or link at `path`, if it is there.
fn remove(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            fs::remove_file(path).or_else(|_| fs::remove_dir(path))
        }
        Ok(meta) if meta.is_dir() => remove_tree(path),
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Removes the folder `path` with all it holds, read-only files too: git marks the objects of a
/// repository read-only, and Windows won't remove such a file as it is.
fn remove_tree(path: &Path) -> std::io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if cfg!(windows) && error.kind() == ErrorKind::PermissionDenied => {
            writable(path)?;
            fs::remove_dir_all(path)
        }
        removed => removed,
    }
}

/// Clears the read-only mark of `path` and of everything in it, following no link.
fn writable(path: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Ok(());
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            writable(&entry?.path())?;
        }
    }
    let mut permissions = meta.permissions();
    if permissions.readonly() {
        // Only on Windows, where it clears the read-only attribute and gives no one more access.
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::Access;
    use crate::github::Repo;
    use crate::worktree::Worktree;

    /// Runs git in `dir` as a test user, with no hooks: what it printed.
    fn git(dir: &Path, args: &[&str]) -> String {
        let mut all = vec!["-c", "user.name=t", "-c", "user.email=t@t"];
        all.extend(["-c", "core.autocrlf=false"]);
        all.extend(args);
        git_blocking(dir, Path::new(".no-hooks"), &all).unwrap()
    }

    /// Profile `p`'s folder `name` shared with worktrees: a repository with one commit, cloned
    /// next to the profiles folder as before any work folder, and linked.
    fn link(profile: &Profile, name: &str) -> PathBuf {
        let clone = profile.default_work_folder(REPOS).join(name);
        fs::create_dir_all(&clone).unwrap();
        fs::write(clone.join("a.txt"), "one\n").unwrap();
        git(&clone, &["init", "-q"]);
        git(&clone, &["add", "-A"]);
        git(&clone, &["commit", "-q", "-m", "init"]);
        let (path, _) = profile
            .update_shares(|shares| {
                let shared = shares.add_with(name, &clone, Access::Full, BTreeMap::new(), true)?;
                Ok(shared.path.clone())
            })
            .unwrap();
        let mut repos = RepoStore::load(&profile.repos_path()).unwrap();
        repos.repos.push(Repo {
            name: name.to_owned(),
            slug: format!("octo/{name}"),
            host: "github.com".to_owned(),
            path,
            branch: "main".to_owned(),
        });
        repos.save(&profile.repos_path()).unwrap();
        clone
    }

    /// Profile `p` in the Proofkin home `home`, with its folder `app` linked (see [`link`]).
    fn linked(home: &Path) -> (Profile, PathBuf) {
        let profile = Profile::open_in(&home.join("profiles"), "p").unwrap();
        profile.save().unwrap();
        let clone = link(&profile, "app");
        (profile, clone)
    }

    /// Where the profile's records have folder `name`: its shared folder's path and its linked
    /// repository's.
    fn recorded(profile: &Profile, name: &str) -> (PathBuf, PathBuf) {
        let shares = profile.shares().unwrap();
        let repos = RepoStore::load(&profile.repos_path()).unwrap();
        (
            shares.get(name).unwrap().path.clone(),
            repos.get(name).unwrap().path.clone(),
        )
    }

    /// #2268: a profile's worktrees and clones are in its own work folder, else in
    /// PROOFKIN_WORK_DIR's, else next to the profiles folder as they always were; a variable
    /// that isn't an absolute path counts as none.
    #[test]
    fn the_work_folder_is_the_profiles_own_else_proofkin_work_dir_else_next_to_the_profiles() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(&home.path().join("profiles"), "p").unwrap();
        profile.save().unwrap();
        let worktrees = home.path().join(".proofkin-worktrees").join("p");
        let repos = home.path().join(".proofkin-repos").join("p");
        assert_eq!(profile.work_dir_with(None), None);
        assert_eq!(profile.worktrees_dir_with(None), worktrees);
        assert_eq!(profile.repos_dir_with(None), repos);

        let env = home.path().join("env");
        let var = Some(env.as_os_str());
        assert_eq!(
            profile.work_dir_with(var),
            Some(WorkDir {
                path: env.clone(),
                from: WorkDirFrom::Env
            })
        );
        assert_eq!(
            profile.worktrees_dir_with(var),
            env.join("worktrees").join("p")
        );
        assert_eq!(profile.repos_dir_with(var), env.join("repos").join("p"));
        let relative = Some(OsStr::new("work"));
        assert_eq!(profile.work_dir_with(relative), None);
        assert_eq!(profile.worktrees_dir_with(relative), worktrees);

        // The profile's own setting wins, saved where every program reads it.
        let own = home.path().join("own");
        profile.save_work_dir(Some(&own)).unwrap();
        let profile = profile.reload().unwrap();
        assert_eq!(
            profile.work_dir_with(var),
            Some(WorkDir {
                path: own.clone(),
                from: WorkDirFrom::Profile
            })
        );
        assert_eq!(
            profile.worktrees_dir_with(var),
            own.join("worktrees").join("p")
        );
        assert_eq!(profile.repos_dir_with(var), own.join("repos").join("p"));
        // The variable applies to the profiles of the Proofkin home the program runs with
        // alone, not to one opened elsewhere, as this test's is.
        assert_eq!(profile.work_dir_env(), None);
        assert_eq!(profile.worktrees_dir(), own.join("worktrees").join("p"));
    }

    /// #2268: doctor's lines and the antivirus measure of the checks go through the work
    /// folder: doctor says what set it and checks the worktrees and clones in it, and a check in
    /// a worktree there counts for the profile.
    #[test]
    fn doctor_and_the_antivirus_measure_go_through_the_work_folder() {
        use crate::work_folders::antivirus::{Window, keep, last_checks};
        use crate::work_folders::{Os, fake::Fake};
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(&home.path().join("profiles"), "p").unwrap();
        profile.save().unwrap();
        let own = home.path().join("own");
        check(&own).unwrap();
        profile.save_work_dir(Some(&own)).unwrap();
        let profile = profile.reload().unwrap();
        let (worktrees, clones) = (own.join("worktrees").join("p"), own.join("repos").join("p"));

        let window = Window {
            at_ms: 1,
            millis: 1_000,
            processors: 4,
            antivirus: BTreeMap::from([("MsMpEng".to_owned(), 100)]),
            check_cpu_ms: None,
            checks: None,
        };
        keep(
            home.path(),
            &worktrees.join("app").join("boss").join("1"),
            window,
        )
        .unwrap();
        assert_eq!(last_checks(home.path(), "p").unwrap().unwrap().checks, 1);

        let text = |path: &Path| path.to_string_lossy().into_owned();
        let (held_worktrees, held_clones) = (text(&worktrees), text(&clones));
        let facts = Fake::new(Os::Windows)
            .exists(&[held_worktrees.as_str(), held_clones.as_str()])
            .volume(&text(&own), "D:\\", "ReFS")
            .answer(
                "fsutil devdrv query",
                Ok("Developer volumes are enabled.\n"),
            )
            .answer(
                "fsutil devdrv query D:",
                Ok("This is a trusted developer volume.\n"),
            );
        let lines = crate::setup::work_folder_lines(&profile, &facts, home.path());
        assert_eq!(
            lines[1],
            format!(
                "  OK   {:<22} {} (the profile's own setting): the worktrees in {}, the clones \
                 in {}",
                "work folder",
                own.display(),
                worktrees.display(),
                clones.display()
            )
        );
        let held = format!(
            "D: is a Dev Drive, which Defender scans in performance mode, after each write: it \
             holds the worktrees ({}) and the clones ({})",
            worktrees.display(),
            clones.display()
        );
        assert!(lines[2].contains(&held), "{held:?} in {lines:#?}");
        assert!(lines[3].starts_with("  OK   antivirus "), "{lines:#?}");
    }

    /// #2268: a work folder that isn't an absolute path Proofkin can make and write in, or
    /// whose worktrees or clones would be in the profile's worktrees and clones, in a folder it
    /// shares or in one tasks may not use, is refused, changing nothing; and an agent refuses
    /// to start with a saved one it can't use, saying how to fix it.
    #[test]
    fn an_invalid_work_folder_is_refused_and_changes_nothing() {
        let home = tempfile::tempdir().unwrap();
        let (profile, clone) = linked(home.path());
        let file = home.path().join("a-file");
        fs::write(&file, "not a folder").unwrap();
        let data = profile.data_folder();
        let cases = [
            (PathBuf::from("work"), "must be an absolute path"),
            (file.join("work"), "Proofkin can't make the work folder"),
            (
                home.path().join("x").join("..").join("work"),
                "without '..'",
            ),
            (
                clone.join("work"),
                "where the profile keeps its worktrees or clones now",
            ),
            (data.join("work"), "in the folder 'data' the profile shares"),
        ];
        let before = recorded(&profile, "app");
        for (dir, why) in cases {
            let error = set_with(&profile, Some(&dir), None, relocate).unwrap_err();
            let said = format!("{error:#}");
            assert!(said.contains(why), "{dir:?}: {why:?} in {said}");
            assert_eq!(profile.reload().unwrap().config.work_dir, None);
            assert_eq!(recorded(&profile, "app"), before);
            assert!(clone.join(".git").is_dir());
        }
        assert!(!clone.join("work").exists() && !data.join("work").exists());

        let denied = home.path().join(".ssh");
        let error =
            refuse_denied(&[denied.join("work").join("repos").join("p")], &[denied]).unwrap_err();
        assert!(
            error.to_string().contains("which tasks may not use"),
            "{error}"
        );

        // A saved one the agent can't use.
        for (dir, why) in [
            (PathBuf::from("work"), "must be an absolute path"),
            (file.join("work"), "Proofkin can't make the work folder"),
        ] {
            profile.save_work_dir(Some(&dir)).unwrap();
            let said = format!("{:#}", ready(&profile.reload().unwrap()).unwrap_err());
            assert!(said.contains(why), "{said}");
            assert!(
                said.contains("proofkin profile set work-dir <folder> --profile p"),
                "{said}"
            );
        }
        let work = home.path().join("work");
        profile.save_work_dir(Some(&work)).unwrap();
        ready(&profile.reload().unwrap()).unwrap();
        assert!(work.is_dir(), "the agent makes it as it starts");
    }

    /// #2268: the work folder doesn't change while the profile's agent runs, while a task or
    /// check works in one of its worktrees, or while a join of it waits to finish: each refusal
    /// says why and changes nothing.
    #[tokio::test]
    async fn a_change_is_refused_while_the_agent_a_task_or_a_join_uses_the_folders() {
        let home = tempfile::tempdir().unwrap();
        let (profile, clone) = linked(home.path());
        let work = home.path().join("work");
        let refused = |profile: &Profile| {
            let error = set_with(profile, Some(&work), None, relocate).unwrap_err();
            format!("{error:#}")
        };

        let agent = profile.lock_instance().unwrap();
        let said = refused(&profile);
        assert!(said.contains("profile 'p''s agent is running"), "{said}");
        drop(agent);

        let root = profile.worktrees_dir_with(None).join("app");
        let task = Worktree::create(&clone, &root, "p2p/boss/1-1")
            .await
            .unwrap();
        let said = refused(&profile);
        assert!(
            said.contains("a task or check works in profile 'p''s worktree app/boss/1"),
            "{said}"
        );
        drop(task);

        let pending = profile.dir.join(crate::join::PENDING_FILE);
        fs::write(&pending, "{}").unwrap();
        let said = refused(&profile);
        assert!(
            said.contains("run that proofkin join command again"),
            "{said}"
        );
        fs::remove_file(&pending).unwrap();

        assert_eq!(profile.reload().unwrap().config.work_dir, None);
        assert!(!work.exists());
        assert!(clone.join(".git").is_dir() && root.is_dir());
        set_with(&profile, Some(&work), None, relocate).unwrap();
        assert_eq!(profile.reload().unwrap().config.work_dir, Some(work));
    }

    /// #2268: setting the work folder moves the clones and the worktrees, with the build caches
    /// they keep and one a stopped agent left behind: the shared folder and the linked
    /// repository point at the clone's new path, git's links between the clone and the worktree
    /// are repaired, so git works in it and the next task takes the next number, beside it. Back
    /// to the default, they move back.
    #[tokio::test]
    async fn the_clones_worktrees_and_their_links_still_work_after_a_move() {
        let home = tempfile::tempdir().unwrap();
        let (profile, clone) = linked(home.path());
        let peer = profile.worktrees_dir_with(None).join("app").join("boss");
        fs::create_dir_all(peer.join(".cache").join("1").join("target")).unwrap();
        fs::write(peer.join(".cache").join("1.lock"), "").unwrap();
        fs::write(peer.join(".cache/1/target/warm"), "warm").unwrap();
        let left = peer.join("1");
        let left_arg = left.to_string_lossy().into_owned();
        git(&clone, &["worktree", "add", "-q", "--detach", &left_arg]);
        fs::write(left.join("unfinished.txt"), "left behind").unwrap();

        let work = home.path().join("work");
        let change = set_with(&profile, Some(&work), None, relocate).unwrap();
        let profile = profile.reload().unwrap();
        assert_eq!(profile.config.work_dir, Some(work.clone()));
        let (worktrees, repos) = (
            work.join("worktrees").join("p"),
            work.join("repos").join("p"),
        );
        assert_eq!((&change.worktrees, &change.repos), (&worktrees, &repos));
        let moved: Vec<(PathBuf, PathBuf)> = change
            .moved
            .iter()
            .map(|moved| (moved.from.clone(), moved.to.clone()))
            .collect();
        assert_eq!(
            moved,
            [
                (peer.parent().unwrap().to_path_buf(), worktrees.join("app")),
                (clone.clone(), repos.join("app")),
            ]
        );
        assert_eq!(change.repaired, 1);
        assert!(change.notes.is_empty(), "{:?}", change.notes);
        assert!(!clone.exists() && !profile.default_work_folder(WORKTREES).exists());

        let new_clone = repos.join("app");
        let new_clone_real = real(&new_clone).unwrap();
        assert_eq!(
            recorded(&profile, "app"),
            (new_clone_real.clone(), new_clone_real.clone())
        );
        let new_peer = worktrees.join("app").join("boss");
        let new_left = new_peer.join("1");
        assert_eq!(
            fs::read_to_string(new_peer.join(".cache/1/target/warm")).unwrap(),
            "warm"
        );
        assert_eq!(
            git(&new_left, &["status", "--porcelain"]).trim(),
            "?? unfinished.txt"
        );
        let listed: Vec<PathBuf> = git(&new_clone, &["worktree", "list", "--porcelain"])
            .lines()
            .filter_map(|line| line.strip_prefix("worktree "))
            .map(|path| real(Path::new(path)).unwrap())
            .collect();
        assert_eq!(listed, [new_clone_real.clone(), real(&new_left).unwrap()]);

        let next = Worktree::create(&new_clone_real, &worktrees.join("app"), "p2p/boss/2-1")
            .await
            .unwrap();
        assert_eq!(next.path, new_peer.join("2"));
        drop(next);
        assert!(new_left.join("unfinished.txt").is_file());

        let change = set_with(&profile, None, None, relocate).unwrap();
        let profile = profile.reload().unwrap();
        assert_eq!(profile.config.work_dir, None);
        assert_eq!(change.dir, None);
        assert_eq!(change.repaired, 1);
        let clone_real = real(&clone).unwrap();
        assert_eq!(recorded(&profile, "app"), (clone_real.clone(), clone_real));
        assert_eq!(
            git(&left, &["status", "--porcelain"]).trim(),
            "?? unfinished.txt"
        );
        assert!(!worktrees.exists() && !repos.exists());
    }

    /// #2268: a move that fails puts back what it moved before, with the records that point at
    /// it, and keeps the setting as it was.
    #[test]
    fn a_move_that_fails_puts_back_what_moved_and_keeps_the_setting() {
        fn full(from: &Path, to: &Path) -> Result<How> {
            if from.ends_with("web") {
                bail!("the disk is full");
            }
            relocate(from, to)
        }
        let home = tempfile::tempdir().unwrap();
        let (profile, clone) = linked(home.path());
        let web = link(&profile, "web");
        let before = (recorded(&profile, "app"), recorded(&profile, "web"));
        let work = home.path().join("work");

        let said = format!(
            "{:#}",
            set_with(&profile, Some(&work), None, full).unwrap_err()
        );
        assert!(
            said.contains("could not change profile 'p''s work folder; nothing changed"),
            "{said}"
        );
        assert!(said.contains("the disk is full"), "{said}");
        assert!(clone.join(".git").is_dir() && web.join(".git").is_dir());
        assert!(!work.join("repos").join("p").join("app").exists());
        assert_eq!(
            (recorded(&profile, "app"), recorded(&profile, "web")),
            before
        );
        assert_eq!(profile.reload().unwrap().config.work_dir, None);
    }

    /// #2268: an owner's digital worker shares its owner's folders at their paths, so when the
    /// owner's work folder changes, the worker's shared folder follows the clone, and git still
    /// works in a worktree of it the worker's stopped agent left behind. The change is refused,
    /// changing nothing, while the worker's agent runs or a task works in one of its worktrees;
    /// and a move that fails puts the worker's shared folder back with the clone.
    #[tokio::test]
    async fn a_workers_shared_folder_follows_its_owners_clone() {
        fn full(from: &Path, to: &Path) -> Result<How> {
            if from.ends_with("web") {
                bail!("the disk is full");
            }
            relocate(from, to)
        }
        let home = tempfile::tempdir().unwrap();
        let (owner, clone) = linked(home.path());
        let mut worker = Profile::open_in(&home.path().join("profiles"), "w").unwrap();
        worker.config.owner = Some(owner.name.clone());
        worker.save().unwrap();
        let shared = owner.shares().unwrap().get("app").unwrap().path.clone();
        worker
            .update_shares(|shares| {
                shares.add_with("app", &shared, Access::Full, BTreeMap::new(), true)?;
                Ok(())
            })
            .unwrap();
        let path_of =
            |profile: &Profile| profile.shares().unwrap().get("app").unwrap().path.clone();
        let work = home.path().join("work");
        let refused = |mover: Mover| {
            let error = set_with(&owner, Some(&work), None, mover).unwrap_err();
            format!("{error:#}")
        };

        let agent = worker.lock_instance().unwrap();
        let said = refused(relocate);
        assert!(said.contains("profile 'w''s agent is running"), "{said}");
        drop(agent);
        let root = worker.worktrees_dir_with(None).join("app");
        let task = Worktree::create(&clone, &root, "p2p/boss/1-1")
            .await
            .unwrap();
        let said = refused(relocate);
        assert!(
            said.contains("a task or check works in profile 'w''s worktree app/boss/1"),
            "{said}"
        );
        drop(task);
        assert_eq!(owner.reload().unwrap().config.work_dir, None);
        assert_eq!(path_of(&worker), shared);
        assert!(clone.join(".git").is_dir() && !work.exists());

        let left = root.join("boss").join("1");
        let left_arg = left.to_string_lossy().into_owned();
        git(&clone, &["worktree", "add", "-q", "--detach", &left_arg]);
        let web = link(&owner, "web");
        let said = refused(full);
        assert!(said.contains("nothing changed"), "{said}");
        assert_eq!(path_of(&worker), shared, "put back with the clone");
        assert!(clone.join(".git").is_dir() && web.join(".git").is_dir());

        let change = set_with(&owner, Some(&work), None, relocate).unwrap();
        assert_eq!(change.followers, ["w"]);
        let moved = real(&work.join("repos").join("p").join("app")).unwrap();
        assert_eq!(path_of(&worker), moved);
        assert_eq!(path_of(&owner.reload().unwrap()), moved);
        assert!(!clone.exists());
        assert_eq!(git(&left, &["status", "--porcelain"]), "");
    }

    /// A change of the owner's folder that its worker couldn't follow yet (#4327) goes with the
    /// folder to its new path, where the worker follows it, and the owner's agent hears it moved.
    #[test]
    fn what_a_worker_has_yet_to_follow_moves_with_its_owners_clone() {
        use crate::workers::follow;

        let home = tempfile::tempdir().unwrap();
        let (owner, _) = linked(home.path());
        let worker = owner.create_digital_worker("w", None).unwrap();
        let shared = owner.shares().unwrap().get("app").unwrap().path.clone();
        worker
            .update_shares(|shares| shares.add("app", &shared, Access::Full).map(drop))
            .unwrap();
        let good = fs::read(worker.shares_path()).unwrap();
        fs::write(worker.shares_path(), "not JSON").unwrap();
        let (_, _, told) = follow::update_shares(&owner, |shares| {
            let app = shares.shares.iter_mut().find(|s| s.name == "app");
            app.unwrap().max_access = Access::ReadOnly;
            Ok(())
        })
        .unwrap();
        assert_eq!(told.failed.len(), 1);
        fs::write(worker.shares_path(), good).unwrap();

        let work = home.path().join("work");
        set_with(&owner, Some(&work), None, relocate).unwrap();
        let app = || worker.shares().unwrap().get("app").unwrap().clone();
        assert_ne!(app().path, shared);
        let notes = follow::take_notes(&owner).unwrap();
        let moved = format!("your folder app: moved to {}", app().path.display());
        assert!(notes.iter().any(|n| n.text.ends_with(&moved)), "{notes:?}");
        assert!(follow::admits(&worker).is_err());
        follow::retry(&owner).unwrap();
        assert!(follow::admits(&worker).is_ok());
        assert_eq!(app().max_access, Access::ReadOnly);
    }

    /// #2268: on another drive, a folder is copied whole beside its new place first, keeping
    /// its files' contents, modification times and read-only marks, and its links; git finds
    /// the copy the repository it was; the original stays until the change is saved, then goes,
    /// read-only files and all.
    #[test]
    fn a_copy_to_another_drive_keeps_the_files_their_times_and_the_repository() {
        let home = tempfile::tempdir().unwrap();
        let (_, clone) = linked(home.path());
        let file = clone.join("a.txt");
        let then = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        fs::OpenOptions::new()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(then)
            .unwrap();
        let mut permissions = fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&file, permissions).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("a.txt", clone.join("link")).unwrap();

        let elsewhere = home.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let to = elsewhere.join("app");
        copy_beside(&clone, &to).unwrap();
        let copied = to.join("a.txt");
        assert_eq!(fs::read_to_string(&copied).unwrap(), "one\n");
        let meta = fs::metadata(&copied).unwrap();
        assert_eq!(meta.modified().unwrap(), then);
        assert!(meta.permissions().readonly());
        #[cfg(unix)]
        assert_eq!(fs::read_link(to.join("link")).unwrap(), Path::new("a.txt"));
        assert_eq!(
            git(&to, &["rev-parse", "HEAD"]),
            git(&clone, &["rev-parse", "HEAD"])
        );
        assert_eq!(git(&to, &["status", "--porcelain", "-uno"]), "");
        let beside: Vec<OsString> = fs::read_dir(&elsewhere)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(beside, [OsString::from("app")]);

        assert!(clone.join(".git").is_dir(), "the original stays for now");
        remove(&clone).unwrap();
        assert!(!clone.exists());
    }
}
