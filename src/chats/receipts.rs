//! A conversation's receipts (#2064, part 3): for each ask, what the context engine gave its
//! responder (see [`super::context`]), one JSON line each in the append-only `receipts.jsonl`
//! of its folder (see [`super::folder`]). A receipt names its answer, its question, the
//! messages its context used and those it withheld, with why, by their ids; the tokens of each
//! part, and the budget. It holds no message's text: what the owner's page names them by is
//! derived when it is served (see [`shown`]).
//!
//! Keeping one appends its line and rewrites nothing; a last line a crash cut short while it was
//! written is dropped on read, and cut off before the next append, which reads back from the
//! end only as far as that line.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::context::{Budget, Left, Pack, Rung, Used};
use super::turn_log::estimate_tokens;
use crate::attachments::AttachedText;

pub mod shown;

/// The receipts' file, in a conversation's folder.
pub const RECEIPTS: &str = "receipts.jsonl";

/// What one ask's context held, by the messages' ids, never their text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    /// Its answer's id: the message that keeps its answer, or why none came.
    pub answer: String,
    /// Its question's id.
    pub question: String,
    /// The task it was asked as, under Tasks.
    pub task: u64,
    pub at_ms: u64,
    pub budget: Budget,
    pub tokens: Tokens,
    /// How far down the context-full ladder its context went.
    pub rung: Rung,
    /// What its context used, in its order: each part, by its messages' ids, with its tokens.
    pub used: Vec<Used>,
    /// What its context withheld, by the messages' ids, with why.
    pub withheld: Vec<Left>,
}

/// About how many tokens each part of an ask's prompt took.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    /// Its context: all of the prompt the context engine made but the question.
    pub context: u64,
    pub question: u64,
    /// The documents, topics and links attached to the question, beside its context.
    #[serde(default)]
    pub attachments: u64,
}

impl Receipt {
    /// The receipt of `pack`, the context of `question` asked with `attached` beside it; its
    /// answer, question, task and time are the caller's to set. It keeps their tokens, never
    /// their text.
    pub fn of(pack: &Pack, question: &str, attached: &[AttachedText]) -> Self {
        let attachments = if attached.is_empty() {
            0
        } else {
            estimate_tokens(&crate::attachments::with_prompt("", attached))
        };
        Self {
            answer: String::new(),
            question: String::new(),
            task: 0,
            at_ms: 0,
            budget: pack.budget,
            tokens: Tokens {
                context: pack.context,
                question: estimate_tokens(question.trim()),
                attachments,
            },
            rung: pack.rung,
            used: pack.used.clone(),
            withheld: pack.withheld.clone(),
        }
    }
}

/// How many of the first `len` bytes of `file` end with its last newline: what follows is a
/// last line torn while it was written. Reads back from the end only as far as that newline.
fn whole_lines(file: &mut File, len: u64) -> Result<u64> {
    let mut chunk = [0u8; 4096];
    let mut end = len;
    while end > 0 {
        let start = end.saturating_sub(chunk.len() as u64);
        let read = &mut chunk[..usize::try_from(end - start)?];
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(read)?;
        if let Some(at) = read.iter().rposition(|&b| b == b'\n') {
            return Ok(start + at as u64 + 1);
        }
        end = start;
    }
    Ok(0)
}

/// Appends `receipt`'s line to the receipts at `path`, making the file (owner-only) when there
/// is none. A torn last line is cut off first; nothing before it is written.
pub fn append(path: &Path, receipt: &Receipt) -> Result<()> {
    append_line(path, receipt)
}

/// Appends `value`'s line to the append-only JSON lines file at `path`, as [`append`] does.
pub(super) fn append_line<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let len = file.metadata()?.len();
    let kept =
        whole_lines(&mut file, len).with_context(|| format!("reading {}", path.display()))?;
    if kept < len {
        file.set_len(kept)
            .with_context(|| format!("cutting a torn line off {}", path.display()))?;
    }
    file.seek(SeekFrom::Start(kept))?;
    file.write_all(&line)
        .with_context(|| format!("writing {}", path.display()))?;
    file.sync_data()
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// Reads the receipts at `path`, oldest first (none when there is no file). A last line that
/// can't be read was torn while it was written: it is left out. Any other line that can't be
/// read is refused: the file was changed otherwise than by appending to it.
pub fn read(path: &Path) -> Result<Vec<Receipt>> {
    read_lines(path)
}

