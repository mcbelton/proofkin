//! Outputs too long for the model of a session that may not write in its workspace (#4836): the
//! CLI saves them in a private folder of the session's own, or, where it has none, they are cut.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use crate::housekeeping::LiveSession;

/// The folder in a Copilot home that holds the sessions' private folders. It is in the profile,
/// which no task reads, whatever folder its agent shares.
const FOLDER: &str = "proofkin-outputs";

/// A session's own folder for its long outputs, removed when dropped.
pub(super) struct PrivateOutputs {
    folder: PathBuf,
    /// Marks the folder as in use, for [`remove_left_over`].
    _live: LiveSession,
}

impl PrivateOutputs {
    /// Makes one in the Copilot home `home`, for a session that reads `workspace`, and removes
    /// those that a process which ended early left there. It is never in `workspace`.
    pub(super) fn make(home: &Path, workspace: &Path) -> Result<Self> {
        let read = std::fs::canonicalize(workspace)
            .with_context(|| format!("opening {}", workspace.display()))?;
        let outside = |folder: &Path| -> Result<()> {
            let real = std::fs::canonicalize(folder)
                .with_context(|| format!("opening {}", folder.display()))?;
            ensure!(
                !real.starts_with(&read),
                "{} is in the folder the session reads",
                folder.display()
            );
            Ok(())
        };
        let home = std::path::absolute(home).context("finding the Copilot home")?;
        std::fs::create_dir_all(&home).with_context(|| format!("making {}", home.display()))?;
        outside(&home)?;
        let all = home.join(FOLDER);
        match make_owner_only(&all) {
            Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {
                return Err(error).with_context(|| format!("making {}", all.display()));
            }
            _ => outside(&all)?,
        }
        // A link could lead into a folder that is shared, or read by another session.
        let found = std::fs::symlink_metadata(&all)
            .with_context(|| format!("opening {}", all.display()))?;
        ensure!(found.is_dir(), "{} is a link or a file", all.display());
        remove_left_over(&home, &all);
        let name = format!("outputs-{}", uuid::Uuid::new_v4().simple());
        let live = LiveSession::hold(&home, &name)?;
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

/// Makes the folder `dir`, for its owner only (0700 on Unix; elsewhere as the profile it is in).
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
        "[Proofkin cut this output: {end} of its {} bytes are shown, and the rest wasn't saved. \
         To see more, narrow your command or search: fewer files, lines or results.]",
        text.len()
    );
    if end == 0 {
        return note;
    }
    format!("{}\n{note}", show(&text[..end]))
}
