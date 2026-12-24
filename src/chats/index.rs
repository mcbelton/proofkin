//! The profile's search index of its chat conversations, `chats/index.db` (#2066, phase 4 of
//! #2062): one SQLite FTS5 table, ranked by bm25, over the conversations at hand and archived,
//! each message cut in chunks of about [`CHUNK_TOKENS`] tokens (counted as the pack counts
//! them, [`estimate_tokens`]) that overlap by about [`OVERLAP_TOKENS`]. Each row keeps its
//! conversation's id, its message's id and place, its turn's number (see [`turns`]), its chunk's
//! number and text, and what audience projection needs to decide who may see it (its turn's
//! [`Audience`], as [`Conversation::seen_by`] decides), so a search needn't read the turn logs.
//!
//! The turn logs stay the source; the index only follows them:
//!
//! - Each save of a conversation updates it ([`saved`]): its new messages' chunks are added,
//!   with the turns they complete; when the owner edited or deleted a message, its rows are
//!   made anew, so a deleted message's rows go and an edited one's are its new text's. Deleting
//!   a conversation (by the owner or the retention), and purging it, delete its rows. An
//!   update that fails is logged and never fails the save.
//! - Each conversation's row keeps the stamp of its files ([`folder::stamp`]) as they were
//!   indexed. The Conversations list's search first catches up ([`Index::sync`]): it indexes
//!   anew each conversation whose files changed since, reading only those, and forgets those no
//!   longer kept. Recall catches up the same way with its own conversation alone.
//! - The index is made anew from the turn logs when `index.db` is missing, won't open, fails
//!   its integrity check (once per process), says it is corrupt, or has another schema
//!   version than [`SCHEMA`].
//!
//! Secure delete is on in SQLite and in FTS5, so text removed from the index doesn't stay in
//! its file. Recall reads it for a question's excerpts ([`Index::recall`], see
//! [`super::recall`]): bm25 over the conversation's own chunks, fused by Reciprocal Rank Fusion
//! with the nearest by their embeddings when the owner named a local embedding model (see
//! [`super::embed`]). Their vectors are kept beside their chunks, deleted with them, and
//! computed after the save that added them, on a thread of their own ([`Index::embed_pending`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, TransactionBehavior, params};

use super::context::labels_of;
use super::embed::{self, Embedder};
use super::turn_log::estimate_tokens;
use super::{Conversation, Found, FoundMessage, Message, Role, Summary, folder};
use crate::develop::snippet;

/// The index's file, in the profile's `chats` folder.
pub const INDEX: &str = "index.db";
/// The version of the index's tables: an index with another is made anew.
pub const SCHEMA: i64 = 2;
/// About how many tokens a chunk takes, at most.
pub const CHUNK_TOKENS: u64 = 400;
/// About how many tokens of a chunk's end the next one starts with.
pub const OVERLAP_TOKENS: u64 = 50;
/// The most terms a recall query searches for: the first ones.
pub const MAX_TERMS: usize = 48;
/// Words too common to search for: recall leaves them out of its query.
pub const STOPWORDS: [&str; 58] = [
    "a", "about", "an", "and", "any", "are", "as", "at", "be", "but", "by", "can", "could", "did",
    "do", "does", "for", "from", "had", "has", "have", "how", "i", "if", "in", "into", "is", "it",
    "its", "me", "my", "no", "not", "of", "on", "or", "our", "so", "that", "the", "them", "then",
    "these", "they", "this", "those", "to", "us", "was", "we", "what", "when", "which", "who",
    "will", "with", "would", "you",
];
/// How many characters [`estimate_tokens`] counts as one token.
const CHARS_PER_TOKEN: u64 = 4;
/// How long a write waits for another to end.
const BUSY: Duration = Duration::from_secs(3);
/// bm25's parameters, as FTS5's own: how fast a term's count stops adding, and how much a
/// chunk's length counts.
const BM25_K1: f64 = 1.2;
const BM25_B: f64 = 0.75;
/// A quote-only term's share of the last turn's per-term weight, not an absolute weight.
const QUOTE_WEIGHT: f64 = 0.9;
/// Reciprocal Rank Fusion's constant: a hit ranked `r` in a ranking adds `1 / (RRF_K + r)`.
const RRF_K: f64 = 60.0;
/// How many chunks' vectors are computed in one call of the embedding model.
const EMBED_BATCH: usize = 32;

/// The indexes this process checked the integrity of, by their paths.
static CHECKED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
/// The indexes whose vectors a thread is computing, by their paths: whether a save asked for
/// more while it ran.
static EMBEDDING: Mutex<Vec<(PathBuf, bool)>> = Mutex::new(Vec::new());

const TABLES: &str = "
CREATE TABLE meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL);
CREATE TABLE conversations (
    id TEXT PRIMARY KEY,
    summary TEXT NOT NULL,
    stamp TEXT NOT NULL,
    logged INTEGER NOT NULL,
    edits TEXT NOT NULL
);
CREATE TABLE placed (
    row INTEGER PRIMARY KEY,
    conversation TEXT NOT NULL,
    turn INTEGER NOT NULL,
    words INTEGER NOT NULL
);
CREATE INDEX placed_by_turn ON placed (conversation, turn);
CREATE TABLE vectors (
    row INTEGER PRIMARY KEY,
    model TEXT NOT NULL,
    vector BLOB NOT NULL
);
CREATE VIRTUAL TABLE chunks USING fts5 (
    text,
    conversation,
    message UNINDEXED,
    seq UNINDEXED,
    turn UNINDEXED,
    chunk UNINDEXED,
    role UNINDEXED,
    author UNINDEXED,
    responder UNINDEXED,
    account UNINDEXED,
    labels UNINDEXED,
    m365 UNINDEXED,
    answered UNINDEXED,
    at_ms UNINDEXED,
    tokenize = 'unicode61 remove_diacritics 0'
);
INSERT INTO chunks (chunks, rank) VALUES ('secure-delete', 1);
";

/// How a search's terms match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Terms {
    /// Chunks with any of them, as words: the best first.
    Any,
    /// Only chunks with every one of them, each as the start of a word, as the Conversations
    /// list's search finds them.
    Every,
}

/// What a read of the index catches up with first (see [`Index::sync`]); every conversation
/// when it was made anew.
#[derive(Debug, Clone, Copy)]
enum Behind<'a> {
    /// Nothing more.
    Nothing,
    /// Every conversation at hand or archived.
    All,
    /// Conversation `id` alone.
    One(&'a str),
}

/// Who may see a message, as its turn decides (see [`Conversation::seen_by`]): the turn's
/// question with the answer it got, or a private message alone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Audience {
    /// The responder that answered the turn.
    pub responder: Option<String>,
    /// The Work IQ account it answered for (see [`super::account_key`]).
    pub account: Option<String>,
    /// The sensitivity labels of the turn's question and answer, sorted:
    /// [`crate::workiq::content::UNKNOWN`] for Microsoft 365 content without label
    /// information.
    pub labels: Vec<String>,
    /// The turn holds Microsoft 365 content.
    pub m365: bool,
    /// The turn is a question with the answer it got, neither deleted: one a responder may be
    /// given. Not a private message, a question not answered yet, nor one that got only word
    /// of why no answer came.
    pub answered: bool,
}

/// A chunk a search found.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub conversation: String,
    /// Its message's id.
    pub message: String,
    /// Its message's place in its conversation.
    pub seq: u64,
    /// Its turn's number in its conversation (see [`turns`]).
    pub turn: u64,
    /// Its number among its message's chunks, from 0.
    pub chunk: u64,
    pub text: String,
    pub role: Role,
    /// Who wrote its message: the responder of an answer, the peer of a private message.
    pub by: Option<String>,
    pub at_ms: u64,
    pub audience: Audience,
    /// How well it matches: by bm25, or, for recall with embeddings, by their fusion (see
    /// [`Index::recall`]). The higher, the better.
    pub score: f64,
}

/// The search index of the conversations kept in a profile's `chats` folder.
#[derive(Clone)]
pub struct Index {
    /// The `chats` folder: the conversations at hand are in it, the archived ones in its
    /// `archive` folder (see [`crate::shelves`]).
    dir: PathBuf,
    path: PathBuf,
    /// The embedding model recall fuses with bm25; none: bm25 alone.
    embedder: Option<Arc<dyn Embedder>>,
}

impl Index {
    /// The index of the conversations in `dir`, a profile's `chats` folder, with the local
    /// embedding model the owner's settings name there, if any (see [`super::embed`]).
    pub fn in_dir(dir: &Path) -> Self {
        let embedder = match super::settings_in(dir) {
            Ok(settings) => settings
                .embedding_model
                .map(|local| Arc::new(embed::Http::of(local)) as Arc<dyn Embedder>),
            Err(e) => {
                eprintln!("recall reads bm25 alone: the chat settings can't be read: {e:#}");
                None
            }
        };
        Self {
            dir: dir.to_owned(),
            path: dir.join(INDEX),
            embedder,
        }
    }

    /// It, with `embedder` as its embedding model (none: bm25 alone).
    pub fn with_embedder(self, embedder: Option<Arc<dyn Embedder>>) -> Self {
        Self { embedder, ..self }
    }

    /// Its file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Catches up with the turn logs: indexes anew each conversation at hand or archived whose
    /// files changed since it was indexed, and forgets those no longer kept. Makes the index
    /// anew first when it must be (missing, corrupt, or of another schema). Nothing while
    /// there is no `chats` folder.
    pub fn sync(&self) -> Result<()> {
        if !self.dir.is_dir() {
            return Ok(());
        }
        self.with_ready(Behind::All, |_| Ok(()))
    }

