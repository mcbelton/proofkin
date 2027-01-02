//! Chat context is a peer lookup, not a task or a conversation message.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, ensure};
use iroh::EndpointId;
use iroh::endpoint::{RecvStream, SendStream};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;

use crate::evidence::sha256_hex;
use crate::shares::ShareStore;
use crate::trust::TrustStore;

const DIRECTORY: &str = "chat-context";
const MAX_TERMS: usize = 16;
const MAX_SHARES: usize = 16;
const MAX_ENTRIES: usize = 64;
const MAX_FILE: u64 = 32 * 1024;
const MAX_LINE: usize = 480;
pub(crate) const MAX_EXCERPTS: usize = 4;
pub(crate) const MAX_SOURCES: usize = 16;
pub(crate) const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_FRAME: usize = 16 * 1024;
pub(crate) type Roots = BTreeMap<String, PathBuf>;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Query {
    terms: BTreeSet<String>,
}

impl Query {
    pub(crate) fn new(question: &str) -> Option<Self> {
        let terms = query_words(question)
            .iter()
            .map(|word| sha256_hex(word.as_bytes()))
            .collect::<BTreeSet<_>>();
        (!terms.is_empty()).then_some(Self { terms })
    }

    pub(crate) fn valid(&self) -> bool {
        (1..=MAX_TERMS).contains(&self.terms.len())
            && self
                .terms
                .iter()
                .all(|term| term.len() == 64 && term.bytes().all(|byte| byte.is_ascii_hexdigit()))
    }

    fn score(&self, line: &str) -> usize {
        words(line)
            .map(|word| sha256_hex(word.as_bytes()))
            .filter(|term| self.terms.contains(term))
            .collect::<BTreeSet<_>>()
            .len()
    }
}

/// The words whose hashes go on the wire: the owner's first, then any room left for quotes.
pub(crate) fn query_words(question: &str) -> Vec<String> {
    let (question, _) = crate::redact::redact(question);
    let (typed, quote) = crate::chats::recall::question_parts(&question);
    let mut seen = BTreeSet::new();
    words(&typed)
        .chain(words(&quote))
        .filter(|word| seen.insert(word.clone()))
        .take(MAX_TERMS)
        .collect()
}

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    const COMMON: &[&str] = &[
        "about", "and", "are", "can", "could", "did", "does", "for", "from", "had", "has", "have",
        "how", "into", "our", "please", "should", "tell", "that", "the", "their", "them", "there",
        "these", "this", "was", "what", "when", "where", "which", "who", "why", "will", "with",
        "would", "you", "your",
    ];
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| (3..=72).contains(&word.len()))
        .map(str::to_lowercase)
        .filter(|word| !COMMON.contains(&word.as_str()))
}

pub(crate) fn authorized_roots(
    trust: &TrustStore,
    shares: &ShareStore,
    source: EndpointId,
    requester: EndpointId,
    responder: Option<EndpointId>,
) -> Roots {
    let Some(requester) = trust.get(&requester).filter(|peer| peer.can_delegate) else {
        return Roots::new();
    };
    let recipient = match responder.filter(|id| *id != source && *id != requester.id) {
        Some(id) => match trust.get(&id).filter(|peer| peer.can_delegate) {
            Some(peer) => Some(peer),
            None => return Roots::new(),
        },
        None => None,
    };
    shares
        .shares
        .iter()
        .filter(|share| {
            share.name.len() <= 100 && crate::profile::validate_name(&share.name).is_ok()
        })
        .filter(|share| {
            requester.shares.contains(&share.name)
                && recipient.is_none_or(|peer| peer.shares.contains(&share.name))
        })
        .map(|share| (share.name.clone(), share.path.clone()))
        .collect()
}

/// The peer id is attached by the requester from the authenticated connection.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Hit {
    pub(crate) share: String,
    pub(crate) file: String,
    pub(crate) line: usize,
    pub(crate) text: String,
}

impl Hit {
    pub(crate) fn score(&self, query: &Query) -> usize {
        if self.line == 0
            || self.share.len() > 100
            || crate::profile::validate_name(&self.share).is_err()
            || !self
                .file
                .strip_prefix(DIRECTORY)
                .and_then(|path| path.strip_prefix('/'))
                .is_some_and(file_name)
            || !valid_line(&self.text)
            || crate::redact::redact(&self.text).1 != 0
        {
            return 0;
        }
        query.score(&self.text)
    }
}

fn valid_line(line: &str) -> bool {
    !line.is_empty()
        && line.chars().take(MAX_LINE + 1).count() <= MAX_LINE
        && !line.chars().any(|ch| ch.is_control() && ch != '\t')
}

fn file_name(name: &str) -> bool {
    name.len() <= 100
        && name.starts_with(|ch: char| ch.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_. ".contains(&byte))
        && Path::new(name)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("txt") || ext.eq_ignore_ascii_case("md"))
        && crate::redact::redact(name).1 == 0
}

