//! Outputs too long for a session's model (#4836): the CLI saves them in a private folder of the
//! session's own, which the model's shell may read but not write, or, where it has none, they are
//! cut.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use crate::housekeeping::LiveSession;
use crate::profile::Profile;

/// A session's own folder for its long outputs, removed when dropped.
pub(super) struct PrivateOutputs {
    folder: PathBuf,
    /// Marks the folder as in use, for [`remove_left_over`].
    _live: LiveSession,
}

impl PrivateOutputs {
    /// Makes one in `all`, for a session that reads `workspace`, and marks it as in use in the
    /// Copilot home `home`. Removes those that a process which ended early left there. It is
    /// never in `workspace`, nor in one of the folders `closed`: those that other sessions read,
    /// and those that the session's own shell can't.
    pub(super) fn make(
        home: &Path,
        all: &Path,
        workspace: &Path,
        closed: &[PathBuf],
    ) -> Result<Self> {
        let mut refused = vec![
            std::fs::canonicalize(workspace)
                .with_context(|| format!("opening {}", workspace.display()))?,
        ];
        for folder in closed {
            match std::fs::canonicalize(folder) {
                Ok(folder) => refused.push(folder),
                // A folder that is gone holds nothing.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(error).with_context(|| format!("opening {}", folder.display()));
                }
            }
        }
        let outside = |folder: &Path| -> Result<()> {
            let real = std::fs::canonicalize(folder)
                .with_context(|| format!("opening {}", folder.display()))?;
            ensure!(
                !refused.iter().any(|refused| real.starts_with(refused)),
                "{} is in the folder the session reads, a shared one or one its shell can't read",
                folder.display()
            );
            Ok(())
        };
        let all = std::path::absolute(all).context("finding the folder for long outputs")?;
        // Before anything is made, so that nothing is left in a folder it may not be in.
        if let Some(there) = all.ancestors().find(|folder| folder.exists()) {
            outside(there)?;
        }
        let parent = all
            .parent()
            .context("the folder for long outputs is a drive")?;
        if let Some(base) = parent.parent() {
            std::fs::create_dir_all(base).with_context(|| format!("making {}", base.display()))?;
        }
        for folder in [parent, &all] {
            match make_owner_only(folder) {
                Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {
                    return Err(error).with_context(|| format!("making {}", folder.display()));
                }
                _ => outside(folder)?,
            }
            // A link could lead into a folder that is shared, or read by another session.
            let found = std::fs::symlink_metadata(folder)
                .with_context(|| format!("opening {}", folder.display()))?;
            ensure!(found.is_dir(), "{} is a link or a file", folder.display());
        }
        remove_left_over(home, &all);
        let name = format!("outputs-{}", uuid::Uuid::new_v4().simple());
        let live = LiveSession::hold(home, &name)?;
        let folder = all.join(name);
        make_owner_only(&folder).with_context(|| format!("making {}", folder.display()))?;
        Ok(Self {
            folder,
            _live: live,
        })
    }

    pub(super) fn folder(&self) -> &Path {
        &self.folder
    }
}

impl Drop for PrivateOutputs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// The folders that `profile` and the other profiles in its profiles folder, such as its digital
/// workers, share now: their sessions may read what is there.
pub(super) fn shared_folders(profile: &Profile) -> Result<Vec<PathBuf>> {
    let mut stores = vec![profile.shares()?];
    if let Some(root) = profile.dir.parent() {
        for name in Profile::read_list_in(root)? {
            if name != profile.name {
                stores.push(Profile::open_in(root, &name)?.shares()?);
            }
        }
    }
    let shares = stores.into_iter().flat_map(|store| store.shares);
    Ok(shares.map(|share| share.path).collect())
}

/// Makes the folder `dir`, for its owner only (0700 on Unix; elsewhere as the folder it is in).
fn make_owner_only(dir: &Path) -> std::io::Result<()> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Removes the folders in `all`, of the Copilot home `home`, whose sessions no process runs.
fn remove_left_over(home: &Path, all: &Path) {
    for entry in std::fs::read_dir(all).into_iter().flatten().flatten() {
        let name = entry.file_name();
        // Held, so no session has it; let go, its mark goes too.
        if let Some(_over) = name.to_str().and_then(|n| LiveSession::hold(home, n).ok()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// How much of an output a model without a folder for long ones gets, in bytes: as much as the
/// CLI shows whole by default.
pub(super) const SHOWN: usize = 20 * 1024;

/// How the note starts that [`cut_to`] ends a cut output with.
const CUT: &str = "[Proofkin cut this output: ";

/// Whether [`cut_to`] cut `output`, by its last line.
pub(super) fn was_cut(output: &str) -> bool {
    let last = output.lines().next_back();
    last.is_some_and(|last| last.starts_with(CUT))
}

/// What of `text`, an output or a part of one, its model gets as `show` shows it, when `left`
/// bytes of the output may still be shown: all of it, or its start and that it was cut.
pub(super) fn cut_to(text: &str, left: &mut usize, show: &dyn Fn(&str) -> String) -> String {
    if text.len() <= *left {
        *left -= text.len();
        return show(text);
    }
    let end = (0..=*left)
        .rev()
        .find(|&end| text.is_char_boundary(end))
        .unwrap_or_default();
    *left = 0;
    let note = format!(
        "{CUT}{end} of its {} bytes are shown, and the rest wasn't saved. \
         To see more, narrow your command or search: fewer files, lines or results.]",
        text.len()
    );
    if end == 0 {
        return note;
    }
    format!("{}\n{note}", show(&text[..end]))
}