    /// The best `limit` chunks for `text`, by bm25, the best first. Each of its terms (split on
    /// whitespace) is quoted, so FTS5's syntax in it is read as words. Made anew from the turn
    /// logs first when it must be; it doesn't otherwise catch up (see [`Index::sync`]).
    pub fn search(&self, text: &str, terms: Terms, limit: usize) -> Result<Vec<Hit>> {
        let Some(query) = query_of(text, terms) else {
            return Ok(Vec::new());
        };
        if !self.dir.is_dir() {
            return Ok(Vec::new());
        }
        self.with_ready(Behind::Nothing, |conn| hits(conn, &query, limit))
    }

    /// The best `limit` chunks of conversation `conversation` for `terms`, the best first: what
    /// recall reads (see [`super::recall`]). Their ranking is bm25's over that conversation's
    /// chunks, for `terms`' words (see [`recall_terms`]), the first `own` of them (the
    /// question's own) weighing more than the others (see [`ranked`]); with an embedding model,
    /// fused by Reciprocal Rank Fusion with the ranking of the chunks whose vectors are nearest
    /// `meaning`'s. As [`Index::search`], it is made anew from the turn logs first when it must
    /// be; it then catches up with that conversation alone, when its files changed since it was
    /// indexed, as after an update that failed. When the model fails, the log says why and
    /// bm25's ranking goes alone.
    pub fn recall(
        &self,
        conversation: &str,
        terms: &str,
        own: usize,
        meaning: &str,
        limit: usize,
    ) -> Result<Vec<Hit>> {
        self.recall_with_quotes(conversation, terms, own, 0, meaning, limit)
    }

    /// As [`Self::recall`], with `quote_terms` trailing words found only in quoted lines.
    pub(super) fn recall_with_quotes(
        &self,
        conversation: &str,
        terms: &str,
        own: usize,
        quote_terms: usize,
        meaning: &str,
        limit: usize,
    ) -> Result<Vec<Hit>> {
        if !self.dir.is_dir() {
            return Ok(Vec::new());
        }
        let terms = recall_terms(terms);
        let asked = self.embedder.as_ref().and_then(|embedder| {
            let meaning = meaning.trim();
            if meaning.is_empty() {
                return None;
            }
            match embedder.embed(&[meaning]) {
                Ok(mut vectors) => vectors
                    .pop()
                    .map(|vector| (embedder.model(), embed::normalized(vector))),
                Err(e) => {
                    eprintln!("recall reads bm25 alone: the embedding model failed: {e:#}");
                    None
                }
            }
        });
        if terms.is_empty() && asked.is_none() {
            return Ok(Vec::new());
        }
        self.with_ready(Behind::One(conversation), |conn| {
            let lexical = ranked(conn, conversation, &terms, own, quote_terms, limit)?;
            let Some((model, asked)) = &asked else {
                return Ok(lexical);
            };
            let semantic = nearest(conn, conversation, model, asked, limit)?;
            Ok(fused(vec![lexical, semantic], limit))
        })
    }

    /// The conversations at hand and archived whose title or messages have every word of
    /// `query`, each as the start of a word, whatever its case, the latest active first: the
    /// Conversations list's search. It catches up first (see [`Index::sync`]), then reads only
    /// the index.
    pub fn found(&self, query: &str) -> Result<Vec<Found>> {
        if !self.dir.is_dir() {
            return Ok(Vec::new());
        }
        self.with_ready(Behind::All, |conn| found(conn, query))
    }

    /// Runs `run` on the index, made anew first when it must be, after catching up with every
    /// conversation when it was made anew, else with those `behind` names. When the index says
    /// it is corrupt, it is made anew and `run` runs once more.
    fn with_ready<V>(
        &self,
        behind: Behind<'_>,
        run: impl Fn(&Connection) -> Result<V>,
    ) -> Result<V> {
        let mut again = true;
        loop {
            let ran = (|| {
                let (mut conn, made) = self.ready()?;
                match behind {
                    _ if made => self.catch_up(&mut conn)?,
                    Behind::All => self.catch_up(&mut conn)?,
                    Behind::One(id) => self.catch_up_one(&mut conn, id)?,
                    Behind::Nothing => {}
                }
                run(&conn)
            })();
            match ran {
                Err(e) if again && is_corrupt(&e) => {
                    eprintln!(
                        "{} is corrupt, so it is made anew from the turn logs: {e:#}",
                        self.path.display()
                    );
                    let _checked = CHECKED.lock().unwrap_or_else(PoisonError::into_inner);
                    self.remove_files()?;
                    again = false;
                }
                ran => return ran,
            }
        }
    }

    /// The index, open; and whether it was made anew, empty, as it is when it was missing,
    /// corrupt or of another schema. Its integrity is checked the first time this process
    /// opens it.
    fn ready(&self) -> Result<(Connection, bool)> {
        let mut checked = CHECKED.lock().unwrap_or_else(PoisonError::into_inner);
        if self.path.exists() {
            let check = !checked.contains(&self.path);
            match self.open_existing(check) {
                Ok(Some(conn)) => {
                    if check {
                        checked.push(self.path.clone());
                    }
                    return Ok((conn, false));
                }
                Ok(None) => {}
                Err(e) if is_corrupt(&e) => {
                    eprintln!(
                        "{} is corrupt, so it is made anew from the turn logs: {e:#}",
                        self.path.display()
                    );
                    self.remove_files()?;
                }
                Err(e) => return Err(e),
            }
        }
        let mut conn = self.connect(true)?;
        make_tables(&mut conn)?;
        if !checked.contains(&self.path) {
            checked.push(self.path.clone());
        }
        Ok((conn, true))
    }

    /// The index as it is, checking its integrity first when `check`; none when it has
    /// another schema.
    fn open_existing(&self, check: bool) -> Result<Option<Connection>> {
        let conn = self.connect(false)?;
        if check {
            let verdict: String =
                conn.query_row("PRAGMA integrity_check(1)", [], |row| row.get(0))?;
            if verdict != "ok" {
                return Err(Corrupt(verdict).into());
            }
        }
        Ok((schema_of(&conn)? == Some(SCHEMA)).then_some(conn))
    }

    /// The index when it is there with this schema, for a save to update; none otherwise: the
    /// next search makes it.
    fn existing(&self) -> Result<Option<Connection>> {
        if !self.path.exists() {
            return Ok(None);
        }
        let conn = self.connect(false)?;
        Ok((schema_of(&conn)? == Some(SCHEMA)).then_some(conn))
    }