/// Whether it is neither a link nor, on Windows, any other reparse point, such as a junction.
pub(crate) fn plain(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & REPARSE_POINT != 0 {
            return false;
        }
    }
    !meta.file_type().is_symlink()
}

/// Opens `path` to read it, or the link itself where it is one.
pub(crate) fn open_unfollowed(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A replaced file can't turn into a symlink or block on a FIFO.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(OPEN_REPARSE_POINT);
    }
    options.open(path)
}

fn open_note(path: &Path) -> Option<File> {
    let file = open_unfollowed(path).ok()?;
    file.metadata()
        .is_ok_and(|meta| plain(&meta) && meta.is_file() && meta.len() <= MAX_FILE)
        .then_some(file)
}

#[cfg(unix)]
fn note_id(file: &File) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata().ok()?;
    (meta.nlink() == 1).then_some((meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn note_id(file: &File) -> Option<(u64, u64)> {
    use std::os::windows::io::{AsRawHandle, RawHandle};

    #[repr(C)]
    #[derive(Default)]
    struct FileInfo {
        attributes: u32,
        times: [u32; 6],
        volume: u32,
        size: [u32; 2],
        links: u32,
        index_high: u32,
        index_low: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(file: RawHandle, info: *mut FileInfo) -> i32;
    }
    let mut info = FileInfo::default();
    // SAFETY: File owns the live handle and FileInfo has the BY_HANDLE_FILE_INFORMATION layout.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } != 0;
    (ok && info.links == 1).then_some((
        u64::from(info.volume),
        (u64::from(info.index_high) << 32) | u64::from(info.index_low),
    ))
}

fn read_note(path: &Path) -> Option<String> {
    if !path
        .symlink_metadata()
        .is_ok_and(|meta| plain(&meta) && meta.is_file())
        || path.canonicalize().ok()? != path
    {
        return None;
    }
    let file = open_note(path)?;
    let id = note_id(&file)?;
    let mut text = String::new();
    (&file).take(MAX_FILE + 1).read_to_string(&mut text).ok()?;
    if text.len() as u64 > MAX_FILE
        || path.canonicalize().ok()? != path
        || note_id(&open_note(path)?) != Some(id)
        || crate::knowledge::parse_mark(&text).is_some()
        || crate::redact::redact(&text).1 != 0
    {
        return None;
    }
    Some(text)
}

pub(crate) fn publication_dir(path: &Path) -> Option<PathBuf> {
    if !path
        .symlink_metadata()
        .is_ok_and(|meta| plain(&meta) && meta.is_dir())
    {
        return None;
    }
    let dir = path.canonicalize().ok()?.join(DIRECTORY);
    (dir.symlink_metadata()
        .is_ok_and(|meta| plain(&meta) && meta.is_dir())
        && dir.canonicalize().is_ok_and(|real| real == dir))
    .then_some(dir)
}

pub(crate) fn search(roots: &Roots, query: &Query) -> Vec<Hit> {
    let mut hits = Vec::new();
    let mut remaining = MAX_ENTRIES;
    for (share, path) in roots.iter().take(MAX_SHARES) {
        if remaining == 0 {
            break;
        }
        let Some(dir) = publication_dir(path) else {
            continue;
        };
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.take(remaining) {
            remaining -= 1;
            let Ok(entry) = entry else { continue };
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|name| file_name(name)) else {
                continue;
            };
            let Some(note) = read_note(&entry.path()) else {
                continue;
            };
            for (index, line) in note.lines().map(str::trim).enumerate() {
                if !valid_line(line) {
                    continue;
                }
                let score = query.score(line);
                if score > 0 {
                    hits.push((
                        score,
                        Hit {
                            share: share.clone(),
                            file: format!("{DIRECTORY}/{name}"),
                            line: index + 1,
                            text: line.to_owned(),
                        },
                    ));
                }
            }
        }
    }
    hits.sort_unstable_by(|(left, first), (right, second)| {
        right.cmp(left).then_with(|| {
            (&first.share, &first.file, first.line).cmp(&(&second.share, &second.file, second.line))
        })
    });
    hits.into_iter()
        .take(MAX_EXCERPTS)
        .map(|(_, hit)| hit)
        .collect()
}

pub(crate) async fn read_frame<Value: DeserializeOwned>(recv: &mut RecvStream) -> Result<Value> {
    let len = AsyncReadExt::read_u32(recv).await? as usize;
    ensure!((1..=MAX_FRAME).contains(&len), "invalid context frame size");
    let mut bytes = vec![0; len];
    AsyncReadExt::read_exact(recv, &mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub(crate) fn frame(value: &impl Serialize) -> Result<Vec<u8>> {
    let payload = serde_json::to_vec(value)?;
    ensure!(payload.len() <= MAX_FRAME, "context frame is too large");
    let mut bytes = (payload.len() as u32).to_be_bytes().to_vec();
    bytes.extend(payload);
    Ok(bytes)
}

pub(crate) async fn send_frame(send: &mut SendStream, value: &impl Serialize) -> Result<()> {
    send.write_all(&frame(value)?).await?;
    Ok(())
}
