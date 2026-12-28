//! What a resume preview reads and checks, counted beside its times (#4298): a time depends on
//! how lately the machine opened the files, a count doesn't. Each thread has its own counts, as a
//! preview does all its work on one, so other requests and tests running alongside don't change
//! them. Only the reads on the preview's path are counted (see `read_resume_preview` in
//! `src/ui/runs.rs`): not a folder's listing, a file's metadata or a file that isn't there.

use std::cell::Cell;
use std::path::Path;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    /// Files read whole, and their bytes.
    pub files: u64,
    pub bytes: u64,
    /// SHA-256 hashes made, and the bytes hashed.
    pub hashes: u64,
    pub hashed_bytes: u64,
    /// Signatures of evidence checked.
    pub signatures: u64,
    /// Pull request receipts read, whichever run they are of.
    pub receipts: u64,
    /// Steps and their executions in the run ledgers read.
    pub ledger_entries: u64,
}

thread_local! {
    static COUNTS: Cell<Counts> = Cell::default();
}

impl Counts {
    /// This thread's counts so far.
    pub fn now() -> Self {
        COUNTS.get()
    }

    /// What was counted after `earlier`.
    pub fn since(self, earlier: Self) -> Self {
        Self {
            files: self.files - earlier.files,
            bytes: self.bytes - earlier.bytes,
            hashes: self.hashes - earlier.hashes,
            hashed_bytes: self.hashed_bytes - earlier.hashed_bytes,
            signatures: self.signatures - earlier.signatures,
            receipts: self.receipts - earlier.receipts,
            ledger_entries: self.ledger_entries - earlier.ledger_entries,
        }
    }
}

impl std::fmt::Display for Counts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "files={} bytes={} hashes={} hashed_bytes={} signatures={} receipts={} \
             ledger_entries={}",
            self.files,
            self.bytes,
            self.hashes,
            self.hashed_bytes,
            self.signatures,
            self.receipts,
            self.ledger_entries
        )
    }
}

pub(crate) fn count(add: impl FnOnce(&mut Counts)) {
    let mut counts = COUNTS.get();
    add(&mut counts);
    COUNTS.set(counts);
}

pub(crate) fn count_file(bytes: usize) {
    count(|c| {
        c.files += 1;
        c.bytes += bytes as u64;
    });
}

/// Refuses what isn't a regular file before it is opened: a named pipe would block.
fn regular(path: &Path) -> std::io::Result<()> {
    if std::fs::metadata(path)?.is_file() {
        return Ok(());
    }
    Err(std::io::Error::other("not a regular file"))
}

/// [`std::fs::read`] of a regular file, counted.
pub(crate) fn read(path: &Path) -> std::io::Result<Vec<u8>> {
    regular(path)?;
    std::fs::read(path).inspect(|bytes| count_file(bytes.len()))
}

/// [`std::fs::read_to_string`] of a regular file, counted.
pub(crate) fn read_to_string(path: &Path) -> std::io::Result<String> {
    regular(path)?;
    std::fs::read_to_string(path).inspect(|text| count_file(text.len()))
}