    /// A connection to the index's file, made first when `create`, with secure delete on.
    fn connect(&self, create: bool) -> Result<Connection> {
        let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        if create {
            flags |= OpenFlags::SQLITE_OPEN_CREATE;
        }
        let conn = Connection::open_with_flags(&self.path, flags)
            .with_context(|| format!("opening {}", self.path.display()))?;
        #[cfg(unix)]
        if create {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600))
                .with_context(|| format!("making {} owner-only", self.path.display()))?;
        }
        conn.busy_timeout(BUSY)?;
        conn.query_row("PRAGMA secure_delete = 1", [], |_| Ok(()))?;
        Ok(conn)
    }

    /// Removes the index's file, and its journal.
    fn remove_files(&self) -> Result<()> {
        for suffix in ["", "-journal", "-wal", "-shm"] {
            let mut path = self.path.clone().into_os_string();
            path.push(suffix);
            let path = PathBuf::from(path);
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(e).with_context(|| format!("deleting {}", path.display()));
                }
            }
        }
        Ok(())
    }

    /// Indexes anew each conversation at hand or archived whose files changed since it was
    /// indexed (see [`folder::stamp`]), reading only those, and forgets the others.
    fn catch_up(&self, conn: &mut Connection) -> Result<()> {
        let mut kept = Vec::new();
        let mut seen = HashSet::new();
        for shelf in [self.dir.clone(), self.dir.join("archive")] {
            for id in folder::ids(&shelf)? {
                if seen.insert(id.clone()) {
                    kept.push((id, shelf.clone()));
                }
            }
        }
        let indexed: HashMap<String, String> = {
            let mut stmt = conn.prepare("SELECT id, stamp FROM conversations")?;
            stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut gone: Vec<&str> = indexed
            .keys()
            .filter(|id| !seen.contains(*id))
            .map(String::as_str)
            .collect();
        let mut wrote = false;
        for (id, shelf) in &kept {
            let Some(stamp) = folder::stamp(shelf, id) else {
                continue;
            };
            if indexed.get(id) == Some(&stamp) {
                continue;
            }
            match folder::load(shelf, id) {
                Ok(Some(conversation)) => {
                    write(conn, &conversation, true, &stamp)?;
                    wrote = true;
                }
                Ok(None) => {}
                Err(e) => {
                    eprintln!(
                        "conversation {id} can't be read, so the chats' search index leaves it \
                         out: {e:#}"
                    );
                    gone.push(id);
                }
            }
        }
        if !gone.is_empty() {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for id in gone {
                remove(&tx, id)?;
            }
            tx.commit()?;
        }
        if wrote {
            self.embed_later();
        }
        Ok(())
    }

    /// Indexes conversation `id` anew, at hand or archived, when its files changed since it
    /// was indexed (see [`folder::stamp`]), reading only it; nothing when it isn't kept.
    fn catch_up_one(&self, conn: &mut Connection, id: &str) -> Result<()> {
        let indexed: Option<String> = conn
            .query_row(
                "SELECT stamp FROM conversations WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        for shelf in [self.dir.clone(), self.dir.join("archive")] {
            let Some(stamp) = folder::stamp(&shelf, id) else {
                continue;
            };
            if indexed.as_ref() == Some(&stamp) {
                return Ok(());
            }
            if let Some(conversation) = folder::load(&shelf, id)? {
                write(conn, &conversation, false, &stamp)?;
                self.embed_later();
            }
            return Ok(());
        }
        Ok(())
    }

    /// Updates the index, when it is there, after `conversation` was saved on folder `shelf`:
    /// all its rows anew when `whole` (a message already kept was edited or deleted), else
    /// those of the turns its messages not indexed yet are in. The vectors of its new chunks
    /// are computed later, on a thread of their own.
    fn keep(&self, shelf: &Path, conversation: &Conversation, whole: bool) -> Result<()> {
        let Some(mut conn) = self.existing()? else {
            return Ok(());
        };
        let stamp = folder::stamp(shelf, &conversation.id).unwrap_or_default();
        write(&mut conn, conversation, whole, &stamp)?;
        drop(conn);
        self.embed_later();
        Ok(())
    }

    /// Removes conversation `id`'s rows from the index, when it is there.
    fn forget(&self, id: &str) -> Result<()> {
        let Some(mut conn) = self.existing()? else {
            return Ok(());
        };
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        remove(&tx, id)?;
        tx.commit()?;
        Ok(())
    }

    /// Computes, on a thread of its own, the vectors of the chunks that have none of the
    /// embedding model's (see [`Index::embed_pending`]); nothing without a model. While a thread
    /// computes this index's, it is asked to look again once it is done instead.
    fn embed_later(&self) {
        if self.embedder.is_none() {
            return;
        }
        {
            let mut embedding = EMBEDDING.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(running) = embedding.iter_mut().find(|(path, _)| *path == self.path) {
                running.1 = true;
                return;
            }
            embedding.push((self.path.clone(), false));
        }
        let index = self.clone();
        let spawned = std::thread::Builder::new()
            .name("chat-embeddings".to_owned())
            .spawn(move || {
                loop {
                    if let Err(e) = index.embed_pending() {
                        eprintln!(
                            "some chunks of the chats' search index have no vectors yet, so \
                             recall reads bm25 alone for them; the next save tries again: {e:#}"
                        );
                    }
                    let mut embedding = EMBEDDING.lock().unwrap_or_else(PoisonError::into_inner);
                    match embedding.iter().position(|(path, _)| *path == index.path) {
                        Some(at) if embedding[at].1 => embedding[at].1 = false,
                        Some(at) => {
                            embedding.remove(at);
                            break;
                        }
                        None => break,
                    }
                }
            });
        if let Err(e) = spawned {
            eprintln!("the chats' search index's vectors can't be computed now: {e}");
            EMBEDDING
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .retain(|(path, _)| *path != self.path);
        }
    }

    /// Computes the vectors of the chunks that have none of the embedding model's, the latest
    /// first, [`EMBED_BATCH`] in each call of the model, made outside any transaction; drops
    /// those of another model first. A chunk deleted or changed meanwhile gets none: the
    /// vectors are deleted with their chunks, and made anew with them. Returns how many it
    /// computed; none without a model or an index.
    pub fn embed_pending(&self) -> Result<usize> {
        let Some(embedder) = &self.embedder else {
            return Ok(0);
        };
        let Some(mut conn) = self.existing()? else {
            return Ok(0);
        };
        let model = embedder.model();
        conn.execute("DELETE FROM vectors WHERE model <> ?1", [model])?;
        let mut done = 0;
        loop {
            let pending: i64 = conn.query_row(
                "SELECT (SELECT count(*) FROM placed) - (SELECT count(*) FROM vectors)",
                [],
                |row| row.get(0),
            )?;
            let batch = usize::try_from(pending).unwrap_or(0).min(EMBED_BATCH);
            if batch == 0 {
                return Ok(done);
            }
            let rows: Vec<(i64, String)> = {
                let mut stmt = conn.prepare(
                    "SELECT p.row, c.text FROM placed p JOIN chunks c ON c.rowid = p.row \
                     WHERE NOT EXISTS (SELECT 1 FROM vectors v WHERE v.row = p.row) \
                     ORDER BY p.row DESC LIMIT ?1",
                )?;
                stmt.query_map([int(batch as u64)], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()?
            };
            if rows.is_empty() {
                return Ok(done);
            }
            let texts: Vec<&str> = rows.iter().map(|(_, text)| text.as_str()).collect();
            let vectors = embedder.embed(&texts)?;
            anyhow::ensure!(
                vectors.len() == rows.len(),
                "the embedding model gave {} vectors for {} chunks",
                vectors.len(),
                rows.len()
            );
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut kept = 0;
            {
                let mut insert = tx.prepare(
                    "INSERT OR REPLACE INTO vectors (row, model, vector) SELECT ?1, ?2, ?3 \
                     WHERE EXISTS (SELECT 1 FROM chunks WHERE rowid = ?1 AND text = ?4)",
                )?;
                for ((row, text), vector) in rows.iter().zip(vectors) {
                    let bytes = embed::to_bytes(&embed::normalized(vector));
                    kept += insert.execute(params![row, model, bytes, text])?;
                }
            }
            tx.commit()?;
            if kept == 0 {
                return Ok(done);
            }
            done += kept;
        }
    }

    /// Indexes each of `conversations` anew, all in one transaction, making the index first
    /// when it must be: a large index made quickly, for tests.
    #[cfg(test)]
    pub(super) fn index_all(
        &self,
        conversations: impl IntoIterator<Item = Conversation>,
    ) -> Result<()> {
        let (mut conn, _) = self.ready()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for conversation in conversations {
            write_in(&tx, &conversation, true, "")?;
        }
        tx.commit()?;
        Ok(())
    }
}

/// The index says it is corrupt: it fails its integrity check, saying why.
#[derive(Debug)]
struct Corrupt(String);

impl std::fmt::Display for Corrupt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "its integrity check fails: {}", self.0)
    }
}

impl std::error::Error for Corrupt {}

/// Whether `e` says the index's file is corrupt, or isn't a database.
fn is_corrupt(e: &anyhow::Error) -> bool {
    e.chain().any(|cause| {
        cause.is::<Corrupt>()
            || matches!(
                cause.downcast_ref::<rusqlite::Error>(),
                Some(rusqlite::Error::SqliteFailure(failure, _))
                    if matches!(failure.code, ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
            )
    })
}

/// The version of the index's tables; none when it has none.
fn schema_of(conn: &Connection) -> Result<Option<i64>> {
    let has_meta: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta')",
        [],
        |row| row.get(0),
    )?;
    if !has_meta {
        return Ok(None);
    }
    Ok(conn
        .query_row("SELECT value FROM meta WHERE key = 'schema'", [], |row| {
            row.get(0)
        })
        .optional()?)
}

/// Makes the index's tables, empty, dropping any it had of another schema; nothing when
/// another connection made them first.
fn make_tables(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if schema_of(&tx)? == Some(SCHEMA) {
        return Ok(());
    }
    let names = |sql: &str| -> Result<Vec<String>> {
        let mut stmt = tx.prepare(sql)?;
        let names = stmt
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(names)
    };
    // Virtual tables first: dropping one drops its own tables.
    let virtual_tables = names(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND sql LIKE 'CREATE VIRTUAL TABLE%'",
    )?;
    for name in virtual_tables {
        tx.execute_batch(&format!("DROP TABLE IF EXISTS {}", quoted(&name)))?;
    }
    let tables =
        names("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")?;
    for name in tables {
        tx.execute_batch(&format!("DROP TABLE IF EXISTS {}", quoted(&name)))?;
    }
    tx.execute_batch(TABLES)?;
    tx.execute(
        "INSERT INTO meta (key, value) VALUES ('schema', ?1)",
        [SCHEMA],
    )?;
    tx.commit()?;
    Ok(())
}

/// `text` in double quotes, as an SQL name or an FTS5 string: its double quotes doubled.
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

fn int(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::Owner => "owner",
        Role::Answer => "answer",
        Role::Peer => "peer",
    }
}

fn role_of(name: &str) -> Role {
    match name {
        "answer" => Role::Answer,
        "peer" => Role::Peer,
        _ => Role::Owner,
    }
}

/// What tells that a message of `conversation` already kept was edited or deleted since it was
/// indexed: its edited and deleted messages, and when.
fn edits_of(conversation: &Conversation) -> String {
    let edits: String = conversation
        .messages
        .iter()
        .filter_map(|m| {
            let at = m.deleted_ms.or(m.edited_ms)?;
            Some(format!("{}:{}:{at}\n", m.id, m.is_deleted()))
        })
        .collect();
    crate::evidence::sha256_hex(edits.as_bytes())
}

/// Indexes `conversation`, whose files' stamp is `stamp`: all its rows anew when `whole`, or
/// when a message of it was edited or deleted since it was indexed; else those of the turns
/// its messages not indexed yet are in, so an earlier update that failed is caught up too.
fn write(
    conn: &mut Connection,
    conversation: &Conversation,
    whole: bool,
    stamp: &str,
) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    write_in(&tx, conversation, whole, stamp)?;
    tx.commit()?;
    Ok(())
}

