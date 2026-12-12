//! How a conversation is kept on a shelf (#2064): in a folder of its own, `<id>/`, with its
//! title, responder and state in `meta.json`, written atomically and only when they change, its
//! messages in its append-only turn log, `turns.jsonl` (see [`super::turn_log`]), and its asks'
//! receipts in the append-only `receipts.jsonl` (see [`super::receipts`]), which go wherever its
//! folder goes. A conversation kept before is one JSON file, `<id>.json`: it is read as before,
//! and split into the two on its first new message, its messages keeping their ids and places.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::turn_log::{self, TURNS};
use super::{Conversation, NamedBy, With};
use crate::chat_actions::Action;
use crate::chat_tools::ToolAction;
use crate::shelves::is_id;
use crate::store::write_atomic_private;

/// A conversation's title, responder and state, in its folder.
const META: &str = "meta.json";

/// What a conversation read from its shelf has there: what saving it writes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Stored {
    /// It is one JSON file, as conversations were kept before #2064.
    legacy: bool,
    /// Beside its folder, the file it was split from is left, as when a crash stopped the split.
    stale_file: bool,
    /// How many of its messages are kept.
    logged: usize,
    /// How many bytes hold them: of its turn log, or of its file.
    pub(super) bytes: u64,
    /// Its turn log's last line lacks its newline.
    open: bool,
    /// A message already kept was changed (edited or deleted): its turn log is written whole
    /// on the next save.
    pub(super) rewrite: bool,
}

/// What `meta.json` keeps of a conversation: all but its messages, and when it last changed,
/// which its messages say.
#[derive(Serialize, Deserialize)]
struct Meta {
    id: String,
    title: String,
    #[serde(default)]
    named_by: NamedBy,
    with: With,
    created_ms: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    m365: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archived_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    deleted_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restored_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    continued_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    continued_in: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    actions: Vec<Action>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tool_actions: Vec<ToolAction>,
}

impl Meta {
    fn of(c: &Conversation) -> Self {
        Self {
            id: c.id.clone(),
            title: c.title.clone(),
            named_by: c.named_by,
            with: c.with.clone(),
            created_ms: c.created_ms,
            m365: c.m365,
            pinned: c.pinned,
            archived_ms: c.archived_ms,
            deleted_ms: c.deleted_ms,
            restored_ms: c.restored_ms,
            continued_from: c.continued_from.clone(),
            continued_in: c.continued_in.clone(),
            actions: c.actions.clone(),
            tool_actions: c.tool_actions.clone(),
        }
    }

    fn into_conversation(self, log: turn_log::Log, stale_file: bool) -> Conversation {
        let updated_ms = log
            .messages
            .iter()
            .map(|m| m.at_ms)
            .fold(self.created_ms, u64::max);
        Conversation {
            id: self.id,
            title: self.title,
            named_by: self.named_by,
            with: self.with,
            created_ms: self.created_ms,
            updated_ms,
            m365: self.m365,
            pinned: self.pinned,
            archived_ms: self.archived_ms,
            deleted_ms: self.deleted_ms,
            restored_ms: self.restored_ms,
            continued_from: self.continued_from,
            continued_in: self.continued_in,
            actions: self.actions,
            tool_actions: self.tool_actions,
            stored: Stored {
                legacy: false,
                stale_file,
                logged: log.messages.len(),
                bytes: log.kept,
                open: log.open,
                rewrite: false,
            },
            messages: log.messages,
        }
    }
}

fn folder(shelf: &Path, id: &str) -> PathBuf {
    shelf.join(id)
}

/// The file a conversation was kept in before #2064.
fn file(shelf: &Path, id: &str) -> PathBuf {
    shelf.join(format!("{id}.json"))
}

/// Reads conversation `id` from folder `shelf`: from its own folder, else from the file it was
/// kept in before; none when it is in neither.
pub(super) fn load(shelf: &Path, id: &str) -> Result<Option<Conversation>> {
    let folder = folder(shelf, id);
    let path = folder.join(META);
    let meta: Meta = match std::fs::read(&path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return load_file(shelf, id),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let log = turn_log::read(&folder.join(TURNS))?;
    if log.messages.is_empty() && !folder.is_dir() {
        // Moved to another shelf while it was read (reads don't take the lock).
        return Ok(None);
    }
    Ok(Some(meta.into_conversation(log, file(shelf, id).exists())))
}

/// Reads conversation `id` from the one JSON file it was kept in before #2064, as before; its
/// messages get the ids and places they keep once it is split.
fn load_file(shelf: &Path, id: &str) -> Result<Option<Conversation>> {
    let path = file(shelf, id);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let mut conversation: Conversation =
        serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))?;
    for (seq, message) in (0u64..).zip(conversation.messages.iter_mut()) {
        message.seq = seq;
        if message.id.is_empty() {
            message.id = turn_log::kept_id(&conversation.id, seq, message.at_ms);
        }
    }
    conversation.stored = Stored {
        legacy: true,
        stale_file: false,
        logged: conversation.messages.len(),
        bytes: bytes.len() as u64,
        open: false,
        rewrite: false,
    };
    Ok(Some(conversation))
}

/// Makes `dir`, owner-only (0700 on Unix).
fn make_private_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("making {} owner-only", dir.display()))?;
    }
    Ok(())
}

