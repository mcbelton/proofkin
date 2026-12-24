//! A conversation's turn log (#2064): its messages, one line each, in the append-only
//! `turns.jsonl` of its folder (see [`super::folder`]). Each line is a message's JSON with the
//! SHA-256 of that JSON as its last field (`"sha256"`), so a line a crash cut short while it was
//! written is told apart: a last line whose checksum fails is dropped on read, and cut off before
//! the next append. Adding messages appends their lines, and rewrites nothing; only the owner
//! editing or deleting a message writes it whole again, atomically (see [`write_whole`]).
//!
//! Messages are named by ULIDs (see [`ulid`]): the time they were written, then 80 random bits.

use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::{Ended, Message, Role};
use crate::attachments::Told;
use crate::evidence::sha256_hex;
use crate::images::ImageRef;
use crate::store::write_atomic_private;
use crate::workiq::content::Source;

/// The turn log's file, in a conversation's folder.
pub const TURNS: &str = "turns.jsonl";

/// What comes before a line's checksum, after the rest of its JSON.
const SUM_HEAD: &[u8] = b",\"sha256\":\"";
/// How long a line's checksum is, with what comes before and after it.
const SUM_LEN: usize = SUM_HEAD.len() + 64 + 2;

/// Crockford's base 32, which ULIDs are written in.
const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// The ULID of `at_ms` (its first 48 bits) and `random` (its other 80).
pub fn ulid(at_ms: u64, random: [u8; 10]) -> String {
    let mut bytes = [0u8; 16];
    bytes[..6].copy_from_slice(&at_ms.to_be_bytes()[2..]);
    bytes[6..].copy_from_slice(&random);
    let value = u128::from_be_bytes(bytes);
    (0..26)
        .map(|at| char::from(CROCKFORD[((value >> (5 * (25 - at))) & 31) as usize]))
        .collect()
}

/// A new ULID for `at_ms`.
pub fn new_ulid(at_ms: u64) -> String {
    let mut random = [0u8; 10];
    random.copy_from_slice(&uuid::Uuid::new_v4().as_bytes()[..10]);
    ulid(at_ms, random)
}

/// Whether `id` is a ULID as [`ulid`] writes them: 26 characters of Crockford's base 32,
/// uppercase, the first at most `7`.
pub fn is_ulid(id: &str) -> bool {
    id.len() == 26 && id.as_bytes()[0] <= b'7' && id.bytes().all(|b| CROCKFORD.contains(&b))
}

/// The id a message kept before #2064 gets, the same at each read: a ULID of when it was
/// written and of its place in conversation `conversation`.
pub fn kept_id(conversation: &str, seq: u64, at_ms: u64) -> String {
    let hash = sha256_hex(format!("{conversation}\n{seq}").as_bytes());
    let mut random = [0u8; 10];
    for (at, byte) in random.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hash[at * 2..at * 2 + 2], 16).unwrap_or_default();
    }
    ulid(at_ms, random)
}

/// About how many tokens `text` takes: one for each 4 characters.
pub fn estimate_tokens(text: &str) -> u64 {
    (text.chars().count() as u64).div_ceil(4)
}