/// [`write`], in the transaction `tx` is in.
fn write_in(tx: &Connection, conversation: &Conversation, whole: bool, stamp: &str) -> Result<()> {
    let id = &conversation.id;
    let edits = edits_of(conversation);
    let indexed: Option<(i64, String)> = tx
        .query_row(
            "SELECT logged, edits FROM conversations WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let turns = turns(conversation);
    let from = match indexed {
        Some((logged, was)) if !whole && was == edits => usize::try_from(logged)
            .ok()
            .filter(|logged| *logged <= conversation.messages.len()),
        _ => None,
    };
    let touched: Option<HashSet<u64>> = from.map(|from| turns[from..].iter().copied().collect());
    match &touched {
        None => {
            remove_rows(tx, id, None)?;
        }
        Some(touched) => {
            for turn in touched {
                remove_rows(tx, id, Some(*turn))?;
            }
        }
    }
    let audiences = audiences(conversation, &turns);
    {
        let mut insert = tx.prepare(
            "INSERT INTO chunks (text, conversation, message, seq, turn, chunk, role, author, \
             responder, account, labels, m365, answered, at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        )?;
        let mut place = tx.prepare(
            "INSERT INTO placed (row, conversation, turn, words) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for (message, &turn) in conversation.messages.iter().zip(&turns) {
            if message.is_deleted() || touched.as_ref().is_some_and(|t| !t.contains(&turn)) {
                continue;
            }
            let audience = audiences.get(&turn).cloned().unwrap_or_default();
            let labels = serde_json::to_string(&audience.labels)?;
            for (number, text) in (0u64..).zip(chunks(&message.text)) {
                let row = insert.insert(params![
                    text,
                    id,
                    message.id,
                    int(message.seq),
                    int(turn),
                    int(number),
                    role_name(message.role),
                    message.by,
                    audience.responder,
                    audience.account,
                    labels,
                    audience.m365,
                    audience.answered,
                    int(message.at_ms),
                ])?;
                let words = text
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|word| !word.is_empty())
                    .count();
                place.execute(params![row, id, int(turn), int(words as u64)])?;
            }
        }
    }
    let summary = serde_json::to_string(&conversation.summary())?;
    tx.execute(
        "INSERT INTO conversations (id, summary, stamp, logged, edits) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT (id) DO UPDATE SET summary = excluded.summary, stamp = excluded.stamp, \
         logged = excluded.logged, edits = excluded.edits",
        params![
            id,
            summary,
            stamp,
            int(conversation.messages.len() as u64),
            edits
        ],
    )?;
    Ok(())
}

/// Removes conversation `id` from the index.
fn remove(conn: &Connection, id: &str) -> Result<()> {
    remove_rows(conn, id, None)?;
    conn.execute("DELETE FROM conversations WHERE id = ?1", [id])?;
    Ok(())
}

/// Removes the rows of conversation `id`'s chunks, with their vectors: those of turn `turn`,
/// or all when none.
fn remove_rows(conn: &Connection, id: &str, turn: Option<u64>) -> Result<()> {
    let turn = turn.map(int);
    let of = "SELECT row FROM placed WHERE conversation = ?1 AND (?2 IS NULL OR turn = ?2)";
    conn.execute(
        &format!("DELETE FROM vectors WHERE row IN ({of})"),
        params![id, turn],
    )?;
    conn.execute(
        &format!("DELETE FROM chunks WHERE rowid IN ({of})"),
        params![id, turn],
    )?;
    conn.execute(
        "DELETE FROM placed WHERE conversation = ?1 AND (?2 IS NULL OR turn = ?2)",
        params![id, turn],
    )?;
    Ok(())
}

/// The number of each message's turn in `conversation`, from 1, in their order: an answer is in
/// its question's turn; any other message (a question, a private message) starts one. Messages
/// keep their places when the owner edits or deletes one, so turns keep their numbers too.
fn turns(conversation: &Conversation) -> Vec<u64> {
    let mut turns: Vec<u64> = Vec::with_capacity(conversation.messages.len());
    let mut count = 0;
    for (at, message) in conversation.messages.iter().enumerate() {
        let asked = match (message.role, message.task) {
            (Role::Answer, Some(task)) => conversation.question_before(at, task),
            _ => None,
        };
        let turn = match asked {
            Some((question, _)) => turns[question],
            None => {
                count += 1;
                count
            }
        };
        turns.push(turn);
    }
    turns
}

/// Who may see each turn of `conversation` (see [`Audience`]), by its number.
fn audiences(conversation: &Conversation, turns: &[u64]) -> HashMap<u64, Audience> {
    let mut parts: BTreeMap<u64, (Option<&Message>, Option<&Message>)> = BTreeMap::new();
    for (message, &turn) in conversation.messages.iter().zip(turns) {
        let part = parts.entry(turn).or_default();
        if message.role == Role::Answer {
            part.1 = Some(message);
        } else if part.0.is_none() {
            part.0 = Some(message);
        }
    }
    parts
        .into_iter()
        .map(|(turn, (asked, answer))| {
            let both = || asked.into_iter().chain(answer);
            let mut labels: Vec<String> = both().flat_map(labels_of).map(str::to_owned).collect();
            labels.sort();
            labels.dedup();
            let answered = match (asked, answer) {
                (Some(question), Some(answer)) => {
                    question.role == Role::Owner
                        && question.task.is_some()
                        && !question.is_deleted()
                        && answer.ended.is_none()
                        && !answer.is_deleted()
                }
                _ => false,
            };
            let audience = Audience {
                responder: answer.and_then(|a| a.by.clone()),
                account: answer.and_then(|a| a.account.clone()),
                labels,
                m365: both().any(|m| m.m365),
                answered,
            };
            (turn, audience)
        })
        .collect()
}

/// `text` in chunks of at most [`CHUNK_TOKENS`] tokens as [`estimate_tokens`] counts them,
/// each starting about [`OVERLAP_TOKENS`] before the end of the one before, cut between words
/// where it can be.
fn chunks(text: &str) -> Vec<&str> {
    let size = usize::try_from(CHUNK_TOKENS * CHARS_PER_TOKEN).unwrap_or(usize::MAX);
    let overlap = usize::try_from(OVERLAP_TOKENS * CHARS_PER_TOKEN).unwrap_or(0);
    // Where each character starts, and where the text ends.
    let starts: Vec<usize> = text
        .char_indices()
        .map(|(at, _)| at)
        .chain([text.len()])
        .collect();
    let chars = starts.len() - 1;
    let space = |at: usize| text[starts[at]..].starts_with(char::is_whitespace);
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < chars {
        let mut end = (start + size).min(chars);
        if end < chars
            && let Some(at) = (start + size * 3 / 4..end).rev().find(|&at| space(at))
        {
            end = at;
        }
        let chunk = text[starts[start]..starts[end]].trim();
        if !chunk.is_empty() {
            debug_assert!(estimate_tokens(chunk) <= CHUNK_TOKENS);
            chunks.push(chunk);
        }
        if end == chars {
            break;
        }
        let mut next = end.saturating_sub(overlap).max(start + 1);
        if let Some(at) = (next..end).find(|&at| space(at)) {
            next = at + 1;
        }
        start = next;
    }
    chunks
}

/// The FTS5 query for `text`: each of its terms (split on whitespace) quoted, so FTS5's
/// syntax in it is read as words; for [`Terms::Any`] any of them, for [`Terms::Every`] every
/// one, each as the start of a word; in the chunks' text alone. None when it has no term with
/// a letter or digit.
fn query_of(text: &str, terms: Terms) -> Option<String> {
    let quoted: Vec<String> = text
        .split_whitespace()
        .filter(|term| term.chars().any(char::is_alphanumeric))
        .map(quoted)
        .collect();
    if quoted.is_empty() {
        return None;
    }
    let query = match terms {
        Terms::Any => quoted.join(" OR "),
        Terms::Every => quoted
            .iter()
            .map(|term| format!("{term}*"))
            .collect::<Vec<_>>()
            .join(" "),
    };
    Some(format!("text : ({query})"))
}

/// The words of `text`, lowercase: its runs of letters and digits.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Whether recall searches for `word`, lowercase: not a stopword (see [`STOPWORDS`]), and
/// longer than a letter unless a number.
pub fn is_term(word: &str) -> bool {
    (word.chars().count() > 1 || word.chars().all(char::is_numeric)) && !STOPWORDS.contains(&word)
}

/// The terms recall searches `text` for: its words (see [`is_term`]), each once, at most
/// [`MAX_TERMS`] of them, the first ones. A query stays quick that way, even from a long
/// turn.
pub fn recall_terms(text: &str) -> Vec<String> {
    let mut taken = HashSet::new();
    words(text)
        .into_iter()
        .filter(|word| is_term(word) && taken.insert(word.clone()))
        .take(MAX_TERMS)
        .collect()
}

/// Whether `text` has a word starting with each of `wanted`, whatever its case; not when
/// `wanted` is empty.
fn has_words(text: &str, wanted: &[String]) -> bool {
    let words = words(text);
    !wanted.is_empty()
        && wanted
            .iter()
            .all(|w| words.iter().any(|word| word.starts_with(w.as_str())))
}

/// The columns of `chunks` a [`Hit`] is read from (see [`hit_of`]).
const HIT_COLUMNS: &str = "text, conversation, message, seq, turn, chunk, role, author, \
                           responder, account, labels, m365, answered, at_ms";

/// The hit of a row of [`HIT_COLUMNS`], scored `score`.
fn hit_of(row: &rusqlite::Row<'_>, score: f64) -> Result<Hit> {
    let count = |n: i64| u64::try_from(n).unwrap_or_default();
    let labels: String = row.get(10)?;
    let role: String = row.get(6)?;
    Ok(Hit {
        text: row.get(0)?,
        conversation: row.get(1)?,
        message: row.get(2)?,
        seq: count(row.get(3)?),
        turn: count(row.get(4)?),
        chunk: count(row.get(5)?),
        role: role_of(&role),
        by: row.get(7)?,
        audience: Audience {
            responder: row.get(8)?,
            account: row.get(9)?,
            labels: serde_json::from_str(&labels).context("reading a chunk's labels")?,
            m365: row.get(11)?,
            answered: row.get(12)?,
        },
        at_ms: count(row.get(13)?),
        score,
    })
}

/// The best `limit` chunks for FTS5 query `query`, by FTS5's bm25 over the whole index.
fn hits(conn: &Connection, query: &str, limit: usize) -> Result<Vec<Hit>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {HIT_COLUMNS}, bm25(chunks) FROM chunks WHERE chunks MATCH ?1 \
         ORDER BY rank LIMIT ?2"
    ))?;
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut rows = stmt.query(params![query, limit])?;
    let mut hits = Vec::new();
    while let Some(row) = rows.next()? {
        let score: f64 = row.get(14)?;
        hits.push(hit_of(row, -score)?);
    }
    Ok(hits)
}