fn remove_file(path: &Path) -> Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).with_context(|| format!("deleting {}", path.display())),
    }
}

/// Saves `conversation` in folder `shelf`. Its new messages are appended to its turn log, and
/// its `meta.json` is written only when what it keeps changed. When a message already kept was
/// edited or deleted, its turn log is written whole instead, atomically. One read from the file
/// it was kept in before #2064 is written there whole, as before, until its first new message;
/// that splits it into its folder, the file going last, so a crash loses nothing.
pub(super) fn save(conversation: &mut Conversation, shelf: &Path) -> Result<()> {
    let id = conversation.id.clone();
    let stored = &conversation.stored;
    if stored.legacy && conversation.messages.len() == stored.logged {
        let bytes = serde_json::to_vec_pretty(conversation)?;
        write_atomic_private(&file(shelf, &id), &bytes)?;
        conversation.stored.bytes = bytes.len() as u64;
        conversation.stored.rewrite = false;
        return Ok(());
    }
    let folder = folder(shelf, &id);
    make_private_dir(&folder)?;
    let from = if stored.legacy { 0 } else { stored.logged };
    for (seq, message) in (0u64..).zip(conversation.messages.iter_mut()).skip(from) {
        message.stamp(seq);
    }
    let turns = folder.join(TURNS);
    let stored = &mut conversation.stored;
    if stored.legacy || stored.rewrite {
        stored.bytes = turn_log::write_whole(&turns, &conversation.messages)?;
        stored.open = false;
        stored.rewrite = false;
    } else if from < conversation.messages.len() {
        stored.bytes = turn_log::append(
            &turns,
            stored.bytes,
            stored.open,
            &conversation.messages[from..],
        )?;
        stored.open = false;
    }
    stored.logged = conversation.messages.len();
    let meta = serde_json::to_vec_pretty(&Meta::of(conversation))?;
    let path = folder.join(META);
    if std::fs::read(&path).ok().as_deref() != Some(meta.as_slice()) {
        write_atomic_private(&path, &meta)?;
    }
    let stored = &mut conversation.stored;
    if stored.legacy || stored.stale_file {
        remove_file(&file(shelf, &id))?;
        stored.legacy = false;
        stored.stale_file = false;
    }
    Ok(())
}

/// Renames `from` to `to`, trying again briefly while Windows has a file of it open.
fn rename(from: &Path, to: &Path) -> Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(_) if cfg!(windows) && tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("moving {} to {}", from.display(), to.display()));
            }
        }
    }
}

/// Moves `conversation` from folder `from` to folder `to`, saved as it is first: its folder (or
/// its file, until it is split) is renamed, so its turn log isn't written again.
pub(super) fn shelve(conversation: &mut Conversation, from: &Path, to: &Path) -> Result<()> {
    save(conversation, from)?;
    let id = &conversation.id;
    if conversation.stored.legacy {
        rename(&file(from, id), &file(to, id))
    } else {
        rename(&folder(from, id), &folder(to, id))
    }
}

/// Removes conversation `id` from folder `shelf`: its folder and its file. Whether there was
/// either.
pub(super) fn remove(shelf: &Path, id: &str) -> Result<bool> {
    let folder = folder(shelf, id);
    let had_folder = match std::fs::remove_dir_all(&folder) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e).with_context(|| format!("deleting {}", folder.display())),
    };
    Ok(remove_file(&file(shelf, id))? || had_folder)
}

/// Whether conversation `id` is kept in folder `shelf`.
pub(super) fn is_kept(shelf: &Path, id: &str) -> bool {
    folder(shelf, id).join(META).is_file() || file(shelf, id).is_file()
}

/// The folder conversation `id` is kept in on folder `shelf`, its receipts beside its turn log
/// (see [`super::receipts`]); none when it isn't there, or is still kept as one file.
pub(super) fn split(shelf: &Path, id: &str) -> Option<PathBuf> {
    let folder = folder(shelf, id);
    folder.join(META).is_file().then_some(folder)
}

/// What conversation `id`'s files on folder `shelf` are now, by their sizes and when they were
/// last written: its `meta.json` and turn log, or the file it was kept in before #2064. Any
/// write to them changes it, so the search index (see [`super::index`]) tells a conversation it
/// is behind on without reading it. None when it isn't there.
pub(super) fn stamp(shelf: &Path, id: &str) -> Option<String> {
    let of = |path: &Path| {
        std::fs::metadata(path).ok().map(|meta| {
            let at = meta
                .modified()
                .ok()
                .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |at| at.as_nanos());
            format!("{}@{at}", meta.len())
        })
    };
    let folder = folder(shelf, id);
    match of(&folder.join(META)) {
        Some(meta) => Some(format!(
            "{meta};{}",
            of(&folder.join(TURNS)).unwrap_or_default()
        )),
        None => of(&file(shelf, id)).map(|file| format!("file:{file}")),
    }
}

/// The ids of the conversations kept in folder `shelf`, in their folders or files.
pub(super) fn ids(shelf: &Path) -> Result<Vec<String>> {
    let entries = match std::fs::read_dir(shelf) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", shelf.display())),
    };
    let mut ids = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let id = name.strip_suffix(".json").unwrap_or(name);
        if is_id(id) && is_kept(shelf, id) {
            ids.push(id.to_owned());
        }
    }
    ids.sort();
    ids.dedup();
    Ok(ids)
}