/// One line of the log, as it is written.
#[derive(Serialize, Deserialize)]
struct Line {
    id: String,
    seq: u64,
    role: Role,
    by: Option<String>,
    account: Option<String>,
    task: Option<u64>,
    at_ms: u64,
    text: String,
    labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    context_labels: Vec<String>,
    m365: bool,
    tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ended: Option<Ended>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sources: Vec<Source>,
    #[serde(default, skip_serializing_if = "is_zero")]
    withheld: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    images: Vec<ImageRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<Told>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    edited_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    deleted_ms: Option<u64>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl Line {
    fn of(m: &Message) -> Self {
        Self {
            id: m.id.clone(),
            seq: m.seq,
            role: m.role,
            by: m.by.clone(),
            account: m.account.clone(),
            task: m.task,
            at_ms: m.at_ms,
            text: m.text.clone(),
            labels: m.labels.clone(),
            context_labels: m.context_labels.clone(),
            m365: m.m365,
            tokens: m.tokens,
            ended: m.ended,
            model: m.model.clone(),
            sources: m.sources.clone(),
            withheld: m.withheld,
            images: m.images.clone(),
            attachments: m.attachments.clone(),
            edited_ms: m.edited_ms,
            deleted_ms: m.deleted_ms,
        }
    }

    fn into_message(self) -> Message {
        Message {
            id: self.id,
            seq: self.seq,
            role: self.role,
            by: self.by,
            account: self.account,
            task: self.task,
            at_ms: self.at_ms,
            text: self.text,
            labels: self.labels,
            context_labels: self.context_labels,
            m365: self.m365,
            tokens: self.tokens,
            ended: self.ended,
            model: self.model,
            sources: self.sources,
            withheld: self.withheld,
            images: self.images,
            attachments: self.attachments,
            edited_ms: self.edited_ms,
            deleted_ms: self.deleted_ms,
        }
    }
}

/// `message`'s line, its checksum last, ending with a newline.
fn line_of(message: &Message) -> Result<Vec<u8>> {
    let mut line = serde_json::to_vec(&Line::of(message))?;
    let sum = sha256_hex(&line);
    if line.pop() != Some(b'}') {
        bail!("a message's line isn't a JSON object");
    }
    line.extend_from_slice(SUM_HEAD);
    line.extend_from_slice(sum.as_bytes());
    line.extend_from_slice(b"\"}\n");
    Ok(line)
}

/// The message `line` (without its newline) holds, when its checksum holds.
fn parse(line: &[u8]) -> Result<Message> {
    let body = line
        .len()
        .checked_sub(SUM_LEN)
        .context("the line is too short to hold its checksum")?;
    let (body, sum) = line.split_at(body);
    let sum = sum
        .strip_prefix(SUM_HEAD)
        .and_then(|sum| sum.strip_suffix(b"\"}"))
        .context("the line has no checksum")?;
    let mut whole = body.to_vec();
    whole.push(b'}');
    if sha256_hex(&whole).as_bytes() != sum {
        bail!("the line's checksum fails");
    }
    let line: Line = serde_json::from_slice(&whole).context("parsing the line")?;
    Ok(line.into_message())
}

/// What a turn log holds: its messages, oldest first, and how many of its bytes hold them. What
/// follows those bytes (a last line torn by a crash) is cut off before the next append.
#[derive(Debug, Default)]
pub struct Log {
    pub messages: Vec<Message>,
    /// How many of its bytes hold its messages.
    pub kept: u64,
    /// Its last message's line lacks its newline.
    pub open: bool,
}

/// Reads the turn log at `path` (empty when there is none). A last line whose checksum fails was
/// torn while it was written: it is left out. Any other line that fails, or a message out of its
/// place, is refused: the log was changed otherwise than by appending to it.
pub fn read(path: &Path) -> Result<Log> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Log::default()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let mut log = Log::default();
    let mut start = 0;
    while start < bytes.len() {
        let end = bytes[start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(bytes.len(), |at| start + at);
        let last = end + 1 >= bytes.len();
        match parse(&bytes[start..end]) {
            Ok(message) => {
                let seq = log.messages.len() as u64;
                if message.seq != seq {
                    bail!(
                        "line {} of {} holds message {} where message {seq} belongs",
                        seq + 1,
                        path.display(),
                        message.seq,
                    );
                }
                log.messages.push(message);
                log.kept = (end + 1).min(bytes.len()) as u64;
                log.open = end == bytes.len();
            }
            // Torn while it was written: dropped, and cut off before the next append.
            Err(_) if last => break,
            Err(e) => {
                return Err(e).with_context(|| {
                    format!(
                        "line {} of {} can't be read",
                        log.messages.len() + 1,
                        path.display()
                    )
                });
            }
        }
        start = end + 1;
    }
    Ok(log)
}

/// Appends the lines of `messages` to the turn log at `path`, after the first `kept` bytes,
/// which hold its messages: what follows them (a torn line) is cut off first, and `open` says
/// their last line lacks its newline. Nothing before them is written. Returns how many bytes
/// then hold its messages.
pub fn append(path: &Path, kept: u64, open: bool, messages: &[Message]) -> Result<u64> {
    let mut bytes = Vec::new();
    if open {
        bytes.push(b'\n');
    }
    for message in messages {
        bytes.extend(line_of(message)?);
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let len = file.metadata()?.len();
    if len < kept {
        bail!(
            "{} is shorter than when it was read: it was changed otherwise than by appending to it",
            path.display()
        );
    }
    if len > kept {
        file.set_len(kept)
            .with_context(|| format!("cutting a torn line off {}", path.display()))?;
    }
    file.seek(SeekFrom::Start(kept))?;
    file.write_all(&bytes)
        .with_context(|| format!("writing {}", path.display()))?;
    file.sync_data()
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(kept + bytes.len() as u64)
}

/// Writes the turn log at `path` whole, atomically, with the lines of `messages`. Returns how
/// many bytes it holds.
pub fn write_whole(path: &Path, messages: &[Message]) -> Result<u64> {
    let mut bytes = Vec::new();
    for message in messages {
        bytes.extend(line_of(message)?);
    }
    write_atomic_private(path, &bytes)?;
    Ok(bytes.len() as u64)
}