/// The best `limit` chunks of conversation `conversation` for `terms` (lowercase words), by
/// bm25 with that conversation's chunks as the corpus, the best first. FTS5 finds its chunks
/// with any of the terms, and each is scored here: FTS5's own bm25 counts the chunks of each
/// term across the whole index, which takes long in a large one.
///
/// The first `own` terms are the question's own, each weighing in full. The others, what the
/// question follows up (entities, the last turn, quotes), share at most that much weight.
/// Each gets `own` over their count, capped at one, or one when there are no own terms.
/// A word found only in a quote gets a fraction of that, even for a short quote.
fn ranked(
    conn: &Connection,
    conversation: &str,
    terms: &[String],
    own: usize,
    quote_terms: usize,
    limit: usize,
) -> Result<Vec<Hit>> {
    if terms.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let own = own.min(terms.len());
    let others = match own {
        0 => 1.0,
        own => (own as f64 / (terms.len() - own).max(1) as f64).min(1.0),
    };
    let mut weights = vec![others; terms.len()];
    weights[..own].fill(1.0);
    let first_quote = terms.len().saturating_sub(quote_terms).max(own);
    weights[first_quote..].fill(others * QUOTE_WEIGHT);
    let any: Vec<String> = terms.iter().map(|term| quoted(term)).collect();
    let query = format!(
        "conversation : ^{} AND text : ({})",
        quoted(conversation),
        any.join(" OR ")
    );
    let at: HashMap<&str, usize> = terms
        .iter()
        .enumerate()
        .map(|(at, term)| (term.as_str(), at))
        .collect();
    // Each chunk found: how many times it has each term, and how many words.
    let mut found: Vec<(Hit, Vec<u32>, u32)> = Vec::new();
    {
        let mut stmt = conn.prepare(&format!(
            "SELECT {HIT_COLUMNS} FROM chunks WHERE chunks MATCH ?1"
        ))?;
        let mut rows = stmt.query([&query])?;
        while let Some(row) = rows.next()? {
            let hit = hit_of(row, 0.0)?;
            if hit.conversation != conversation {
                continue;
            }
            let mut counts = vec![0u32; terms.len()];
            let mut length = 0u32;
            for word in hit.text.split(|c: char| !c.is_alphanumeric()) {
                if word.is_empty() {
                    continue;
                }
                length += 1;
                if let Some(&term) = at.get(word.to_lowercase().as_str()) {
                    counts[term] += 1;
                }
            }
            if counts.iter().any(|&n| n > 0) {
                found.push((hit, counts, length));
            }
        }
    }
    let (chunks, mean): (i64, f64) = conn.query_row(
        "SELECT count(*), coalesce(avg(words), 0) FROM placed WHERE conversation = ?1",
        [conversation],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let corpus = (usize::try_from(chunks).unwrap_or(0)).max(found.len()) as f64;
    let mean = mean.max(1.0);
    let idf: Vec<f64> = (0..terms.len())
        .map(|term| {
            let with = found
                .iter()
                .filter(|(_, counts, _)| counts[term] > 0)
                .count() as f64;
            (1.0 + (corpus - with + 0.5) / (with + 0.5)).ln()
        })
        .collect();
    let mut hits: Vec<Hit> = found
        .into_iter()
        .map(|(mut hit, counts, length)| {
            let norm = BM25_K1 * (1.0 - BM25_B + BM25_B * f64::from(length) / mean);
            hit.score = counts
                .iter()
                .zip(&idf)
                .zip(&weights)
                .map(|((&n, idf), weight)| {
                    let n = f64::from(n);
                    weight * idf * n * (BM25_K1 + 1.0) / (n + norm)
                })
                .sum();
            hit
        })
        .collect();
    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then((a.seq, a.chunk).cmp(&(b.seq, b.chunk)))
    });
    hits.truncate(limit);
    Ok(hits)
}

/// The `limit` chunks of conversation `conversation` whose vectors of `model` are nearest
/// `asked` (of length 1), the nearest first; not those unlike it, nor those of another size.
fn nearest(
    conn: &Connection,
    conversation: &str,
    model: &str,
    asked: &[f32],
    limit: usize,
) -> Result<Vec<Hit>> {
    let mut near: Vec<(f32, i64)> = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT v.row, v.vector FROM placed p JOIN vectors v ON v.row = p.row \
             WHERE p.conversation = ?1 AND v.model = ?2",
        )?;
        let mut rows = stmt.query(params![conversation, model])?;
        while let Some(row) = rows.next()? {
            let bytes: Vec<u8> = row.get(1)?;
            if let Some(alike) = embed::alike(asked, &embed::from_bytes(&bytes))
                && alike > 0.0
            {
                near.push((alike, row.get(0)?));
            }
        }
    }
    near.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    near.truncate(limit);
    let mut stmt = conn.prepare(&format!(
        "SELECT {HIT_COLUMNS} FROM chunks WHERE rowid = ?1"
    ))?;
    let mut hits = Vec::with_capacity(near.len());
    for (alike, row) in near {
        let mut rows = stmt.query([row])?;
        if let Some(row) = rows.next()? {
            hits.push(hit_of(row, f64::from(alike))?);
        }
    }
    Ok(hits)
}

/// The best `limit` chunks of `rankings` (each the best first) fused by Reciprocal Rank
/// Fusion: each scores the sum, over the rankings it is in, of `1 / (RRF_K + its rank)`, its
/// rank there from 1. The best first; of those that score the same, the first found first.
fn fused(rankings: Vec<Vec<Hit>>, limit: usize) -> Vec<Hit> {
    let mut all: Vec<Hit> = Vec::new();
    let mut at: HashMap<(String, u64), usize> = HashMap::new();
    for ranking in rankings {
        for (rank, mut hit) in (1u32..).zip(ranking) {
            let score = 1.0 / (RRF_K + f64::from(rank));
            match at.get(&(hit.message.clone(), hit.chunk)) {
                Some(&kept) => all[kept].score += score,
                None => {
                    at.insert((hit.message.clone(), hit.chunk), all.len());
                    hit.score = score;
                    all.push(hit);
                }
            }
        }
    }
    all.sort_by(|a, b| b.score.total_cmp(&a.score));
    all.truncate(limit);
    all
}

/// What the Conversations list's search finds of a conversation in the index's chunks: its
/// messages that have every word, and its latest matching chunk (its message's place, its
/// number, its row).
#[derive(Default)]
struct Matched {
    messages: HashSet<String>,
    latest: Option<(i64, i64, i64)>,
}

fn found(conn: &Connection, query: &str) -> Result<Vec<Found>> {
    let wanted = words(query);
    let mut matched: HashMap<String, Matched> = HashMap::new();
    if let Some(fts) = query_of(query, Terms::Every) {
        let mut stmt = conn.prepare(
            "SELECT rowid, conversation, message, seq, chunk FROM chunks WHERE chunks MATCH ?1",
        )?;
        let mut rows = stmt.query([&fts])?;
        while let Some(row) = rows.next()? {
            let (rowid, conversation, message, seq, chunk): (i64, String, String, i64, i64) = (
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            );
            let matched = matched.entry(conversation).or_default();
            matched.messages.insert(message);
            if matched
                .latest
                .is_none_or(|(s, c, _)| (seq, -chunk) > (s, -c))
            {
                matched.latest = Some((seq, chunk, rowid));
            }
        }
    }
    let needle = query.to_lowercase();
    let mut stmt = conn.prepare("SELECT summary FROM conversations")?;
    let summaries: Vec<String> = stmt
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut found = Vec::new();
    for summary in summaries {
        let summary: Summary =
            serde_json::from_str(&summary).context("reading a conversation's summary")?;
        let in_title = has_words(&summary.title, &wanted);
        let matched = matched.remove(&summary.id);
        if !in_title && matched.is_none() {
            continue;
        }
        let latest = match matched.as_ref().and_then(|m| m.latest) {
            Some((_, _, row)) => {
                let (text, role, at_ms): (String, String, i64) = conn.query_row(
                    "SELECT text, role, at_ms FROM chunks WHERE rowid = ?1",
                    [row],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )?;
                let snippet = snippet(&text, &needle)
                    .or_else(|| wanted.iter().find_map(|word| snippet(&text, word)))
                    .unwrap_or_else(|| {
                        text.split_whitespace()
                            .take(24)
                            .collect::<Vec<_>>()
                            .join(" ")
                    });
                Some(FoundMessage {
                    at_ms: u64::try_from(at_ms).unwrap_or_default(),
                    role: role_of(&role),
                    snippet,
                })
            }
            None => None,
        };
        found.push(Found {
            conversation: summary,
            in_title,
            messages: matched.map_or(0, |m| m.messages.len()),
            latest,
        });
    }
    found.sort_by(|a, b| {
        (b.conversation.last_activity_ms, &b.conversation.id)
            .cmp(&(a.conversation.last_activity_ms, &a.conversation.id))
    });
    Ok(found)
}

/// The profile's `chats` folder, from folder `shelf` of it: the folder itself (conversations at
/// hand), or its `archive` or `deleted` folder (see [`crate::shelves`]).
fn chats_dir(shelf: &Path) -> &Path {
    match shelf.file_name().and_then(|name| name.to_str()) {
        Some("archive" | "deleted") => shelf.parent().unwrap_or(shelf),
        _ => shelf,
    }
}