/// Reads the append-only JSON lines file at `path`, oldest first, as [`read`] does.
pub(super) fn read_lines<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Vec<T>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let mut receipts = Vec::new();
    let mut start = 0;
    while start < bytes.len() {
        let end = bytes[start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(bytes.len(), |at| start + at);
        let last = end + 1 >= bytes.len();
        match serde_json::from_slice(&bytes[start..end]) {
            Ok(receipt) => receipts.push(receipt),
            // Torn while it was written: dropped, and cut off before the next append.
            Err(_) if last => break,
            Err(e) => {
                return Err(e).with_context(|| {
                    format!(
                        "line {} of {} can't be read",
                        receipts.len() + 1,
                        path.display()
                    )
                });
            }
        }
        start = end + 1;
    }
    Ok(receipts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chats::context::{BudgetFrom, Part, Why};

    fn receipt(answer: &str) -> Receipt {
        Receipt {
            answer: answer.to_owned(),
            question: format!("{answer}-Q"),
            task: 7,
            at_ms: 1,
            budget: Budget {
                tokens: 20_000,
                window: Some(32_000),
                from: BudgetFrom::Window,
            },
            tokens: Tokens {
                context: 120,
                question: 4,
                attachments: 0,
            },
            rung: Rung::LeftOut,
            used: vec![Used {
                part: Part::Turn,
                ids: vec!["Q2".to_owned(), "A2".to_owned()],
                tokens: 60,
                cut: true,
            }],
            withheld: vec![
                Left {
                    part: Part::Turn,
                    ids: vec!["Q1".to_owned(), "A1".to_owned()],
                    why: Why::Labels {
                        labels: vec!["Confidential".to_owned()],
                    },
                },
                Left {
                    part: Part::Turn,
                    ids: vec!["Q0".to_owned(), "A0".to_owned()],
                    why: Why::FollowUpsOff,
                },
            ],
        }
    }

    /// #2064: each receipt is appended as a line of its own, leaving the bytes before it as
    /// they were, and reads back as it was kept, with what its context used and withheld and
    /// why.
    #[test]
    fn a_receipt_is_appended_as_its_own_line_and_reads_back_as_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(RECEIPTS);
        assert_eq!(read(&path).unwrap(), []);
        append(&path, &receipt("A")).unwrap();
        let before = std::fs::read(&path).unwrap();
        append(&path, &receipt("B")).unwrap();
        let after = std::fs::read(&path).unwrap();
        assert!(after.starts_with(&before), "the first line was rewritten");
        assert_eq!(after.iter().filter(|&&b| b == b'\n').count(), 2);
        assert_eq!(read(&path).unwrap(), [receipt("A"), receipt("B")]);
    }

    /// #2064: a last line a crash cut short is left out on read, and cut off before the next
    /// append, so the receipts after it read; a line that fails before the last is refused.
    #[test]
    fn a_torn_last_receipt_is_skipped_on_read_and_cut_off_before_the_next_append() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(RECEIPTS);
        append(&path, &receipt("A")).unwrap();
        let whole = std::fs::read(&path).unwrap();
        let line = serde_json::to_vec(&receipt("B")).unwrap();
        // Longer than one read back from the end, so the cut looks back more than once.
        let torn = [&whole[..], &line[..line.len() / 2], &[b'x'; 9_000][..]].concat();
        std::fs::write(&path, &torn).unwrap();
        assert_eq!(read(&path).unwrap(), [receipt("A")]);

        append(&path, &receipt("C")).unwrap();
        assert_eq!(read(&path).unwrap(), [receipt("A"), receipt("C")]);
        assert!(std::fs::read(&path).unwrap().starts_with(&whole));

        let broken = [&b"{not a receipt\n"[..], &std::fs::read(&path).unwrap()].concat();
        std::fs::write(&path, broken).unwrap();
        let error = format!("{:#}", read(&path).unwrap_err());
        assert!(error.contains("line 1 of"), "{error}");
    }
}