/// Updates the index after `conversation` was saved on folder `shelf` (see [`Index::keep`]),
/// or, when it was deleted, removes its rows. Never fails: what fails is logged, and the next
/// search catches up from the turn log.
pub(super) fn saved(shelf: &Path, conversation: &Conversation, whole: bool) {
    let index = Index::in_dir(chats_dir(shelf));
    let updated = if conversation.deleted_ms.is_some() {
        index.forget(&conversation.id)
    } else {
        index.keep(shelf, conversation, whole)
    };
    if let Err(e) = updated {
        eprintln!(
            "the chats' search index wasn't updated for conversation {}; the next search catches \
             up from its turn log: {e:#}",
            conversation.id
        );
    }
}

/// Removes the rows of conversation `id`, purged from folder `shelf`, from the index. Never
/// fails: what fails is logged.
pub(super) fn unkept(shelf: &Path, id: &str) {
    if let Err(e) = Index::in_dir(chats_dir(shelf)).forget(id) {
        eprintln!("the chats' search index still has purged conversation {id}: {e:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chats::{Conversations, Settings, UNDO_MS, With};
    use crate::workiq::content::UNKNOWN;

    fn store(dir: &Path) -> Conversations {
        Conversations::in_dir(dir.join("chats"), dir.join("audit.jsonl"))
    }

    fn with(target: &str) -> With {
        With::Ask {
            target: target.to_owned(),
            name: target.to_owned(),
        }
    }

    /// A new conversation with `target`, where `question` was asked as task 1 at `at` and
    /// answered `answer` by it a moment later.
    fn asked(
        store: &Conversations,
        target: &str,
        question: &str,
        answer: &str,
        at: u64,
    ) -> Conversation {
        let (conversation, _) = store.start(with(target), at, |_| false).unwrap();
        let question = Message::question(question, 1, at);
        store
            .ask(&conversation.id, with(target), question, &[])
            .unwrap()
            .unwrap();
        let answer = Message::answer(target, answer, 1, at + 1);
        store.answered(&conversation.id, answer).unwrap().unwrap().0
    }

    /// One row of the index, as it keeps it.
    #[derive(Debug, Clone, PartialEq)]
    struct Row {
        conversation: String,
        message: String,
        turn: u64,
        chunk: u64,
        text: String,
        audience: Audience,
    }

    /// Every row of the index, in their messages' order, read without catching up.
    fn rows(index: &Index) -> Vec<Row> {
        let conn = index.existing().unwrap().expect("the index is there");
        let mut stmt = conn
            .prepare(
                "SELECT conversation, message, turn, chunk, text, responder, account, labels, \
                 m365, answered FROM chunks ORDER BY conversation, seq, chunk",
            )
            .unwrap();
        stmt.query_map([], |row| {
            let labels: String = row.get(7)?;
            Ok(Row {
                conversation: row.get(0)?,
                message: row.get(1)?,
                turn: row.get::<_, i64>(2)? as u64,
                chunk: row.get::<_, i64>(3)? as u64,
                text: row.get(4)?,
                audience: Audience {
                    responder: row.get(5)?,
                    account: row.get(6)?,
                    labels: serde_json::from_str(&labels).unwrap(),
                    m365: row.get(8)?,
                    answered: row.get(9)?,
                },
            })
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
    }

    /// The conversations a search for `text` finds chunks of, without catching up first.
    fn finds(index: &Index, text: &str) -> Vec<String> {
        let mut found: Vec<String> = index
            .search(text, Terms::Any, 100)
            .unwrap()
            .into_iter()
            .map(|hit| hit.conversation)
            .collect();
        found.sort();
        found.dedup();
        found
    }

    /// Whether the file at `path` holds `word`.
    fn holds(path: &Path, word: &str) -> bool {
        let bytes = std::fs::read(path).unwrap();
        bytes.windows(word.len()).any(|w| w == word.as_bytes())
    }

    /// #2066 Done when 1: appending a message indexes its chunks at once, with its turn's
    /// number and who may see it; an answer completes its question's turn, whose rows then say
    /// who answered it, for which account, with which labels. A long message is cut in chunks
    /// of at most 400 tokens as the pack counts them, each overlapping the one before, that
    /// hold every word of it.
    #[test]
    fn appending_a_message_indexes_its_chunks_with_their_turn_and_who_may_see_them() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let index = store.index();
        let (c, _) = store.start(with("workiq"), 1, |_| false).unwrap();
        index.sync().unwrap();
        assert!(index.path().is_file());
        assert!(rows(&index).is_empty());

        let question = Message::question("Summarize the launch email", 1, 2);
        store
            .ask(&c.id, with("workiq"), question, &[])
            .unwrap()
            .unwrap();
        let rows_now = rows(&index);
        assert_eq!(rows_now.len(), 1, "{rows_now:?}");
        assert_eq!((rows_now[0].turn, rows_now[0].chunk), (1, 0));
        assert_eq!(rows_now[0].text, "Summarize the launch email");
        assert!(!rows_now[0].audience.answered);

        let long: String = (0..1_000).map(|i| format!("word{i} ")).collect();
        let answer = Message::answer("workiq", &format!("{long}launch"), 1, 3)
            .with_sources(&[], 0)
            .for_account("acct".to_owned());
        store.answered(&c.id, answer).unwrap().unwrap();
        let kept = store.get(&c.id).unwrap().unwrap();
        let rows_now = rows(&index);
        let audience = Audience {
            responder: Some("workiq".to_owned()),
            account: Some("acct".to_owned()),
            labels: vec![UNKNOWN.to_owned()],
            m365: true,
            answered: true,
        };
        assert!(
            rows_now
                .iter()
                .all(|r| r.audience == audience && r.turn == 1),
            "{rows_now:?}"
        );
        assert_eq!(rows_now[0].message, kept.messages[0].id);
        let answer: Vec<&Row> = rows_now
            .iter()
            .filter(|r| r.message == kept.messages[1].id)
            .collect();
        assert!(answer.len() > 3, "{}", answer.len());
        for (number, row) in answer.iter().enumerate() {
            assert_eq!(row.chunk, number as u64);
            assert!(estimate_tokens(&row.text) <= CHUNK_TOKENS);
        }
        for pair in answer.windows(2) {
            assert!(estimate_tokens(&pair[0].text) > CHUNK_TOKENS / 2);
            let first_word = pair[1].text.split_whitespace().next().unwrap();
            assert!(
                pair[0].text.contains(&format!(" {first_word} ")),
                "no overlap: {first_word}"
            );
        }
        for word in kept.messages[1].text.split_whitespace() {
            assert!(
                answer
                    .iter()
                    .any(|r| r.text.split_whitespace().any(|w| w == word)),
                "{word}"
            );
        }

        let hits = index.search("launch", Terms::Any, 10).unwrap();
        assert_eq!(hits.len(), 2, "{hits:?}");
        assert!(
            hits.iter()
                .all(|hit| hit.conversation == c.id && hit.turn == 1 && hit.score > 0.0)
        );
        assert_eq!(hits[0].role, Role::Owner, "the short question ranks first");
    }

    /// #2066 Done when 1: an index update that fails never fails the append: the message is in
    /// its turn log, and the next recall in its conversation, or the next search, catches up
    /// from it.
    #[test]
    fn a_failed_index_update_never_fails_the_append_and_the_next_recall_or_search_catches_up() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let first = asked(
            &store,
            "local",
            "Where is the heron report?",
            "In the wiki.",
            1,
        );
        let index = store.index();
        index.sync().unwrap();
        // Asks `text` as task `task` while another writer holds the index past the wait.
        let ask_held = |text: &str, task: u64| {
            let mut holder = Connection::open(index.path()).unwrap();
            let held = holder
                .transaction_with_behavior(TransactionBehavior::Exclusive)
                .unwrap();
            let question = Message::question(text, task, task * 10);
            let kept = store
                .ask(&first.id, with("local"), question, &[])
                .unwrap()
                .unwrap();
            assert_eq!(kept.messages.last().unwrap().text, text);
            held.rollback().unwrap();
        };

        ask_held("And the egret report?", 2);
        assert!(finds(&index, "egret").is_empty(), "the update failed");
        let recalled = index
            .recall(&first.id, "egret report", usize::MAX, "", 10)
            .unwrap();
        assert!(
            recalled
                .iter()
                .any(|hit| hit.text == "And the egret report?"),
            "{recalled:?}"
        );

        ask_held("And the ibis report?", 3);
        assert!(finds(&index, "ibis").is_empty(), "the update failed");
        let found = store.search("ibis").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].conversation.id, first.id);
        assert_eq!(finds(&index, "ibis"), std::slice::from_ref(&first.id));
    }

    /// #2066 Done when 1: deleting a conversation removes its rows, bringing it back indexes it
    /// again, and the retention's deletes and purging remove them too; with secure delete on,
    /// their words don't stay in the file.
    #[test]
    fn deleting_a_conversation_the_retention_and_purging_remove_its_rows() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let index = store.index();
        let zephyr = asked(
            &store,
            "local",
            "What is the zephyrine plan?",
            "Ship it.",
            1,
        );
        index.sync().unwrap();
        let quokka = asked(&store, "local", "What is the quokkanine plan?", "Wait.", 3);
        assert_eq!(
            finds(&index, "quokkanine"),
            std::slice::from_ref(&quokka.id)
        );
        assert_eq!(finds(&index, "zephyrine"), std::slice::from_ref(&zephyr.id));

        assert!(store.delete(&zephyr.id, 10).unwrap());
        assert!(finds(&index, "zephyrine").is_empty());
        store.undelete(&zephyr.id, 11, |_| false).unwrap().unwrap();
        assert_eq!(finds(&index, "zephyrine"), std::slice::from_ref(&zephyr.id));

        assert!(store.delete(&zephyr.id, 12).unwrap());
        store.purge_deleted(12 + UNDO_MS + 1).unwrap();
        assert!(store.get(&zephyr.id).unwrap().is_none());
        assert!(finds(&index, "zephyrine").is_empty());
        assert!(rows(&index).iter().all(|r| r.conversation != zephyr.id));

        let settings = Settings {
            retention_days: Some(1),
            ..Settings::default()
        };
        store.set_settings(settings).unwrap();
        let deleted = store.sweep(10 * 24 * 60 * 60 * 1000, |_| false).unwrap();
        assert_eq!(deleted, std::slice::from_ref(&quokka.id));
        assert!(rows(&index).is_empty());
        assert!(store.search("quokkanine").unwrap().is_empty());
        for word in ["zephyrine", "quokkanine"] {
            assert!(!holds(index.path(), word), "{word} stayed in the file");
        }
    }

    /// #2066 Done when 1: when the owner deletes a message, its rows go, and its turn may no
    /// longer be seen; when they edit one, its rows are replaced with chunks of the new text.
    #[test]
    fn a_deleted_message_loses_its_rows_and_an_edited_one_gets_its_new_texts() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let index = store.index();
        let c = asked(
            &store,
            "local",
            "What did the seal say?",
            "The walrusine said hi.",
            1,
        );
        index.sync().unwrap();
        let (question, answer) = (c.messages[0].id.clone(), c.messages[1].id.clone());

        store
            .edit_message(&c.id, &question, "What did the narwhaline say?", 20)
            .unwrap()
            .unwrap();
        assert!(finds(&index, "seal").is_empty(), "the question's old text");
        let hits = index.search("walrusine", Terms::Any, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message, answer);
        let hits = index.search("narwhaline", Terms::Any, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(
            (hits[0].message.as_str(), hits[0].turn),
            (question.as_str(), 1)
        );
        assert!(hits[0].audience.answered);

        store.delete_message(&c.id, &answer, 21).unwrap().unwrap();
        assert!(finds(&index, "walrusine").is_empty());
        let rows_now = rows(&index);
        assert_eq!(rows_now.len(), 1, "{rows_now:?}");
        assert_eq!(rows_now[0].message, question);
        assert!(!rows_now[0].audience.answered, "its answer was deleted");
        assert!(store.search("walrusine").unwrap().is_empty());
        assert!(!holds(index.path(), "walrusine"));
    }

    /// #2066 Done when 1: the index is made anew from the turn logs when index.db is removed,
    /// when it isn't a database, when it fails its integrity check, and when it has another
    /// schema version.
    #[test]
    fn the_index_is_rebuilt_from_the_turn_logs_when_removed_corrupt_or_of_another_schema() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let c = asked(&store, "local", "Where do pelicans nest?", "On islands.", 1);
        let index = store.index();
        let rebuilt = |index: &Index| {
            assert_eq!(finds(index, "pelicans"), std::slice::from_ref(&c.id));
            let conn = index.existing().unwrap().expect("made anew");
            assert_eq!(schema_of(&conn).unwrap(), Some(SCHEMA));
        };
        index.sync().unwrap();
        rebuilt(&index);

        std::fs::remove_file(index.path()).unwrap();
        rebuilt(&index);

        std::fs::write(index.path(), b"this is not a database at all".repeat(200)).unwrap();
        rebuilt(&index);

        // Its pages past the first damaged: only the integrity check, run the first time a
        // process opens it, tells.
        let mut bytes = std::fs::read(index.path()).unwrap();
        assert!(bytes.len() > 8_192, "{}", bytes.len());
        for byte in &mut bytes[4_096..] {
            *byte = 0x5a;
        }
        std::fs::write(index.path(), &bytes).unwrap();
        CHECKED
            .lock()
            .unwrap()
            .retain(|checked| checked != index.path());
        rebuilt(&index);

        let conn = index.existing().unwrap().unwrap();
        conn.execute(
            "UPDATE meta SET value = ?1 WHERE key = 'schema'",
            [SCHEMA + 1],
        )
        .unwrap();
        drop(conn);
        assert!(index.existing().unwrap().is_none());
        rebuilt(&index);
    }

    /// #2066 Done when 1: a query full of FTS5 syntax neither fails nor changes what is
    /// searched: each term is quoted, so its operators, column filters, brackets, stars and
    /// quotes are read as words.
    #[test]
    fn a_query_full_of_fts5_syntax_is_searched_as_words() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let c = asked(
            &store,
            "local",
            "Is NOT the AND gate near OR? text:x {a b} (c) ^d -e *f",
            "Yes.",
            1,
        );
        let index = store.index();
        index.sync().unwrap();
        let queries = [
            "NOT",
            "AND OR NOT",
            "NEAR(gate near, 2)",
            "\"unbalanced",
            "text:x",
            "conversation:abc",
            "{a b}: c",
            "(c",
            "^d",
            "-e",
            "*f",
            "\"\"\"",
            "*",
            "a\"b",
            "gate) OR (near",
            "' ; DROP TABLE chunks; --",
            // Letters FTS5's tokenizer reads as no token: an empty phrase.
            "\u{93e}",
            "\u{93e} gate",
        ];
        for query in queries {
            for terms in [Terms::Any, Terms::Every] {
                index
                    .search(query, terms, 10)
                    .unwrap_or_else(|e| panic!("{query}: {e:#}"));
            }
            store
                .search(query)
                .unwrap_or_else(|e| panic!("{query}: {e:#}"));
            index
                .recall(&c.id, query, usize::MAX, query, 10)
                .unwrap_or_else(|e| panic!("{query}: {e:#}"));
        }
        let ids = |query: &str, terms| -> Vec<String> {
            index
                .search(query, terms, 10)
                .unwrap()
                .into_iter()
                .map(|hit| hit.conversation)
                .collect()
        };
        assert_eq!(ids("NOT", Terms::Any), std::slice::from_ref(&c.id));
        assert_eq!(ids("AND OR NOT", Terms::Every), std::slice::from_ref(&c.id));
        assert_eq!(
            ids("gate) OR (near", Terms::Every),
            std::slice::from_ref(&c.id)
        );
        assert!(ids("NOT nowhere", Terms::Every).is_empty(), "every term");
        assert_eq!(ids("NOT nowhere", Terms::Any), std::slice::from_ref(&c.id));
        assert!(ids("*", Terms::Any).is_empty());
        assert!(ids("conversation:abc", Terms::Any).is_empty());
        assert_eq!(ids("text:x", Terms::Every), std::slice::from_ref(&c.id));
        assert_eq!(ids("\u{93e} gate", Terms::Any), std::slice::from_ref(&c.id));
        let recalled = index
            .recall(&c.id, "NOT gate) OR (near", usize::MAX, "", 10)
            .unwrap();
        assert_eq!(recalled.len(), 1, "{recalled:?}");
        assert_eq!(rows(&index).len(), 2, "nothing was dropped");
    }

    /// #2066 Done when 5: the Conversations list's search reads the index: it finds the
    /// conversations at hand and archived whose messages have every word, in any order, each
    /// as the start of a word, or whose title does, with how many messages have them and the
    /// latest one's words around them; never a deleted one.
    #[test]
    fn the_conversations_search_finds_every_word_through_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let parser = asked(
            &store,
            "local",
            "Why does the parser fail on tabs?",
            "The parser splits on spaces.",
            1,
        );
        let notes = asked(&store, "local", "Hello", "Hi.", 3);
        store.rename(&notes.id, "Parser notes").unwrap().unwrap();
        store
            .set_archived(&notes.id, true, 6, |_| false)
            .unwrap()
            .unwrap();
        let gone = asked(&store, "local", "The parser and spaces again", "Yes.", 7);
        store.delete(&gone.id, 9).unwrap();
        assert!(!store.index().path().exists(), "the first search makes it");

        let found = store.search("spaces PARS").unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].conversation.id, parser.id);
        assert_eq!((found[0].in_title, found[0].messages), (false, 1));
        let latest = found[0].latest.as_ref().unwrap();
        assert_eq!((latest.at_ms, latest.role), (2, Role::Answer));
        assert_eq!(latest.snippet, "The parser splits on spaces.");

        let found = store.search("pars").unwrap();
        let ids: Vec<&str> = found.iter().map(|f| f.conversation.id.as_str()).collect();
        assert_eq!(ids, [notes.id.as_str(), parser.id.as_str()]);
        assert_eq!((found[0].in_title, found[0].messages), (true, 0));
        assert_eq!(found[0].conversation.archived_ms, Some(6));
        assert_eq!((found[1].in_title, found[1].messages), (true, 2));
        assert!(store.search("tabs nowhere").unwrap().is_empty());
        assert!(
            store.search("arser").unwrap().is_empty(),
            "words start with it"
        );
    }

    /// A deterministic test embedding model: words of the same idea share a dimension (car,
    /// automobile, vehicle; repair, mechanic); any other word that isn't a stopword has one of
    /// its own, by its hash.
    struct Ideas;

    impl Embedder for Ideas {
        fn model(&self) -> &str {
            "test-ideas"
        }

        fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
            Ok(texts.iter().map(|text| ideas_of(text)).collect())
        }
    }

    fn ideas_of(text: &str) -> Vec<f32> {
        let mut vector = vec![0.0f32; 64];
        for word in words(text) {
            let dimension = match word.as_str() {
                "car" | "cars" | "automobile" | "vehicle" => 0,
                "repair" | "repairs" | "mechanic" => 1,
                word if STOPWORDS.contains(&word) => continue,
                word => {
                    let hash = word
                        .bytes()
                        .fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
                    2 + (hash % 62) as usize
                }
            };
            vector[dimension] += 1.0;
        }
        vector
    }

    /// An embedding model that never answers.
    struct Broken;

    impl Embedder for Broken {
        fn model(&self) -> &str {
            "broken"
        }

        fn embed(&self, _: &[&str]) -> Result<Vec<Vec<f32>>> {
            anyhow::bail!("the model isn't running")
        }
    }

    /// A conversation in `store` where turn 1 parks the car, turn 2 has the mechanic's quote
    /// for the repairs, and turn 3 is about lunch.
    fn garage(store: &Conversations) -> Conversation {
        let c = asked(
            store,
            "local",
            "Where did we park the car?",
            "In the garage on Elm street.",
            1,
        );
        let mut c = c;
        for (task, question, answer) in [
            (
                2,
                "Who quoted the repairs?",
                "The mechanic quoted 300 dollars for the repairs.",
            ),
            (3, "Lunch plans?", "Sandwiches at noon."),
        ] {
            let at = task * 10;
            store
                .ask(
                    &c.id,
                    with("local"),
                    Message::question(question, task, at),
                    &[],
                )
                .unwrap()
                .unwrap();
            let answer = Message::answer("local", answer, task, at + 1);
            c = store.answered(&c.id, answer).unwrap().unwrap().0;
        }
        c
    }

    /// How many chunks, and vectors, the index keeps; and how many vectors have no chunk.
    fn counts(index: &Index) -> (i64, i64, i64) {
        let conn = index.existing().unwrap().expect("the index is there");
        conn.query_row(
            "SELECT (SELECT count(*) FROM placed), (SELECT count(*) FROM vectors), \
             (SELECT count(*) FROM vectors WHERE row NOT IN (SELECT row FROM placed))",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap()
    }

    /// #2066 Done when 2: with an embedding model, recall fuses bm25's ranking with the
    /// embeddings' by Reciprocal Rank Fusion, and finds a chunk bm25 alone misses: "automobile
    /// repairs" finds where the car was parked. Without an embedding model, or with one that
    /// fails, recall's results are bm25's, exactly.
    #[test]
    fn fusion_with_embeddings_finds_a_chunk_bm25_misses_and_without_them_recall_is_bm25s() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let c = garage(&store);
        let parked = c.messages[0].id.clone();
        let bm25 = store.index();
        bm25.sync().unwrap();
        let asked = "automobile repairs";

        let alone = bm25.recall(&c.id, asked, usize::MAX, asked, 10).unwrap();
        let conn = bm25.existing().unwrap().unwrap();
        let ranking = ranked(&conn, &c.id, &recall_terms(asked), usize::MAX, 0, 10).unwrap();
        assert_eq!(alone, ranking);
        let found: Vec<&str> = alone.iter().map(|hit| hit.message.as_str()).collect();
        assert_eq!(
            found,
            [c.messages[2].id.as_str(), c.messages[3].id.as_str()]
        );
        assert!(!found.contains(&parked.as_str()), "bm25 misses it");

        let broken = store.index().with_embedder(Some(Arc::new(Broken)));
        assert_eq!(
            broken.recall(&c.id, asked, usize::MAX, asked, 10).unwrap(),
            alone
        );

        let ideas = store.index().with_embedder(Some(Arc::new(Ideas)));
        assert_eq!(ideas.embed_pending().unwrap(), 6);
        assert_eq!(counts(&ideas), (6, 6, 0));
        let fused = ideas.recall(&c.id, asked, usize::MAX, asked, 10).unwrap();
        let at = |id: &str| fused.iter().position(|hit| hit.message == id);
        let parked_at = at(&parked).unwrap_or_else(|| panic!("fusion finds it: {fused:?}"));
        let both = [at(&c.messages[2].id), at(&c.messages[3].id)];
        assert!(
            both.iter().all(|at| at.is_some_and(|at| at < parked_at)),
            "in both rankings, they lead: {fused:?}"
        );
        assert!(
            fused.iter().all(|hit| hit.turn != 3),
            "lunch is like neither: {fused:?}"
        );
        assert!(fused.windows(2).all(|w| w[0].score >= w[1].score));
        let first_and_second = 1.0 / (RRF_K + 1.0) + 1.0 / (RRF_K + 2.0);
        assert!(
            (fused[0].score - first_and_second).abs() < 1e-12,
            "first in one ranking, second in the other: {fused:?}"
        );
    }

    /// An embedding model that answers only once let.
    #[derive(Default)]
    struct Gate {
        open: Mutex<bool>,
        opened: std::sync::Condvar,
    }

    impl Gate {
        fn open(&self) {
            *self.open.lock().unwrap() = true;
            self.opened.notify_all();
        }
    }

    impl Embedder for Gate {
        fn model(&self) -> &str {
            "test-ideas"
        }

        fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
            let mut open = self.open.lock().unwrap();
            while !*open {
                open = self.opened.wait(open).unwrap();
            }
            Ideas.embed(texts)
        }
    }

    /// Waits up to 20 s for `index` to keep a vector of each chunk.
    fn embedded(index: &Index) -> (i64, i64, i64) {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            let now = counts(index);
            if now.0 == now.1 || std::time::Instant::now() > deadline {
                return now;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// #2066 Done when 2: the vectors are kept in index.db beside their chunks. They are
    /// computed after the save, on a thread of their own: the save and the catching up don't
    /// wait for the model. Editing a message deletes its chunks' vectors with them; vectors of
    /// a model no longer named go; and an index made anew gets its vectors anew.
    #[test]
    fn vectors_are_computed_without_holding_up_the_save_and_go_and_come_with_their_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let c = garage(&store);
        let gate = Arc::new(Gate::default());
        let index = store.index().with_embedder(Some(gate.clone()));
        index.sync().unwrap();
        assert_eq!(
            counts(&index),
            (6, 0, 0),
            "made and caught up, the model waits"
        );

        let edited = store
            .edit_message(&c.id, &c.messages[2].id, "Who quoted the repair work?", 50)
            .unwrap()
            .unwrap();
        index.keep(&store.dir, &edited, true).unwrap();
        assert_eq!(counts(&index).1, 0, "the save didn't wait for the model");

        gate.open();
        assert_eq!(embedded(&index), (6, 6, 0));
        let fused = index
            .recall(&c.id, "automobile", usize::MAX, "automobile", 10)
            .unwrap();
        assert_eq!(fused[0].message, c.messages[0].id);

        store
            .edit_message(&c.id, &c.messages[0].id, "Where is the vehicle?", 60)
            .unwrap()
            .unwrap();
        let (chunks, vectors, orphans) = counts(&index);
        assert_eq!(
            (chunks, orphans),
            (6, 0),
            "its vectors went with its chunks"
        );
        assert!(vectors < chunks);
        index.embed_pending().unwrap();
        assert_eq!(counts(&index), (6, 6, 0));

        let other = store.index().with_embedder(Some(Arc::new(Renamed)));
        assert_eq!(other.embed_pending().unwrap(), 6, "another model's go");
        let conn = other.existing().unwrap().unwrap();
        let models: Vec<String> = conn
            .prepare("SELECT DISTINCT model FROM vectors")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(models, ["renamed"]);
        drop(conn);

        std::fs::remove_file(index.path()).unwrap();
        index.sync().unwrap();
        assert_eq!(embedded(&index), (6, 6, 0), "made anew, with its vectors");
    }

    /// [`Ideas`], under another model's name.
    struct Renamed;

    impl Embedder for Renamed {
        fn model(&self) -> &str {
            "renamed"
        }

        fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
            Ideas.embed(texts)
        }
    }

    /// A local embedding model's server on 127.0.0.1 that answers OpenAI's embeddings API with
    /// [`Ideas`]' vectors: its URL, and the requests it got.
    fn ideas_server() -> (String, Arc<Mutex<Vec<serde_json::Value>>>) {
        use std::io::{BufRead, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/embeddings", listener.local_addr().unwrap());
        let got = Arc::new(Mutex::new(Vec::new()));
        let kept = got.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let line = line.trim_end();
                    if line.is_empty() {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
                let data: Vec<serde_json::Value> = request["input"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .enumerate()
                    .map(|(at, text)| {
                        serde_json::json!({ "index": at, "embedding": ideas_of(text.as_str().unwrap()) })
                    })
                    .collect();
                let answer = serde_json::to_vec(&serde_json::json!({ "data": data })).unwrap();
                // Record before answering, so every answer the client has read is in `got`.
                kept.lock().unwrap().push(request);
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n",
                    answer.len()
                )
                .unwrap();
                stream.write_all(&answer).unwrap();
            }
        });
        (url, got)
    }

    /// #2066 Done when 2: embeddings are off unless the owner names a local embedding model in
    /// the chat settings. Named, the chunks get vectors from it over HTTP on this machine,
    /// those of a message after the save that added it, and recall fuses them with bm25.
    #[test]
    fn a_local_embedding_model_named_in_the_settings_embeds_the_chunks_and_recall_fuses_them() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let c = garage(&store);
        assert!(store.index().embedder.is_none(), "off by default");
        let (url, got) = ideas_server();
        store
            .change_settings(serde_json::json!({
                "embedding_model": { "url": url, "model": "ideas" }
            }))
            .unwrap();
        let index = store.index();
        assert_eq!(index.embedder.as_ref().map(|e| e.model()), Some("ideas"));
        index.sync().unwrap();
        assert_eq!(embedded(&index), (6, 6, 0));

        let question = Message::question("Is the vehicle washed?", 4, 40);
        let asked = store
            .ask(&c.id, with("local"), question, &[])
            .unwrap()
            .unwrap();
        assert_eq!(embedded(&index), (7, 7, 0), "the new message's too");
        let fused = index
            .recall(&c.id, "automobile", usize::MAX, "automobile", 10)
            .unwrap();
        let found: Vec<&str> = fused.iter().map(|hit| hit.message.as_str()).collect();
        assert_eq!(
            found,
            [asked.messages[6].id.as_str(), c.messages[0].id.as_str()]
        );
        let got = got.lock().unwrap();
        assert!(got.len() >= 3, "{got:?}");
        assert!(got.iter().all(|request| request["model"] == "ideas"));
    }
}
