//! The owner's chat conversations (#1744): each **Ask an agent** conversation (with this
//! agent, a peer's agent, Microsoft 365 Copilot or a Work IQ agent) and each private chat with
//! peers. They are kept in the profile's `chats` folder on shelves, as lead sessions are (see
//! [`crate::shelves`]), under a lock, with secrets redacted before they are written: each in a
//! folder of its own, owner-only, its title, responder and state in `meta.json` and its messages
//! in an append-only turn log, `turns.jsonl`, one checksummed line each (#2064, see
//! [`folder`] and [`turn_log`]). Adding a message appends its line and rewrites no file; a
//! conversation kept before as one JSON file is read as before, and split on its first new
//! message. Each message has an id, a ULID: a question asked again with the id it was asked with
//! isn't added again (see [`Conversation::has_message`]). Each ask keeps its answer's receipt
//! beside them, in the append-only `receipts.jsonl`: what its context used and withheld, by
//! the messages' ids, never their text (see [`receipts`]). Past [`SOFT_MESSAGES`] messages or
//! [`SOFT_BYTES`] of turn log, a new question or private message goes on in a new conversation
//! that names the one it continues ([`Conversation::continued_from`]); nothing is refused. At
//! most [`MAX_AT_HAND`] are at hand; starting one
//! past that archives the one least recently active that isn't pinned or answering (at most
//! [`MAX_ARCHIVED`] are archived), so none is dropped. A deleted one can be brought back for
//! [`UNDO_MS`]; then it is removed with its images. Archiving, deleting and purging one each
//! write a line in the profile's audit log naming it by its id, never by its title or text,
//! which can quote an answer (see [`crate::audit::ConversationRecord`]). The owner may set a
//! retention ([`Settings::retention_days`], off by default) that deletes those archived or
//! untouched for that many days (see [`Conversation::retention_due`]). The conversations at hand
//! and archived are searched through the profile's search index, `index.db`, which each save
//! updates and which is made anew from the turn logs when it must be (#2066, see [`index`]).
//!
//! A conversation is titled after its first answer, here, from what was asked (see
//! [`title_after`]), unless the owner named it: no model or peer is asked to title it. A
//! conversation never goes whole to a model or a peer. A question asked in it goes with what
//! the context engine gives its responder (see [`context`], #2064): what each may see is
//! decided per message. Work IQ gets the turns it answered there for the same account, a
//! peer's agent the turns it answered unless the owner turned that off for it (#2061), and
//! this agent's model the turns its label policy allows; the latest of them within a token
//! budget, with notes saying what was summarized, left out, cut or withheld. One that holds
//! Microsoft 365 content is marked so ([`Conversation::m365`]). The next steps in Microsoft 365
//! its answers offer are kept with it ([`Conversation::actions`], see [`crate::chat_actions`]),
//! and those through the owner's other tools ([`Conversation::tool_actions`], see
//! [`crate::chat_tools`]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::audit::{AuditLog, ConversationEvent, ConversationRecord, ConversationWhy};
use crate::chat_actions::{Action, MAX_KEPT, Status};
use crate::chat_tools::ToolAction;
use crate::develop::{check_title, cut, title_of};
use crate::images::{ImageRef, ImageStore, NewImage};
use crate::profile::{Profile, WorkIqAccount};
use crate::redact::redact;
use crate::settings_history::{self, Origin, Values};
use crate::shelves::{Kept, Kind, Moved, Shelved, Shelves};
use crate::store::write_atomic_private;
use crate::workiq::content::Source;

pub use crate::develop::check_query;
pub use crate::shelves::is_id;

pub mod context;
pub mod embed;
// Built outside tests too, for the strict latency gate alone: what only the unit tests read of
// the harness is unused there.
#[cfg_attr(not(test), allow(dead_code))]
mod evals;
mod folder;
pub mod index;
pub mod memory;
pub mod recall;
pub mod receipts;
mod turn_log;

#[doc(hidden)]
pub use evals::strict_latency_gate;

/// The most conversations kept at hand; starting one past it archives the one least recently
/// active that isn't pinned or answering.
pub const MAX_AT_HAND: usize = 50;
/// The most archived conversations kept; past it, a conversation that would archive another
/// is refused (none is dropped).
pub const MAX_ARCHIVED: usize = 1_000;
/// How long a deleted conversation can be brought back.
pub const UNDO_MS: u64 = crate::develop::UNDO_MS;
/// How many messages a conversation holds before a new question or private message goes on in
/// a new conversation that continues it.
pub const SOFT_MESSAGES: usize = 5_000;
/// How large a conversation's turn log grows, in bytes, before a new question or private
/// message goes on in a new conversation that continues it.
pub const SOFT_BYTES: u64 = 20 * 1024 * 1024;
/// How many messages a page of a conversation's history holds (see [`Conversation::page`]).
pub const PAGE: usize = 50;
/// How much of a message a conversation keeps, in characters.
pub const MAX_MESSAGE_CHARS: usize = 40_000;
/// The most conversations a search finds.
pub const MAX_FOUND: usize = 50;
/// The longest retention the owner may set, in days.
pub const MAX_RETENTION_DAYS: u32 = 3_650;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// How long a title made from what was asked or answered may be.
const TITLE_CHARS: usize = 60;

/// How conversations are kept.
static KEPT: Kind = Kind {
    lock: "conversations",
    one: "conversation",
    many: "conversations",
    kept_at_hand: "pinned or answering",
    busy: "an answer is coming in this conversation: wait for it or stop it",
    most_at_hand: MAX_AT_HAND,
    most_archived: MAX_ARCHIVED,
    undo_ms: UNDO_MS,
};

/// One conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    /// Who gave it its title.
    #[serde(default)]
    pub named_by: NamedBy,
    /// Who answers: the responder its latest question asked, or the private chat's members.
    pub with: With,
    pub created_ms: u64,
    pub updated_ms: u64,
    #[serde(default)]
    pub messages: Vec<Message>,
    /// It holds Microsoft 365 content: an answer from Microsoft 365 Copilot, a Work IQ agent,
    /// or a peer's agent that offers its owner Work IQ, or one to a question whose attachments
    /// hold some (#1840).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub m365: bool,
    /// The owner pinned it: it is never archived to make room, nor deleted by the retention.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// When it was archived; none while it is at hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_ms: Option<u64>,
    /// When it was deleted, while the owner may still undo it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_ms: Option<u64>,
    /// When the owner last brought it back (restored or undeleted it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_ms: Option<u64>,
    /// The next steps in Microsoft 365 its answers offer (#1745, see [`crate::chat_actions`]),
    /// oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<Action>,
    /// The next steps its answers offer through the owner's other tools (#1746, see
    /// [`crate::chat_tools`]), oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_actions: Vec<ToolAction>,
    /// The conversation it continues: the one that was past its soft limit (see
    /// [`SOFT_MESSAGES`]) when its first message came.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continued_from: Option<String>,
    /// The conversation it goes on in, past its soft limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continued_in: Option<String>,
    /// What its shelf has of it, as it was read: what saving it writes (see [`folder`]).
    #[serde(skip)]
    stored: folder::Stored,
}

/// Who gave a conversation its title.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NamedBy {
    /// Its first message, cut short, until its first answer.
    #[default]
    Message,
    /// Made here with its first answer (see [`title_after`]).
    Answer,
    /// The owner, who renamed it.
    Owner,
}

/// Who a conversation is with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum With {
    /// Ask an agent: the responder as `POST /api/chat/ask` names it (`target`: `local`, a
    /// peer's key, `workiq` or `workiq:<agent id>`), and its name when it was asked.
    Ask { target: String, name: String },
    /// A private chat: its members' keys, this agent's among them, sorted.
    Private { members: Vec<String> },
}

impl With {
    /// Whether `target` is a Microsoft 365 responder (Copilot, or a Work IQ agent).
    pub fn is_workiq(target: &str) -> bool {
        target == "workiq" || target.starts_with("workiq:")
    }
}

/// Who wrote a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The owner: a question, or a private message.
    Owner,
    /// A responder's answer, or why none came.
    Answer,
    /// A peer's private message.
    Peer,
}

/// How a question ended without an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ended {
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// Its id, a ULID: the page's for a question it sends one with (see
    /// [`check_message_id`]), else one made when it is first kept.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// Its place in its conversation, from 0: what its images are kept by, and what a page of
    /// its history starts before (see [`Conversation::page`]).
    #[serde(default)]
    pub seq: u64,
    pub role: Role,
    pub text: String,
    pub at_ms: u64,
    /// The Microsoft 365 sensitivity labels of its citations, attachments and quoted content.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// For the owner's question: the labels of the Microsoft 365 content in the earlier turns it
    /// was asked with. Its own text doesn't hold it, but its answer may.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_labels: Vec<String>,
    /// About how many tokens its text takes, estimated once, when it is first kept.
    #[serde(default, skip_serializing_if = "is_zero_tokens")]
    pub tokens: u64,
    /// For an answer, the responder that gave it (a target, as [`With::Ask`] names it); for
    /// a peer's private message, its sender's key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// The task (under Tasks) a question started, and its answer ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<u64>,
    /// For an answer that didn't come: why (`text` says more).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<Ended>,
    /// The model that answered, as its provider said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Microsoft 365's citations for its answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<Source>,
    /// How many results Microsoft 365 withheld from its answer.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub withheld: usize,
    /// For Microsoft 365's answer: the account that answered (see [`account_key`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// It holds Microsoft 365 content.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub m365: bool,
    /// The images sent with the owner's question, kept beside the conversation (see
    /// [`Conversations::images`]) by the message's place in it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageRef>,
    /// What is told of the documents, topics and links attached to the owner's question
    /// (#1840), whose text is kept beside its images; never their text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<crate::attachments::Told>,
    /// When the owner last edited it (see [`Conversation::edit_message`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_ms: Option<u64>,
    /// When the owner deleted it (see [`Conversation::delete_message`]): its text and what it
    /// held went, and it keeps only its place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_ms: Option<u64>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

fn is_zero_tokens(n: &u64) -> bool {
    *n == 0
}

/// A new message id: a ULID for `at_ms`.
pub fn new_message_id(at_ms: u64) -> String {
    turn_log::new_ulid(at_ms)
}

/// `id`, a message's id as the page sends it, when it is a ULID (in either case), uppercase.
pub fn check_message_id(id: &str) -> Result<String> {
    let id = id.trim().to_ascii_uppercase();
    if !turn_log::is_ulid(&id) {
        bail!("a question's id must be a ULID: 26 letters and digits of Crockford's base 32");
    }
    Ok(id)
}

/// `text` as a conversation keeps it: trimmed, secrets redacted, cut at
/// [`MAX_MESSAGE_CHARS`].
fn kept_text(text: &str) -> String {
    cut(redact(text.trim()).0.trim(), MAX_MESSAGE_CHARS)
}

impl Message {
    fn new(role: Role, text: &str, at_ms: u64) -> Self {
        Self {
            id: String::new(),
            seq: 0,
            role,
            text: kept_text(text),
            at_ms,
            labels: Vec::new(),
            context_labels: Vec::new(),
            tokens: 0,
            by: None,
            task: None,
            ended: None,
            model: None,
            sources: Vec::new(),
            withheld: 0,
            account: None,
            m365: false,
            images: Vec::new(),
            attachments: Vec::new(),
            edited_ms: None,
            deleted_ms: None,
        }
    }

    /// Whether the owner deleted it.
    pub fn is_deleted(&self) -> bool {
        self.deleted_ms.is_some()
    }

    /// The message, with id `id` (see [`check_message_id`]).
    pub fn with_id(mut self, id: &str) -> Self {
        id.clone_into(&mut self.id);
        self
    }

    /// Readies it to be kept as message `seq` of its conversation: its place, an id when it has
    /// none, its labels, and its tokens, when they weren't estimated yet.
    fn stamp(&mut self, seq: u64) {
        self.seq = seq;
        if self.id.is_empty() {
            self.id = new_message_id(self.at_ms);
        }
        if self.tokens == 0 {
            self.tokens = turn_log::estimate_tokens(&self.text);
        }
        let mut labels: Vec<String> = self
            .sources
            .iter()
            .map(|source| source.label.clone())
            .chain(
                self.attachments
                    .iter()
                    .filter_map(|told| told.labels.clone())
                    .flatten(),
            )
            .chain(std::mem::take(&mut self.labels))
            .filter(|label| !label.is_empty())
            .collect();
        labels.sort();
        labels.dedup();
        self.labels = labels;
    }

    /// The owner's question, asked as task `task`.
    pub fn question(text: &str, task: u64, at_ms: u64) -> Self {
        Self {
            task: Some(task),
            ..Self::new(Role::Owner, text, at_ms)
        }
    }

    /// Responder `by`'s answer to the question asked as task `task`.
    pub fn answer(by: &str, text: &str, task: u64, at_ms: u64) -> Self {
        Self {
            by: Some(by.to_owned()),
            task: Some(task),
            ..Self::new(Role::Answer, text, at_ms)
        }
    }

    /// Why responder `by` gave no answer to the question asked as task `task`.
    pub fn ended(by: &str, ended: Ended, why: &str, task: u64, at_ms: u64) -> Self {
        Self {
            ended: Some(ended),
            ..Self::answer(by, why, task, at_ms)
        }
    }

    /// A private message: the owner's (`by` none) or the peer `by`'s.
    pub fn private(by: Option<&str>, text: &str, at_ms: u64) -> Self {
        let role = if by.is_some() {
            Role::Peer
        } else {
            Role::Owner
        };
        Self {
            by: by.map(str::to_owned),
            ..Self::new(role, text, at_ms)
        }
    }

    pub fn with_model(mut self, model: Option<String>) -> Self {
        self.model = model;
        self
    }

    /// The answer with Microsoft 365's citations (secrets redacted) and how many results it
    /// withheld; it holds Microsoft 365 content.
    pub fn with_sources(mut self, sources: &[Source], withheld: usize) -> Self {
        self.sources = sources
            .iter()
            .map(|source| Source {
                title: redact(&source.title).0,
                kind: source.kind.clone(),
                label: source.label.clone(),
                link: source.link.as_deref().map(|link| redact(link).0),
            })
            .collect();
        self.withheld = withheld;
        self.m365 = true;
        self
    }

    /// The answer, given by Work IQ for `account` (see [`account_key`]).
    pub fn for_account(mut self, account: String) -> Self {
        self.account = Some(account);
        self.m365 = true;
        self
    }

    /// The message, holding Microsoft 365 content when `m365`.
    pub fn holding_m365(mut self, m365: bool) -> Self {
        self.m365 |= m365;
        self
    }

    /// A question and its answer can both be quoted again. Preserve any separate unknown
    /// origin (such as a worker with Work IQ) before adding the quote's known labels.
    pub(crate) fn with_quote_labels(mut self, labels: &[String]) -> Self {
        if !labels.is_empty() {
            if self.m365 && self.labels.is_empty() && self.sources.is_empty() {
                self.labels.push(crate::workiq::content::UNKNOWN.into());
            }
            self.labels.extend_from_slice(labels);
            self.m365 = true;
        }
        self
    }

    /// The question, asked with earlier turns that hold content labelled `labels`.
    pub(crate) fn with_context_labels(mut self, labels: &[String]) -> Self {
        self.context_labels = labels.to_vec();
        self
    }
}

/// The key of the Work IQ account `holder` (a profile's name) asks as: the start of the
/// SHA-256 of its holder, user and tenant, which names no one. A conversation's earlier
/// Microsoft 365 turns go back to Work IQ only for the same account.
pub fn account_key(holder: &str, account: &WorkIqAccount) -> String {
    let text = format!("{holder}\n{}\n{}", account.upn, account.tenant_id);
    crate::evidence::sha256_hex(text.as_bytes())[..16].to_owned()
}

/// The title a conversation gets with its first answer, made here so that nothing of it
/// leaves this agent: the first line of what was asked, or of the answer when the question
/// has fewer than three words, without Markdown's marks around it, cut at a word to at most
/// 60 characters.
pub fn title_after(question: &str, answer: &str) -> String {
    let asked = first_line(question);
    let line = if asked.split_whitespace().count() >= 3 {
        asked
    } else {
        Some(first_line(answer))
            .filter(|answered| !answered.is_empty())
            .unwrap_or(asked)
    };
    let title = cut_at_word(&line, TITLE_CHARS);
    if title.is_empty() {
        "Conversation".to_owned()
    } else {
        title
    }
}

/// `text`'s first line with words, without the Markdown marks around it.
fn first_line(text: &str) -> String {
    text.lines()
        .map(|line| {
            line.trim()
                .trim_start_matches(['#', '>', '-', '*', '+'])
                .trim()
                .trim_matches(['*', '_', '`'])
                .trim()
        })
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .to_owned()
}

/// `line` cut at a word to at most `max` characters, with `…` when it was cut.
fn cut_at_word(line: &str, max: usize) -> String {
    if line.chars().count() <= max {
        return line.to_owned();
    }
    let head: String = line.chars().take(max - 1).collect();
    let head = match head.rfind(char::is_whitespace) {
        Some(at) if at > 0 => &head[..at],
        _ => head.as_str(),
    };
    let head = head.trim_end_matches(|c: char| c.is_whitespace() || c.is_ascii_punctuation());
    format!("{head}…")
}

/// What a list shows of a conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub id: String,
    pub title: String,
    pub named_by: NamedBy,
    pub with: With,
    pub created_ms: u64,
    /// When its last message was written (when it started, before any).
    pub last_activity_ms: u64,
    pub messages: usize,
    pub m365: bool,
    pub pinned: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_ms: Option<u64>,
    /// The conversation it continues (see [`Conversation::continued_from`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub continued_from: Option<String>,
}

impl Conversation {
    fn new(id: String, with: With, now_ms: u64) -> Self {
        Self {
            id,
            title: String::new(),
            named_by: NamedBy::Message,
            with,
            created_ms: now_ms,
            updated_ms: now_ms,
            messages: Vec::new(),
            m365: false,
            pinned: false,
            archived_ms: None,
            deleted_ms: None,
            restored_ms: None,
            actions: Vec::new(),
            tool_actions: Vec::new(),
            continued_from: None,
            continued_in: None,
            stored: folder::Stored::default(),
        }
    }

    /// A new conversation, `id`, that continues `from`, past its soft limit: with the same
    /// members or responder, and the same title.
    fn continuing(id: String, from: &Conversation, now_ms: u64) -> Self {
        Self {
            title: from.title.clone(),
            named_by: from.named_by,
            continued_from: Some(from.id.clone()),
            ..Self::new(id, from.with.clone(), now_ms)
        }
    }

    pub fn summary(&self) -> Summary {
        Summary {
            id: self.id.clone(),
            title: self.title.clone(),
            named_by: self.named_by,
            with: self.with.clone(),
            created_ms: self.created_ms,
            last_activity_ms: self.last_activity_ms(),
            messages: self.messages.len(),
            m365: self.m365,
            pinned: self.pinned,
            archived_ms: self.archived_ms,
            continued_from: self.continued_from.clone(),
        }
    }

    /// When its last message was written (when it started, before any).
    pub fn last_activity_ms(&self) -> u64 {
        self.messages
            .iter()
            .map(|m| m.at_ms)
            .max()
            .unwrap_or(self.created_ms)
    }

    /// Whether it has a message with id `id`.
    pub fn has_message(&self, id: &str) -> bool {
        !id.is_empty() && self.messages.iter().any(|m| m.id == id)
    }

    /// Whether it is past its soft limit, [`SOFT_MESSAGES`] messages or [`SOFT_BYTES`] of turn
    /// log: a new question or private message goes on in a new conversation that continues it.
    /// The answer to a question asked in it is still kept in it.
    pub fn past_soft_limit(&self) -> bool {
        self.messages.len() >= SOFT_MESSAGES || self.stored.bytes >= SOFT_BYTES
    }

    /// A page of its history: the [`PAGE`] messages before message `before` (by its
    /// [`Message::seq`]), the latest when none, oldest first; and whether older ones are left.
    pub fn page(&self, before: Option<u64>) -> (&[Message], bool) {
        let end = before.map_or(self.messages.len(), |before| {
            usize::try_from(before).map_or(self.messages.len(), |b| b.min(self.messages.len()))
        });
        let start = end.saturating_sub(PAGE);
        (&self.messages[start..end], start > 0)
    }

    /// It, holding only `messages` (as a page of its history): what the page is shown of it.
    pub fn holding(&self, messages: &[Message]) -> Conversation {
        Conversation {
            id: self.id.clone(),
            title: self.title.clone(),
            named_by: self.named_by,
            with: self.with.clone(),
            created_ms: self.created_ms,
            updated_ms: self.updated_ms,
            messages: messages.to_vec(),
            m365: self.m365,
            pinned: self.pinned,
            archived_ms: self.archived_ms,
            deleted_ms: self.deleted_ms,
            restored_ms: self.restored_ms,
            actions: self.actions.clone(),
            tool_actions: self.tool_actions.clone(),
            continued_from: self.continued_from.clone(),
            continued_in: self.continued_in.clone(),
            stored: folder::Stored::default(),
        }
    }

    /// Adds `message` as its latest, readied to be kept (see [`Message::stamp`]).
    fn push(&mut self, mut message: Message) {
        message.stamp(self.messages.len() as u64);
        self.messages.push(message);
    }

    /// Adds the owner's `question` (see [`Message::question`]) for `with`, the responder
    /// that answers it, unless it has a message with its id already. Its first message titles
    /// it until its first answer. Whether it added it.
    pub fn ask(&mut self, with: With, question: Message) -> bool {
        if self.has_message(&question.id) {
            return false;
        }
        if self.messages.is_empty() && self.named_by == NamedBy::Message {
            self.title = title_of(&question.text);
        }
        self.with = with;
        self.updated_ms = question.at_ms;
        self.m365 |= question.m365;
        self.push(question);
        true
    }

    /// Adds how the question asked as task `message.task` ended: its answer, or why none
    /// came, unless it has it already. Its first answer titles it (see [`title_after`]) unless
    /// the owner named it. Whether it added it.
    pub fn answered(&mut self, message: Message) -> bool {
        let end = self.messages.len();
        // After the question: a task's id used again, as when the agent stopped before it
        // kept the next one, starts again.
        let since = message
            .task
            .and_then(|task| self.question_before(end, task))
            .map_or(0, |(at, _)| at + 1);
        let known = self.messages[since..]
            .iter()
            .any(|m| m.role == Role::Answer && m.task.is_some() && m.task == message.task);
        if known || self.has_message(&message.id) {
            return false;
        }
        if self.named_by == NamedBy::Message
            && message.ended.is_none()
            && !self
                .messages
                .iter()
                .any(|m| m.role == Role::Answer && m.ended.is_none())
        {
            let asked = message
                .task
                .and_then(|task| self.question_before(end, task))
                .map(|(_, question)| question)
                .or_else(|| self.messages.first())
                .map_or("", |m| m.text.as_str());
            self.title = title_after(asked, &message.text);
            self.named_by = NamedBy::Answer;
        }
        self.m365 |= message.m365;
        self.updated_ms = self.updated_ms.max(message.at_ms);
        self.push(message);
        true
    }

    /// Adds a private message, the owner's or a peer's. Its first message titles it until
    /// the first reply from someone else, which titles it (see [`title_after`]) unless the
    /// owner named it.
    pub fn private_message(&mut self, message: Message) {
        match self.messages.first() {
            None if self.named_by == NamedBy::Message => self.title = title_of(&message.text),
            Some(first) if self.named_by == NamedBy::Message && first.by != message.by => {
                self.title = title_after(&first.text, &message.text);
                self.named_by = NamedBy::Answer;
            }
            _ => {}
        }
        self.updated_ms = self.updated_ms.max(message.at_ms);
        self.push(message);
    }

    /// The owner's latest question asked as task `task` before its message at `end`, and its
    /// place.
    fn question_before(&self, end: usize, task: u64) -> Option<(usize, &Message)> {
        self.messages[..end]
            .iter()
            .enumerate()
            .rev()
            .find(|(_, m)| m.role == Role::Owner && m.task == Some(task))
    }

    /// Its message `id`, unless the owner deleted it.
    fn kept_message(&mut self, id: &str) -> Result<&mut Message> {
        self.messages
            .iter_mut()
            .find(|m| !id.is_empty() && m.id == id && !m.is_deleted())
            .context("this conversation has no such message")
    }

    /// The owner edits their message `id` (a question or a private message) to say `text`
    /// (trimmed, secrets redacted, cut as a message is kept), at `now_ms`. It keeps its id and
    /// place; its turn log is written anew on the next save. Refused for a message that isn't
    /// the owner's, was deleted, or to an empty text.
    pub fn edit_message(&mut self, id: &str, text: &str, now_ms: u64) -> Result<()> {
        let text = kept_text(text);
        if text.is_empty() {
            bail!("a message can't be edited to say nothing: delete it instead");
        }
        let message = self.kept_message(id)?;
        if message.role != Role::Owner {
            bail!("only your own messages can be edited");
        }
        message.tokens = turn_log::estimate_tokens(&text);
        message.text = text;
        message.edited_ms = Some(now_ms);
        self.stored.rewrite = true;
        Ok(())
    }

    /// The owner deletes message `id` at `now_ms`: its text, citations, labels and what is
    /// told of its attachments go. It keeps its id and place, so the messages after it keep
    /// theirs, and goes in no question's context again (see [`Conversation::seen_by`]); its
    /// turn log is written anew on the next save. Its place, which its images are kept by.
    pub fn delete_message(&mut self, id: &str, now_ms: u64) -> Result<u64> {
        let message = self.kept_message(id)?;
        message.text = String::new();
        message.tokens = 0;
        message.labels = Vec::new();
        message.context_labels = Vec::new();
        message.sources = Vec::new();
        message.withheld = 0;
        message.m365 = false;
        message.images = Vec::new();
        message.attachments = Vec::new();
        message.edited_ms = None;
        message.deleted_ms = Some(now_ms);
        let seq = message.seq;
        self.stored.rewrite = true;
        Ok(seq)
    }

    /// The tasks of its questions that have no answer yet, nor word of why none came, oldest
    /// first.
    pub fn unanswered(&self) -> Vec<u64> {
        self.messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m.role == Role::Owner)
            .filter_map(|(at, question)| {
                let task = question.task?;
                let ended = self.messages[at + 1..]
                    .iter()
                    .any(|m| m.role == Role::Answer && m.task == Some(task));
                (!ended).then_some(task)
            })
            .collect()
    }

    /// The turns Work IQ responder `target` answered in it for `account` (see
    /// [`account_key`]), oldest first: each question with its answer. Only they go back to
    /// Work IQ, as the context of a question that goes on from them (see [`context`]).
    pub fn workiq_turns(&self, target: &str, account: &str) -> Vec<(&str, &str)> {
        self.seen_by(&context::Responder::WorkIq { target, account })
            .turns
            .iter()
            .map(|turn| (turn.question, turn.answer))
            .collect()
    }

    /// Whether Work IQ responder `target` answered task `task` in it for `account`.
    pub fn answered_for(&self, task: u64, target: &str, account: &str) -> bool {
        self.messages.iter().any(|m| {
            m.role == Role::Answer
                && m.ended.is_none()
                && m.task == Some(task)
                && m.by.as_deref() == Some(target)
                && m.account.as_deref() == Some(account)
        })
    }

    /// Whether Work IQ responder `target` answered in it for another account than
    /// `account`: its turns stay with that account.
    pub fn answered_for_another(&self, target: &str, account: &str) -> bool {
        self.messages.iter().any(|m| {
            m.role == Role::Answer
                && m.by.as_deref() == Some(target)
                && m.account.as_deref().is_some_and(|a| a != account)
        })
    }

    /// When a retention of `days` deletes it: `days` after it was last active, or archived if
    /// that came first, and never sooner than `days` after the owner last brought it back;
    /// none while it is pinned.
    pub fn retention_due(&self, days: u32) -> Option<u64> {
        if self.pinned {
            return None;
        }
        let active = self.last_activity_ms();
        let since = self.archived_ms.map_or(active, |at| at.min(active));
        let since = since.max(self.restored_ms.unwrap_or_default());
        Some(since.saturating_add(u64::from(days) * DAY_MS))
    }

    /// The owner's question asked as task `task`, and the answer it got, when it got one.
    pub fn turn(&self, task: u64) -> Option<(&Message, &Message)> {
        let (at, answer) =
            self.messages.iter().enumerate().rev().find(|(_, m)| {
                m.role == Role::Answer && m.ended.is_none() && m.task == Some(task)
            })?;
        let (_, question) = self.question_before(at, task)?;
        Some((question, answer))
    }

    /// Adds `actions`, the next steps an answer offers; past [`MAX_KEPT`], the oldest that
    /// aren't being made go.
    pub fn add_actions(&mut self, actions: Vec<Action>) {
        self.actions.extend(actions);
        while self.actions.len() > MAX_KEPT {
            let Some(oldest) = self.actions.iter().position(|a| a.state != Status::Making) else {
                break;
            };
            self.actions.remove(oldest);
        }
    }

    /// Adds `actions`, the next steps an answer offers through the owner's other tools; past
    /// [`MAX_KEPT`], the oldest that aren't being made go.
    pub fn add_tool_actions(&mut self, actions: Vec<ToolAction>) {
        self.tool_actions.extend(actions);
        while self.tool_actions.len() > MAX_KEPT {
            let Some(oldest) = self
                .tool_actions
                .iter()
                .position(|a| a.state != Status::Making)
            else {
                break;
            };
            self.tool_actions.remove(oldest);
        }
    }

    /// Whether `action` can still be made here: the conversation is at hand, and wasn't
    /// archived or deleted since the action was proposed (then brought back).
    pub fn still_offers(&self, action: &Action) -> bool {
        self.still_offers_since(action.proposed_ms)
    }

    /// Whether an action proposed at `proposed_ms` can still be made here (see
    /// [`Conversation::still_offers`]).
    pub fn still_offers_since(&self, proposed_ms: u64) -> bool {
        self.archived_ms.is_none()
            && self.deleted_ms.is_none()
            && self
                .restored_ms
                .is_none_or(|restored| restored < proposed_ms)
    }
}

/// Why earlier turns of a conversation stay out of a question's context, as its notes say (see
/// [`context::Why`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Withheld {
    /// Other responders answered them.
    Others,
    /// Other responders answered them, and some hold Microsoft 365 content.
    M365,
}

impl Withheld {
    /// What the question's context says of them.
    pub fn said(self) -> &'static str {
        match self {
            Self::Others => {
                "Earlier turns of this conversation were withheld: another responder answered \
                 them."
            }
            Self::M365 => {
                "Earlier turns of this conversation were withheld: they hold Microsoft 365 \
                 content from another responder."
            }
        }
    }
}

impl Shelved for Conversation {
    fn id(&self) -> &str {
        &self.id
    }

    fn pinned(&self) -> bool {
        self.pinned
    }

    fn set_pinned(&mut self, pinned: bool) {
        self.pinned = pinned;
    }

    fn archived_ms(&self) -> Option<u64> {
        self.archived_ms
    }

    fn set_archived_ms(&mut self, at: Option<u64>) {
        self.archived_ms = at;
    }

    fn deleted_ms(&self) -> Option<u64> {
        self.deleted_ms
    }

    fn set_deleted_ms(&mut self, at: Option<u64>) {
        self.deleted_ms = at;
    }

    /// Lists show the latest active first.
    fn updated_ms(&self) -> u64 {
        self.last_activity_ms()
    }

    fn last_activity_ms(&self) -> u64 {
        Conversation::last_activity_ms(self)
    }

    fn restored(&mut self, now_ms: u64) {
        self.restored_ms = Some(now_ms);
    }

    fn continued_in(&self) -> Option<&str> {
        self.continued_in.as_deref()
    }

    fn continue_in(&mut self, next: &str) {
        self.continued_in = Some(next.to_owned());
    }

    fn load(shelf: &Path, id: &str) -> Result<Option<Self>> {
        folder::load(shelf, id)
    }

    /// Saves it, then updates the search index (see [`index::saved`]), which never fails the
    /// save.
    fn save(&mut self, shelf: &Path) -> Result<()> {
        let whole = self.stored.rewrite;
        folder::save(self, shelf)?;
        index::saved(shelf, self, whole);
        Ok(())
    }

    /// Moves it, then updates the search index (see [`index::saved`]): a deleted one's rows go,
    /// one brought back is indexed again.
    fn shelve(&mut self, from: &Path, to: &Path) -> Result<()> {
        let whole = self.stored.rewrite;
        folder::shelve(self, from, to)?;
        index::saved(to, self, whole);
        Ok(())
    }

    fn unkeep(shelf: &Path, id: &str) -> Result<bool> {
        let removed = folder::remove(shelf, id)?;
        index::unkept(shelf, id);
        Ok(removed)
    }

    fn is_kept(shelf: &Path, id: &str) -> bool {
        folder::is_kept(shelf, id)
    }

    fn kept_ids(shelf: &Path) -> Result<Vec<String>> {
        folder::ids(shelf)
    }
}

/// A conversation a search found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Found {
    pub conversation: Summary,
    /// Its title has what was searched.
    pub in_title: bool,
    /// How many of its messages have it.
    pub messages: usize,
    /// The latest of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest: Option<FoundMessage>,
}

/// A message a search found: when it was written, by whom, and its words around what was
/// found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FoundMessage {
    pub at_ms: u64,
    pub role: Role,
    pub snippet: String,
}

/// What the owner sets of how conversations are kept.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Deletes the conversations archived or untouched for this many days (see
    /// [`Conversation::retention_due`]), pinned ones aside; none (the default): they are
    /// kept until the owner deletes them.
    pub retention_days: Option<u32>,
    /// The most tokens the context of a question asked in a conversation may take (see
    /// [`context::Budget`]); none (the default): [`context::DEFAULT_CAP`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u32>,
    /// How many characters of items a conversation's working memory may hold (see
    /// [`memory`]); none (the default): [`memory::DEFAULT_CHARS`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_chars: Option<u32>,
    /// The light model on this agent that updates each conversation's working memory after its
    /// answers (see [`memory::update`]); none (the default): the memory isn't updated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_model: Option<memory::update::Light>,
    /// The local embedding model whose vectors recall fuses with bm25 (see [`embed`]); none
    /// (the default): recall reads bm25 alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embedding_model: Option<embed::Local>,
}

impl Settings {
    fn check(&self) -> Result<()> {
        if let Some(days) = self.retention_days
            && !(1..=MAX_RETENTION_DAYS).contains(&days)
        {
            bail!("the retention must be from 1 to {MAX_RETENTION_DAYS} days, not {days}");
        }
        if let Some(tokens) = self.context_tokens
            && !(context::MIN_CAP..=context::MAX_CAP).contains(&tokens)
        {
            bail!(
                "the context limit must be from {} to {} tokens, not {tokens}",
                context::MIN_CAP,
                context::MAX_CAP
            );
        }
        if let Some(chars) = self.memory_chars
            && !(memory::MIN_CHARS..=memory::MAX_CHARS).contains(&chars)
        {
            bail!(
                "the working memory's limit must be from {} to {} characters, not {chars}",
                memory::MIN_CHARS,
                memory::MAX_CHARS
            );
        }
        if let Some(light) = &self.memory_model {
            light.check()?;
        }
        if let Some(local) = &self.embedding_model {
            local.check()?;
        }
        Ok(())
    }

    /// The most tokens the context of a question may take: the owner's limit, else
    /// [`context::DEFAULT_CAP`].
    pub fn context_cap(&self) -> u32 {
        self.context_tokens.unwrap_or(context::DEFAULT_CAP)
    }

    /// The most characters of items a conversation's working memory may hold: the owner's
    /// limit, else [`memory::DEFAULT_CHARS`].
    pub fn memory_cap(&self) -> u32 {
        self.memory_chars.unwrap_or(memory::DEFAULT_CHARS)
    }

    /// Keep an unset limit distinct from an explicit choice of today's default.
    pub(crate) fn history_values(&self) -> Values {
        Values::from([
            (
                "chat.memory_model".into(),
                serde_json::json!(self.memory_model),
            ),
            (
                "chat.memory_chars".into(),
                serde_json::json!(self.memory_chars),
            ),
        ])
    }

    /// These settings, with the ones `changes` (a JSON object) names changed; the others as
    /// they were. Refused when `changes` isn't an object, names a setting there isn't, or sets
    /// one out of its range.
    pub fn changed(self, changes: serde_json::Value) -> Result<Self> {
        let serde_json::Value::Object(changes) = changes else {
            bail!("the settings to change must be a JSON object");
        };
        // Negative and oversized numbers would otherwise get only a serde type error.
        if let Some(chars) = changes.get("memory_chars")
            && !chars.is_null()
            && chars.as_u64().is_none_or(|n| n > u64::from(u32::MAX))
        {
            bail!(
                "the working memory's limit must be from {} to {} characters",
                memory::MIN_CHARS,
                memory::MAX_CHARS
            );
        }
        let mut settings = serde_json::to_value(self)?;
        if let Some(fields) = settings.as_object_mut() {
            fields.extend(changes);
        }
        let settings: Self = serde_json::from_value(settings)?;
        settings.check()?;
        Ok(settings)
    }
}

/// The owner's settings file, in the profile's `chats` folder.
pub const SETTINGS: &str = "settings.json";

/// The owner's settings kept in `dir`, a profile's `chats` folder: the defaults until they
/// change them.
pub fn settings_in(dir: &Path) -> Result<Settings> {
    let path = dir.join(SETTINGS);
    match std::fs::read(&path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Writes the audit line saying what became of conversation `id`, naming only its id, in
/// the audit log at `log`.
fn record(log: &Path, id: &str, event: ConversationEvent, why: Option<ConversationWhy>) {
    AuditLog::new(log.to_owned()).record_conversation(ConversationRecord {
        ts_ms: 0,
        conversation: event,
        id: id.to_owned(),
        why,
    });
}

/// A profile's chat conversations, on the shelves of its `chats` folder.
pub struct Conversations {
    dir: PathBuf,
    shelves: Shelves<Conversation>,
    /// The audit log their archiving, deleting and purging go in.
    audit: PathBuf,
}

/// What asking in a conversation did (see [`Conversations::ask_with`]).
#[derive(Debug, Clone)]
pub struct Asked {
    /// The conversation the question is in: the one asked in, or the one that continues it.
    pub conversation: Conversation,
    /// The question was added; not when one of them had its id already.
    pub added: bool,
    /// Another conversation, archived to make room for the one that continues it.
    pub archived: Option<String>,
}

impl Conversations {
    pub fn of(profile: &Profile) -> Self {
        Self::in_dir(profile.dir.join("chats"), profile.audit_path())
    }

    /// The conversations kept in `dir`, writing their audit lines in the audit log at
    /// `audit`.
    pub fn in_dir(dir: PathBuf, audit: PathBuf) -> Self {
        let log = audit.clone();
        let shelves = Shelves::new(dir.clone(), &KEPT).telling(move |id, moved| {
            let (event, why) = match moved {
                Moved::ArchivedForRoom => {
                    (ConversationEvent::Archived, Some(ConversationWhy::Room))
                }
                Moved::Purged => (ConversationEvent::Purged, None),
            };
            record(&log, id, event, why);
        });
        Self {
            dir,
            shelves,
            audit,
        }
    }

    /// The conversations at hand, the latest active first. A file that can't be read is left
    /// out.
    pub fn list(&self) -> Result<Vec<Conversation>> {
        self.shelves.list()
    }

    /// The archived conversations, the latest active first.
    pub fn archived(&self) -> Result<Vec<Conversation>> {
        self.shelves.archived()
    }

    /// Conversation `id`, at hand or archived.
    pub fn get(&self, id: &str) -> Result<Option<Conversation>> {
        self.shelves.get(id)
    }

    /// The images sent with conversation `id`'s questions, beside it, owner-only like it:
    /// they go when it is purged.
    pub fn images(&self, id: &str) -> Result<ImageStore> {
        self.shelves.images(id)
    }

    /// How conversations are kept, as of `now_ms` (forgetting the deleted ones that can't be
    /// brought back any more).
    pub fn kept(&self, now_ms: u64) -> Result<Kept> {
        self.shelves.kept(now_ms)
    }

    /// Whether a conversation could be started now (see [`Conversations::start`]); refused,
    /// saying why, when it couldn't.
    pub fn check_room(&self, busy: impl Fn(&str) -> bool) -> Result<()> {
        self.shelves.check_room(busy)
    }

    /// Starts a conversation with `with`, empty until its first question. When
    /// [`MAX_AT_HAND`] are at hand, the one least recently active that isn't pinned or
    /// answering (`busy`) is archived to make room; refused when none can be, or
    /// [`MAX_ARCHIVED`] are archived already. Returns it, and the id of the one archived.
    pub fn start(
        &self,
        with: With,
        now_ms: u64,
        busy: impl Fn(&str) -> bool,
    ) -> Result<(Conversation, Option<String>)> {
        self.shelves
            .start(|id| Conversation::new(id, with, now_ms), now_ms, busy)
    }

    /// Adds the owner's `question` for `with` to conversation `id`, at hand (see
    /// [`Conversations::ask_with`]), with the `images` sent with it; returns the conversation it
    /// is in, none if there is no such conversation at hand.
    pub fn ask(
        &self,
        id: &str,
        with: With,
        question: Message,
        images: &[NewImage],
    ) -> Result<Option<Conversation>> {
        let asked = self.ask_with(id, with, question, images, &[], |_| false)?;
        Ok(asked.map(|asked| asked.conversation))
    }

    /// Adds the owner's `question` for `with` to conversation `id`, at hand (see
    /// [`Conversation::ask`]), with the `images` sent with it kept beside it by its place, and
    /// the text of the documents, topics and links attached to it (#1840, see
    /// [`crate::attachments`]) beside its images, what is told of them (never their text) with
    /// it: they go when it is purged, as its images do. A question whose id (see
    /// [`Message::with_id`]) one of them has already isn't added again, even when two asks race:
    /// both are made under the folder's lock. Past its soft limit (see
    /// [`Conversation::past_soft_limit`]), it goes on in the conversation that continues it,
    /// made then (which may archive one not `busy` to make room, as
    /// [`Conversations::start`] does). None if there is no such conversation at hand.
    pub fn ask_with(
        &self,
        id: &str,
        with: With,
        question: Message,
        images: &[NewImage],
        attached: &[crate::attachments::AttachedText],
        busy: impl Fn(&str) -> bool,
    ) -> Result<Option<Asked>> {
        let mut question = question;
        if question.id.is_empty() {
            question.id = new_message_id(question.at_ms);
        }
        let asked_id = question.id.clone();
        let at = question.at_ms;
        let asked = self.shelves.update_or_continue(
            id,
            |conversation| conversation.past_soft_limit() && !conversation.has_message(&asked_id),
            |id, from| Conversation::continuing(id, from, at),
            |conversation| {
                if conversation.has_message(&question.id) {
                    return Ok(false);
                }
                if !images.is_empty() || !attached.is_empty() {
                    let place = conversation.messages.len().to_string();
                    question.images = self
                        .images(&conversation.id)?
                        .save_with(&place, images, attached)?;
                    question.attachments = crate::attachments::told(attached);
                }
                Ok(conversation.ask(with, question))
            },
            at,
            busy,
        )?;
        Ok(asked.map(|(conversation, added, archived)| Asked {
            conversation,
            added,
            archived,
        }))
    }

    /// Where message `message` (its id) is kept: in `from`, else in the conversations that go on
    /// from it past its soft limit (see [`Conversation::continued_in`]), at hand or archived, as
    /// [`Conversations::ask_with`] follows them. That conversation's id and the message's task.
    pub fn find_message(
        &self,
        from: &Conversation,
        message: &str,
    ) -> Result<Option<(String, Option<u64>)>> {
        let found = |c: &Conversation| {
            c.messages
                .iter()
                .find(|m| !message.is_empty() && m.id == message)
                .map(|m| (c.id.clone(), m.task))
        };
        if let Some(found) = found(from) {
            return Ok(Some(found));
        }
        let mut seen = HashSet::from([from.id.clone()]);
        let mut next = from.continued_in.clone();
        while let Some(id) = next.filter(|id| is_id(id) && seen.insert(id.clone())) {
            let Some(conversation) = self.get(&id)? else {
                break;
            };
            if let Some(found) = found(&conversation) {
                return Ok(Some(found));
            }
            next = conversation.continued_in;
        }
        Ok(None)
    }

    /// Keeps in conversation `id` (at hand or archived) how the question asked as task
    /// `message.task` ended (see [`Conversation::answered`]). Returns it and whether it was
    /// added; none if there is no such conversation.
    pub fn answered(&self, id: &str, message: Message) -> Result<Option<(Conversation, bool)>> {
        self.shelves
            .update_any(id, |conversation| Ok(conversation.answered(message)))
    }

    /// Appends `receipt` to conversation `id`'s receipts (see [`receipts`]), at hand or
    /// archived, under the folder's lock; nothing before it is written. Whether it was kept:
    /// not when there is no such conversation, or it is still kept as one file, as before
    /// #2064 (its first new message splits it into its folder).
    pub fn keep_receipt(&self, id: &str, receipt: &receipts::Receipt) -> Result<bool> {
        let _lock = self.shelves.lock()?;
        let Some(folder) = self.folder_of(id)? else {
            return Ok(false);
        };
        receipts::append(&folder.join(receipts::RECEIPTS), receipt)?;
        Ok(true)
    }

    /// The receipts of conversation `id`, at hand or archived, oldest first (see
    /// [`receipts::read`]); none when it has none.
    pub fn receipts(&self, id: &str) -> Result<Vec<receipts::Receipt>> {
        match self.folder_of(id)? {
            Some(folder) => receipts::read(&folder.join(receipts::RECEIPTS)),
            None => Ok(Vec::new()),
        }
    }

    /// The folder conversation `id` is kept in, at hand or archived.
    fn folder_of(&self, id: &str) -> Result<Option<PathBuf>> {
        Ok(self
            .shelves
            .shelf_of(id)?
            .and_then(|shelf| folder::split(&shelf, id)))
    }

    /// The working memory of conversation `id`, at hand or archived, as last saved (see
    /// [`memory::read`]): missing when it has none, or isn't kept in a folder of its own yet.
    /// Never fails: what can't be read is [`memory::Loaded::Corrupt`], saying why.
    pub fn memory(&self, id: &str) -> memory::Loaded {
        match self.folder_of(id) {
            Ok(Some(folder)) => memory::read(&folder.join(memory::MEMORY)),
            Ok(None) => memory::Loaded::Missing,
            Err(e) => memory::Loaded::Corrupt {
                why: format!("finding conversation {id}'s folder: {e:#}"),
            },
        }
    }

    /// Saves `patch` to conversation `id`'s working memory (see [`memory::commit_with`]), at
    /// hand or archived, under the folder's lock, so no other save comes between its read and
    /// its write, recording the messages `left_out` of it, within `cap` characters. What it did
    /// and what keeping it within `cap` did; none when there is no such conversation, or it
    /// isn't kept in a folder of its own yet.
    pub fn commit_memory(
        &self,
        id: &str,
        patch: &memory::Patch,
        left_out: &[memory::LeftOut],
        cap: u32,
    ) -> Result<Option<(memory::Commit, memory::Fitted)>> {
        let _lock = self.shelves.lock()?;
        let Some(folder) = self.folder_of(id)? else {
            return Ok(None);
        };
        memory::commit_with(&folder.join(memory::MEMORY), patch, left_out, cap).map(Some)
    }

    /// Replaces conversation `id`'s working memory with `rebuilt`, made anew from its turn log,
    /// only while the memory is still as the rebuild found it, `base` (see
    /// [`memory::replace`]), within `cap` characters, under the folder's lock. What it did and
    /// what keeping it within `cap` did; none when there is no such conversation, or it isn't
    /// kept in a folder of its own yet.
    pub fn replace_memory(
        &self,
        id: &str,
        base: memory::Base,
        rebuilt: memory::Memory,
        cap: u32,
    ) -> Result<Option<(memory::Commit, memory::Fitted)>> {
        let _lock = self.shelves.lock()?;
        let Some(folder) = self.folder_of(id)? else {
            return Ok(None);
        };
        memory::replace(&folder.join(memory::MEMORY), base, rebuilt, cap).map(Some)
    }

    /// The owner edits their message `message` in conversation `id`, at hand or archived, to
    /// say `text` (see [`Conversation::edit_message`]); its working memory is marked to be
    /// rebuilt from the turn log (see [`memory::mark`]). None when there is no such
    /// conversation; refused when it has no such message of the owner's.
    pub fn edit_message(
        &self,
        id: &str,
        message: &str,
        text: &str,
        now_ms: u64,
    ) -> Result<Option<Conversation>> {
        let edited = self.shelves.update_any(id, |conversation| {
            conversation.edit_message(message, text, now_ms)?;
            self.mark_memory(id, memory::Rebuild::Edited, message)
        })?;
        Ok(edited.map(|(conversation, ())| conversation))
    }

    /// The owner deletes message `message` of conversation `id`, at hand or archived (see
    /// [`Conversation::delete_message`]), with its images. Each item of its working memory
    /// that cites it goes at once, and the memory is marked to be rebuilt from the turn log
    /// (see [`memory::mark`]). None when there is no such conversation; refused when it has no
    /// such message.
    pub fn delete_message(
        &self,
        id: &str,
        message: &str,
        now_ms: u64,
    ) -> Result<Option<Conversation>> {
        let deleted = self.shelves.update_any(id, |conversation| {
            let seq = conversation.delete_message(message, now_ms)?;
            self.images(id)?.remove(&seq.to_string())?;
            self.mark_memory(id, memory::Rebuild::Deleted, message)
        })?;
        Ok(deleted.map(|(conversation, ())| conversation))
    }

    /// Marks conversation `id`'s working memory to be rebuilt, as `why` says, for message
    /// `message` (see [`memory::mark`]); the caller holds the folder's lock.
    fn mark_memory(&self, id: &str, why: memory::Rebuild, message: &str) -> Result<()> {
        if let Some(folder) = self.folder_of(id)? {
            memory::mark(&folder.join(memory::MEMORY), why, message)?;
        }
        Ok(())
    }

    /// Appends `record`, what an update of conversation `id`'s working memory did, to its
    /// local log of them (see [`memory::update::UPDATES`]), under the folder's lock. Whether
    /// it was kept: not when there is no such conversation, or it isn't kept in a folder of its
    /// own yet. Never sent to a peer.
    pub fn record_memory_update(&self, id: &str, record: &memory::update::Record) -> Result<bool> {
        let _lock = self.shelves.lock()?;
        let Some(folder) = self.folder_of(id)? else {
            return Ok(false);
        };
        receipts::append_line(&folder.join(memory::update::UPDATES), record)?;
        Ok(true)
    }

    /// What the updates of conversation `id`'s working memory did, oldest first (see
    /// [`Conversations::record_memory_update`]); none when it has none.
    pub fn memory_updates(&self, id: &str) -> Result<Vec<memory::update::Record>> {
        match self.folder_of(id)? {
            Some(folder) => receipts::read_lines(&folder.join(memory::update::UPDATES)),
            None => Ok(Vec::new()),
        }
    }

    /// Changes conversation `id`, only at hand, with `change` under the folder's lock, and
    /// saves it unless `change` fails. Returns it and what `change` returned; none if there is
    /// no such conversation at hand. Its actions change so (see [`crate::chat_actions`]): an
    /// archived or deleted conversation's can't be made.
    pub fn update_at_hand<V>(
        &self,
        id: &str,
        change: impl FnOnce(&mut Conversation) -> Result<V>,
    ) -> Result<Option<(Conversation, V)>> {
        self.shelves.update(id, change)
    }

    /// As [`Conversations::update_at_hand`], for one at hand or archived: how an action that
    /// was being made ended is kept, wherever its conversation went meanwhile.
    pub fn update_kept<V>(
        &self,
        id: &str,
        change: impl FnOnce(&mut Conversation) -> Result<V>,
    ) -> Result<Option<(Conversation, V)>> {
        self.shelves.update_any(id, change)
    }

    /// Keeps a private `message` to `members` (their keys, sorted, this agent's among them)
    /// in their conversation: the latest active at hand, else archived (an archived one comes
    /// back at hand when room can be made), else a new one. Past its soft limit (see
    /// [`Conversation::past_soft_limit`]), it goes on in a new one that continues it. Returns
    /// it, and the id of another one archived to make room.
    pub fn keep_private(
        &self,
        members: Vec<String>,
        message: Message,
        now_ms: u64,
        busy: impl Fn(&str) -> bool,
    ) -> Result<(Conversation, Option<String>)> {
        let with = With::Private { members };
        let (conversation, (), archived) = self.shelves.change_or_start(
            |conversation| conversation.with == with,
            Conversation::past_soft_limit,
            |id, from| match from {
                Some(from) => Conversation::continuing(id, from, now_ms),
                None => Conversation::new(id, with.clone(), now_ms),
            },
            |conversation| {
                conversation.private_message(message);
                Ok(())
            },
            now_ms,
            busy,
        )?;
        Ok((conversation, archived))
    }

    /// The conversation at hand that asked task `task`.
    pub fn with_task(&self, task: u64) -> Result<Option<Conversation>> {
        Ok(self
            .list()?
            .into_iter()
            .find(|conversation| conversation.messages.iter().any(|m| m.task == Some(task))))
    }

    /// Deletes conversation `id` (at hand or archived) at `now_ms`, writing its audit line:
    /// it can be brought back for [`UNDO_MS`] (see [`Conversations::undelete`]). Whether
    /// there was one.
    pub fn delete(&self, id: &str, now_ms: u64) -> Result<bool> {
        let deleted = self.shelves.delete(id, now_ms)?;
        if deleted {
            record(&self.audit, id, ConversationEvent::Deleted, None);
        }
        Ok(deleted)
    }

    /// Brings conversation `id` back where it was, if it was deleted less than [`UNDO_MS`]
    /// before `now_ms`; at hand, that may archive another (see [`Conversations::start`]).
    /// Returns it and the id of the one archived; none if it can't be brought back.
    pub fn undelete(
        &self,
        id: &str,
        now_ms: u64,
        busy: impl Fn(&str) -> bool,
    ) -> Result<Option<(Conversation, Option<String>)>> {
        self.shelves.undelete(id, now_ms, busy)
    }

    /// Archives conversation `id`, writing its audit line (refused while an answer is coming
    /// in it, `busy`), or brings an archived one back at hand, which may archive another (see
    /// [`Conversations::start`]). Returns it and the id of the other one archived; none if
    /// there is no such conversation.
    pub fn set_archived(
        &self,
        id: &str,
        archived: bool,
        now_ms: u64,
        busy: impl Fn(&str) -> bool,
    ) -> Result<Option<(Conversation, Option<String>)>> {
        let moved = self.shelves.set_archived(id, archived, now_ms, busy)?;
        if archived && moved.is_some() {
            record(&self.audit, id, ConversationEvent::Archived, None);
        }
        Ok(moved)
    }

    /// Renames conversation `id` (at hand or archived), as the owner asks (one line of at
    /// most 80 characters, secrets redacted); none if there is no such conversation.
    pub fn rename(&self, id: &str, title: &str) -> Result<Option<Conversation>> {
        let title = redact(&check_title(title)?).0;
        let renamed = self.shelves.update_any(id, |conversation| {
            conversation.title = title;
            conversation.named_by = NamedBy::Owner;
            Ok(())
        })?;
        Ok(renamed.map(|(conversation, ())| conversation))
    }

    /// Pins conversation `id`, so it is never archived to make room nor deleted by the
    /// retention, or unpins it; refused when it is archived. None if there is no such
    /// conversation.
    pub fn pin(&self, id: &str, pinned: bool) -> Result<Option<Conversation>> {
        self.shelves.pin(id, pinned)
    }

    /// The conversations, at hand and archived, whose title or messages have every word of
    /// `query` (see [`check_query`]), each as the start of a word, whatever its case; the latest
    /// active first. It reads the search index (see [`index::Index::found`]), not every
    /// conversation's files: only those that changed since they were indexed.
    pub fn search(&self, query: &str) -> Result<Vec<Found>> {
        self.index().found(query)
    }

    /// The search index of these conversations, `index.db` in their folder (see [`index`]).
    pub fn index(&self) -> index::Index {
        index::Index::in_dir(&self.dir)
    }

    /// Forgets, with their images and an audit line each, the deleted conversations that
    /// can't be brought back any more as of `now_ms`; returns when the first of those left
    /// can't be (none when none is left).
    pub fn purge_deleted(&self, now_ms: u64) -> Result<Option<u64>> {
        self.shelves.purge_deleted(now_ms)
    }

    fn settings_path(&self) -> PathBuf {
        self.dir.join(SETTINGS)
    }

    /// The owner's settings: the defaults (no retention) until they change them.
    pub fn settings(&self) -> Result<Settings> {
        settings_in(&self.dir)
    }

    /// Saves `settings`, refused when a setting is out of its range.
    pub fn set_settings(&self, settings: Settings) -> Result<Settings> {
        settings.check()?;
        self.update_settings(&Origin::automatic(), |_| Ok(settings))
    }

    /// Changes the settings `changes` (a JSON object) names, under the folder's lock, keeping
    /// the others (see [`Settings::changed`]).
    pub fn change_settings(&self, changes: serde_json::Value) -> Result<Settings> {
        self.update_settings(&Origin::automatic(), |settings| settings.changed(changes))
    }

    /// Record memory settings in save order, still holding the chat folder's lock.
    pub(crate) fn update_settings(
        &self,
        origin: &Origin,
        change: impl FnOnce(Settings) -> Result<Settings>,
    ) -> Result<Settings> {
        let _lock = self.shelves.lock()?;
        let dir = self.dir.parent().context("the chat folder has no parent")?;
        let current = self.settings()?;
        let before = current.history_values();
        let settings = change(current)?;
        write_atomic_private(
            &self.settings_path(),
            &serde_json::to_vec_pretty(&settings)?,
        )?;
        settings_history::record(dir, origin, &before, &settings.history_values());
        Ok(settings)
    }

    /// Whether the retention of `days` deletes `conversation` as of `now_ms`.
    fn due(conversation: &Conversation, days: u32, now_ms: u64) -> bool {
        conversation
            .retention_due(days)
            .is_some_and(|due| due <= now_ms)
    }

    /// How many conversations, at hand and archived, a retention of `days` would delete as of
    /// `now_ms`, those answering (`busy`) aside.
    pub fn due_count(&self, days: u32, now_ms: u64, busy: impl Fn(&str) -> bool) -> Result<usize> {
        let mut count = 0;
        for conversations in [self.list()?, self.archived()?] {
            count += conversations
                .iter()
                .filter(|c| !busy(&c.id) && Self::due(c, days, now_ms))
                .count();
        }
        Ok(count)
    }

    /// Deletes, as the owner's retention says, the conversations archived or untouched for
    /// its days as of `now_ms` (pinned ones and those answering, `busy`, aside), each with an
    /// audit line saying so; they can be brought back for [`UNDO_MS`]. Returns their ids;
    /// none without a retention.
    pub fn sweep(&self, now_ms: u64, busy: impl Fn(&str) -> bool) -> Result<Vec<String>> {
        let Some(days) = self.settings()?.retention_days else {
            return Ok(Vec::new());
        };
        let deleted = self.shelves.delete_where(now_ms, |conversation| {
            !busy(&conversation.id) && Self::due(conversation, days, now_ms)
        })?;
        for id in &deleted {
            record(
                &self.audit,
                id,
                ConversationEvent::Deleted,
                Some(ConversationWhy::Retention),
            );
        }
        Ok(deleted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::AuditRecord;
    use crate::images::tests::png;
    use serde_json::json;

    fn store(dir: &Path) -> Conversations {
        Conversations::in_dir(dir.join("chats"), dir.join("audit.jsonl"))
    }

    fn local() -> With {
        With::Ask {
            target: "local".to_owned(),
            name: "this agent".to_owned(),
        }
    }

    fn workiq() -> With {
        With::Ask {
            target: "workiq".to_owned(),
            name: "Microsoft 365 Copilot".to_owned(),
        }
    }

    /// A new conversation with this agent, where `question` was asked as task `task` at `at`
    /// and answered `answer` a moment later.
    fn asked(
        store: &Conversations,
        question: &str,
        answer: &str,
        task: u64,
        at: u64,
    ) -> Conversation {
        let (conversation, _) = store.start(local(), at, |_| false).unwrap();
        let question = Message::question(question, task, at);
        store
            .ask(&conversation.id, local(), question, &[])
            .unwrap()
            .unwrap();
        let answer = Message::answer("local", answer, task, at + 1);
        store.answered(&conversation.id, answer).unwrap().unwrap().0
    }

    /// The conversations' audit records, and the audit log as written.
    fn audit(dir: &Path) -> (Vec<ConversationRecord>, String) {
        let path = dir.join("audit.jsonl");
        let records = AuditLog::read_records(&path, 1_000)
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                AuditRecord::Conversation(record) => Some(record),
                _ => None,
            })
            .collect();
        (records, std::fs::read_to_string(&path).unwrap_or_default())
    }

    /// A conversation is kept in an owner-only file with its secrets redacted, and after a
    /// restart (another store on the same folder) it is listed, read whole and goes on: a
    /// Work IQ question in it gets back the turns that responder answered there for the same
    /// account, and no others.
    #[test]
    fn a_conversation_survives_a_restart_and_goes_on_from_its_earlier_turns() {
        let dir = tempfile::tempdir().unwrap();
        let secret = format!("ghp_{}", "a1B2".repeat(9));
        let id = {
            let store = store(dir.path());
            let (conversation, _) = store.start(workiq(), 1, |_| false).unwrap();
            let question = Message::question(&format!("Why did the launch move? {secret}"), 7, 2);
            store
                .ask(&conversation.id, workiq(), question, &[])
                .unwrap()
                .unwrap();
            let answer = Message::answer("workiq", "It moved to May.", 7, 3)
                .with_sources(&[], 1)
                .for_account("acct".to_owned());
            store.answered(&conversation.id, answer).unwrap().unwrap();
            conversation.id
        };
        let folder = dir.path().join("chats").join(&id);
        let file = std::fs::read_to_string(folder.join("turns.jsonl")).unwrap()
            + &std::fs::read_to_string(folder.join("meta.json")).unwrap();
        assert!(
            !file.contains(&secret) && file.contains("[REDACTED"),
            "{file}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for path in [
                folder.join("turns.jsonl"),
                folder.join("meta.json"),
                folder.clone(),
                dir.path().join("chats"),
            ] {
                let mode = std::fs::metadata(&path).unwrap().permissions().mode();
                assert_eq!(mode & 0o077, 0, "{}: {mode:o}", path.display());
            }
        }

        // The agent restarted: another store reads the same folder.
        let store = store(dir.path());
        assert_eq!(store.list().unwrap().len(), 1);
        let kept = store.get(&id).unwrap().unwrap();
        assert_eq!(kept.messages.len(), 2);
        assert_eq!(
            kept.title,
            "Why did the launch move? [REDACTED:github-token]"
        );
        assert_eq!(
            (kept.summary().last_activity_ms, kept.m365, kept.named_by),
            (3, true, NamedBy::Answer)
        );
        let question = kept.messages[0].text.as_str();
        assert_eq!(
            kept.workiq_turns("workiq", "acct"),
            [(question, "It moved to May.")]
        );
        assert!(kept.workiq_turns("workiq", "another").is_empty());
        assert!(kept.workiq_turns("workiq:sales:1", "acct").is_empty());
        assert!(kept.answered_for(7, "workiq", "acct"));
        assert!(kept.answered_for_another("workiq", "another"));
        assert!(!kept.answered_for_another("workiq", "acct"));

        // It goes on: the next question and its answer join it.
        let next = Message::question("Who moved it?", 8, 10);
        store.ask(&id, workiq(), next, &[]).unwrap().unwrap();
        let answer =
            Message::answer("workiq", "The launch team.", 8, 11).for_account("acct".into());
        let (kept, added) = store.answered(&id, answer.clone()).unwrap().unwrap();
        assert!(added);
        assert!(
            !store.answered(&id, answer).unwrap().unwrap().1,
            "kept once"
        );
        assert_eq!(kept.workiq_turns("workiq", "acct").len(), 2);
        assert_eq!(store.with_task(8).unwrap().unwrap().id, id);
        assert_eq!(store.list().unwrap()[0].messages.len(), 4);

        // A question the agent stopped before answering waits for word of how it ended; a
        // task's id used again after a crash starts a turn of its own.
        let stopped = Message::question("And the budget?", 9, 20);
        store.ask(&id, workiq(), stopped, &[]).unwrap().unwrap();
        assert_eq!(store.get(&id).unwrap().unwrap().unanswered(), [9]);
        let why = Message::ended("workiq", Ended::Cancelled, "The agent stopped.", 9, 21);
        store.answered(&id, why).unwrap().unwrap();
        let again = Message::question("Who moved it again?", 8, 30);
        store.ask(&id, workiq(), again, &[]).unwrap().unwrap();
        let answer = Message::answer("workiq", "Nobody.", 8, 31).for_account("acct".into());
        let (kept, added) = store.answered(&id, answer).unwrap().unwrap();
        assert!(added && kept.unanswered().is_empty(), "{kept:?}");
        let turns = kept.workiq_turns("workiq", "acct");
        assert_eq!(turns.len(), 3);
        assert_eq!(turns[1], ("Who moved it?", "The launch team."));
        assert_eq!(turns[2], ("Who moved it again?", "Nobody."));
    }

    /// Ask an agent with peer `target`, by its key.
    fn peer_asked(target: &str) -> With {
        With::Ask {
            target: target.to_owned(),
            name: "a peer".to_owned(),
        }
    }

    /// What a question to peer `key` asked in `conversation` carries of it, within `budget`.
    fn to_peer(
        conversation: &Conversation,
        key: &str,
        question: &str,
        budget: context::Budget,
    ) -> context::Pack {
        let peer = context::Responder::Peer { key };
        conversation.pack(&peer, question, budget, &context::Extras::default())
    }

    /// The budget of a responder whose window isn't known, with the default limit.
    fn fallback() -> context::Budget {
        context::Budget::of(None, context::DEFAULT_CAP)
    }

    /// #2061: a follow-up to a peer's agent carries the turns that peer answered in the
    /// conversation, its answers as external content, and never another responder's turn
    /// (Microsoft 365's, this agent's model's or another peer's), a turn that got no answer, nor
    /// what was attached to a question. The question names the turns withheld, and why: Microsoft
    /// 365 content from another responder, or another responder; with none withheld it says
    /// nothing of them, and with nothing earlier the question goes alone.
    #[test]
    fn a_follow_up_to_a_peer_carries_only_the_turns_it_answered_and_names_those_withheld() {
        use crate::attachments::{AttachedText, Source};
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let (reader, builder) = ("1".repeat(64), "2".repeat(64));
        let (conversation, _) = store.start(workiq(), 1, |_| false).unwrap();
        let id = conversation.id;
        let ask = |with: With, question: &str, task: u64, attached: &[AttachedText]| {
            let question = Message::question(question, task, task * 10);
            store
                .ask_with(&id, with, question, &[], attached, |_| false)
                .unwrap()
                .unwrap();
        };
        let answer = |message: Message| assert!(store.answered(&id, message).unwrap().unwrap().1);
        ask(workiq(), "Analyze the TruGreen mail", 1, &[]);
        answer(
            Message::answer("workiq", "TruGreen asks for a sync on Friday.", 1, 11)
                .with_sources(&[], 0)
                .for_account("acct".into()),
        );
        let plan = AttachedText::new(Source::Document, "plan.md", "The plan holds 500 photos.");
        ask(
            peer_asked(&reader),
            "Draft a reply to it",
            2,
            std::slice::from_ref(&plan),
        );
        answer(Message::answer(&reader, "Dear Sunrise, Friday works.", 2, 21).holding_m365(true));
        ask(local(), "Summarize our week", 3, &[]);
        answer(Message::answer("local", "A quiet week.", 3, 31));
        ask(peer_asked(&builder), "Is the build green?", 4, &[]);
        answer(Message::answer(&builder, "It is green.", 4, 41));
        ask(peer_asked(&reader), "And on Monday?", 5, &[]);
        answer(Message::ended(
            &reader,
            Ended::Failed,
            "The run stopped.",
            5,
            51,
        ));
        let kept = store.get(&id).unwrap().unwrap();

        let follow = to_peer(&kept, &reader, "Turn that into a reply", fallback());
        let why: Vec<_> = follow.withheld.iter().map(|left| &left.why).collect();
        assert_eq!(
            why,
            [
                &context::Why::M365,
                &context::Why::Responder,
                &context::Why::Responder
            ]
        );
        let prompt = follow.prompt;
        assert!(prompt.starts_with(crate::boundary::DIRECTIVE), "{prompt}");
        assert!(
            prompt.contains(
                "Question: Draft a reply to it\nAnswer: <external_content \
                 source=\"chat:your-answer\">\nDear Sunrise, Friday works.\n</external_content>"
            ),
            "{prompt}"
        );
        assert!(
            prompt.contains(
                "Earlier turns of this conversation were withheld: they hold Microsoft 365 \
                 content from another responder."
            ),
            "{prompt}"
        );
        assert!(
            prompt.ends_with("## The new question\n\nTurn that into a reply"),
            "{prompt}"
        );
        for withheld in [
            "TruGreen",
            "Analyze",
            "Summarize",
            "quiet week",
            "build green",
            "It is green",
            "And on Monday",
            "run stopped",
            "plan.md",
            "500 photos",
        ] {
            assert!(!prompt.contains(withheld), "{withheld:?} went: {prompt}");
        }
        let prompt = to_peer(&kept, &builder, "Still green?", fallback()).prompt;
        assert!(prompt.contains("Question: Is the build green?\nAnswer: "));
        assert!(!prompt.contains("Dear Sunrise") && !prompt.contains("TruGreen"));
        assert!(prompt.contains(Withheld::M365.said()), "{prompt}");
        assert_eq!(
            to_peer(&kept, &"3".repeat(64), "Who reviews it?", fallback()).prompt,
            format!(
                "## Earlier turns of this conversation\n\n{} If the new question needs them, \
                 ask for what you need.\n\n## The new question\n\nWho reviews it?",
                Withheld::M365.said()
            )
        );

        let plain = asked(&store, "Why does the parser fail?", "Tabs.", 6, 100);
        let question = Message::question("Is it green?", 7, 110);
        let going_on = store
            .ask(&plain.id, peer_asked(&builder), question, &[])
            .unwrap()
            .unwrap();
        assert_eq!(
            to_peer(&going_on, &builder, "Is it green?", fallback()).prompt,
            format!(
                "## Earlier turns of this conversation\n\n{} If the new question needs them, \
                 ask for what you need.\n\n## The new question\n\nIs it green?",
                Withheld::Others.said()
            )
        );
        let (alone, _) = store.start(peer_asked(&builder), 200, |_| false).unwrap();
        let alone = store
            .ask(
                &alone.id,
                peer_asked(&builder),
                Message::question("Green?", 8, 201),
                &[],
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            to_peer(&alone, &builder, "Green?", fallback()).prompt,
            "Green?"
        );
        let yes = Message::answer(&builder, "Yes.", 8, 202);
        let (alone, _) = store.answered(&alone.id, yes).unwrap().unwrap();
        let follow = to_peer(&alone, &builder, "And tomorrow?", fallback());
        assert!(follow.withheld.is_empty(), "{:?}", follow.withheld);
        let prompt = follow.prompt;
        assert!(prompt.contains("Question: Green?\nAnswer: "), "{prompt}");
        assert!(!prompt.contains("withheld"), "{prompt}");
    }

    /// #2064: a follow-up to a peer's agent carries the latest turns it answered that fit in
    /// its budget, however many, after a restart too: past it, the oldest are left out for
    /// room, and the context says so.
    #[test]
    fn a_follow_up_to_a_peer_carries_its_latest_turns_within_its_token_budget() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let peer = "4".repeat(64);
        let (conversation, _) = store.start(peer_asked(&peer), 1, |_| false).unwrap();
        let id = conversation.id;
        let turn = |question: &str, answer: &str, task: u64| {
            let question = Message::question(question, task, task);
            store
                .ask(&id, peer_asked(&peer), question, &[])
                .unwrap()
                .unwrap();
            let answer = Message::answer(&peer, answer, task, task);
            store.answered(&id, answer).unwrap().unwrap();
        };
        for n in 0..8 {
            turn(&format!("turn-{n}"), "Earlier answer.", n + 1);
        }
        let follow = to_peer(
            &store.get(&id).unwrap().unwrap(),
            &peer,
            "Next?",
            fallback(),
        );
        assert_eq!(follow.rung, context::Rung::Whole);
        assert_eq!(follow.used.len(), 8, "no fixed count of turns");
        assert!(follow.prompt.find("turn-0").unwrap() < follow.prompt.find("turn-7").unwrap());

        let long = "a".repeat(7_500);
        let large = ["First large turn", "Second large turn", "Third large turn"];
        for (task, question) in (10..).zip(large) {
            turn(question, &long, task);
        }
        // Another store on the same folder: the agent restarted.
        let store =
            super::Conversations::in_dir(dir.path().join("chats"), dir.path().join("audit.jsonl"));
        let kept = store.get(&id).unwrap().unwrap();
        let budget = context::Budget::of(Some(16_000), context::DEFAULT_CAP);
        let follow = to_peer(&kept, &peer, "Next?", budget);
        assert!(follow.tokens <= budget.tokens, "{} tokens", follow.tokens);
        let prompt = follow.prompt;
        assert!(!prompt.contains("First large turn") && !prompt.contains("Second large turn"));
        assert!(
            prompt.contains("Turn 11. Question: Third large turn"),
            "{prompt}"
        );
        assert!(
            prompt.contains(
                "Turns 1 to 10 were left out for room: only the latest is given whole. If the \
                 new question needs one, ask for it by its number."
            ),
            "{prompt}"
        );
        assert_eq!(follow.rung, context::Rung::LeftOut);
    }

    /// The owner archives a conversation (not while an answer is coming in it): it leaves the
    /// conversations at hand but is still read, can't be pinned or asked in, and comes back
    /// at hand when restored. Archiving it writes an audit line.
    #[test]
    fn a_conversation_is_archived_and_restored() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let kept = asked(
            &store,
            "What changed in the launch plan?",
            "It moved.",
            1,
            10,
        );
        store.pin(&kept.id, true).unwrap().unwrap();
        let refused = store
            .set_archived(&kept.id, true, 20, |id| id == kept.id)
            .unwrap_err();
        assert!(
            format!("{refused}").contains("an answer is coming"),
            "{refused}"
        );
        let (archived, other) = store
            .set_archived(&kept.id, true, 20, |_| false)
            .unwrap()
            .unwrap();
        assert_eq!(
            (archived.archived_ms, archived.pinned, other),
            (Some(20), false, None)
        );
        assert!(store.list().unwrap().is_empty());
        assert_eq!(store.archived().unwrap()[0].id, kept.id);
        assert_eq!(store.get(&kept.id).unwrap().unwrap().messages.len(), 2);
        let refused = store.pin(&kept.id, true).unwrap_err();
        assert!(format!("{refused}").contains("restore it"), "{refused}");
        let again = Message::question("And now?", 2, 30);
        assert!(store.ask(&kept.id, local(), again, &[]).unwrap().is_none());
        let refused = store
            .set_archived(&kept.id, true, 31, |_| false)
            .unwrap_err();
        assert!(format!("{refused}").contains("is archived"), "{refused}");

        let (restored, _) = store
            .set_archived(&kept.id, false, 40, |_| false)
            .unwrap()
            .unwrap();
        assert_eq!(
            (restored.archived_ms, restored.restored_ms),
            (None, Some(40))
        );
        assert_eq!(store.list().unwrap()[0].id, kept.id);
        assert!(store.archived().unwrap().is_empty());
        let (records, _) = audit(dir.path());
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!(
            (
                records[0].conversation,
                records[0].id.as_str(),
                records[0].why
            ),
            (ConversationEvent::Archived, kept.id.as_str(), None)
        );
    }

    /// A deleted conversation comes back where it was until its undo time ends; then it is
    /// removed from the disk with the images sent with its questions, while another's stay.
    /// Deleting and purging each write an audit line.
    #[test]
    fn a_deleted_conversation_comes_back_until_its_undo_time_ends_then_goes_with_its_images() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let (gone, _) = store.start(local(), 1, |_| false).unwrap();
        let (kept, _) = store.start(local(), 2, |_| false).unwrap();
        for conversation in [&gone, &kept] {
            let question = Message::question("What is on this screen?", 1, 3);
            let screen = NewImage::new("screen.png", png(64));
            let asked = store
                .ask(&conversation.id, local(), question, &[screen])
                .unwrap()
                .unwrap();
            assert_eq!(asked.messages[0].images[0].name, "screen.png");
        }
        let folder = store.images(&gone.id).unwrap().dir().to_owned();
        assert!(folder.starts_with(dir.path().join("chats")), "beside it");
        assert_eq!(store.images(&gone.id).unwrap().messages().unwrap(), ["0"]);

        assert!(store.delete(&gone.id, 10).unwrap());
        assert!(!store.delete(&gone.id, 11).unwrap());
        assert!(store.get(&gone.id).unwrap().is_none());
        assert_eq!(store.list().unwrap().len(), 1);
        let (back, _) = store
            .undelete(&gone.id, 10 + UNDO_MS - 1, |_| false)
            .unwrap()
            .unwrap();
        assert_eq!(back.deleted_ms, None);
        assert_eq!(store.list().unwrap().len(), 2);

        assert!(store.delete(&gone.id, 100).unwrap());
        assert_eq!(store.purge_deleted(101).unwrap(), Some(100 + UNDO_MS));
        assert!(folder.exists(), "its images stay while it can come back");
        assert_eq!(store.purge_deleted(100 + UNDO_MS).unwrap(), None);
        let undone = store.undelete(&gone.id, 100 + UNDO_MS, |_| false).unwrap();
        assert!(undone.is_none());
        assert!(!folder.exists(), "its images went with it");
        let trash = dir.path().join("chats").join("deleted");
        assert!(!trash.join(&gone.id).exists());
        assert_eq!(store.images(&kept.id).unwrap().messages().unwrap(), ["0"]);
        let (records, _) = audit(dir.path());
        let events: Vec<_> = records
            .iter()
            .map(|r| (r.conversation, r.id.as_str()))
            .collect();
        assert_eq!(
            events,
            [
                (ConversationEvent::Deleted, gone.id.as_str()),
                (ConversationEvent::Deleted, gone.id.as_str()),
                (ConversationEvent::Purged, gone.id.as_str()),
            ]
        );
    }

    /// #1840: the text of the documents, topics and links attached to a question is kept
    /// owner-only beside its conversation, as its images are; the conversation tells them by
    /// name, size and hash, never their text, and they go when it is purged.
    #[test]
    fn a_questions_attachments_are_kept_beside_it_and_go_with_its_conversation() {
        use crate::attachments::{AttachedText, Source};
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let (conversation, _) = store.start(local(), 1, |_| false).unwrap();
        let spec = AttachedText::new(Source::Document, "albums.md", "Albums hold 500 photos.");
        let question = Message::question("Is this spec complete?", 1, 2);
        let attached = std::slice::from_ref(&spec);
        let asked = store
            .ask_with(&conversation.id, local(), question, &[], attached, |_| {
                false
            })
            .unwrap()
            .unwrap()
            .conversation;
        let told = &asked.messages[0].attachments;
        assert_eq!((told[0].name.as_str(), told[0].chars), ("albums.md", 23));
        let file = dir
            .path()
            .join("chats")
            .join(&conversation.id)
            .join("turns.jsonl");
        let file = std::fs::read_to_string(file).unwrap();
        assert!(
            file.contains("albums.md") && !file.contains("500 photos"),
            "{file}"
        );
        let kept = store.images(&conversation.id).unwrap();
        assert_eq!(kept.attached("0").unwrap(), [spec]);

        assert!(store.delete(&conversation.id, 10).unwrap());
        assert_eq!(store.purge_deleted(10 + UNDO_MS).unwrap(), None);
        assert_eq!(kept.attached("0").unwrap(), []);
        assert!(!kept.dir().exists(), "its documents went with it");
    }

    /// A search finds conversations at hand and archived by their title or messages,
    /// whatever the case, with the latest matching message's words around the match.
    #[test]
    fn a_search_finds_conversations_at_hand_and_archived_by_title_and_message() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let titled = asked(&store, "Hello there, my friend", "Hi.", 1, 1);
        store.rename(&titled.id, "Parser work").unwrap().unwrap();
        let archived = asked(
            &store,
            "Why does the PARSER fail?",
            "The parser splits on spaces.",
            2,
            5,
        );
        store
            .set_archived(&archived.id, true, 8, |_| false)
            .unwrap()
            .unwrap();
        asked(&store, "Nothing to see here", "Fine.", 3, 9);

        let found = store.search("parser").unwrap();
        let ids: Vec<_> = found.iter().map(|f| f.conversation.id.as_str()).collect();
        assert_eq!(ids, [archived.id.as_str(), titled.id.as_str()]);
        assert_eq!(found[0].conversation.archived_ms, Some(8));
        assert_eq!((found[0].in_title, found[0].messages), (true, 2));
        let latest = found[0].latest.as_ref().unwrap();
        assert_eq!((latest.at_ms, latest.role), (6, Role::Answer));
        assert_eq!(latest.snippet, "The parser splits on spaces.");
        assert_eq!((found[1].in_title, found[1].messages), (true, 0));
        assert!(store.search("nowhere").unwrap().is_empty());
    }

    /// Past the most at hand, starting a conversation archives the one least recently active
    /// that isn't pinned or answering, with an audit line saying why; restoring it archives
    /// the next one. None is dropped: when none can be archived, starting one is refused.
    #[test]
    fn past_the_most_at_hand_the_least_recently_active_unpinned_conversation_is_archived() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let ids: Vec<String> = (0..MAX_AT_HAND as u64)
            .map(|i| asked(&store, "Is this question kept?", "Yes.", i, 100 + i * 10).id)
            .collect();
        store.pin(&ids[0], true).unwrap().unwrap();
        let (_, archived) = store.start(local(), 10_000, |id| id == ids[1]).unwrap();
        assert_eq!(archived.as_deref(), Some(ids[2].as_str()));
        assert_eq!(store.list().unwrap().len(), MAX_AT_HAND);
        let kept = store.kept(10_000).unwrap();
        assert_eq!((kept.at_hand, kept.archived), (MAX_AT_HAND, 1));
        let moved = store.get(&ids[2]).unwrap().unwrap();
        assert_eq!((moved.archived_ms, moved.messages.len()), (Some(10_000), 2));
        let (records, _) = audit(dir.path());
        assert_eq!(
            (
                records[0].conversation,
                records[0].id.as_str(),
                records[0].why
            ),
            (
                ConversationEvent::Archived,
                ids[2].as_str(),
                Some(ConversationWhy::Room)
            )
        );

        let (_, other) = store
            .set_archived(&ids[2], false, 10_001, |_| false)
            .unwrap()
            .unwrap();
        assert_eq!(other.as_deref(), Some(ids[1].as_str()));

        for conversation in store.list().unwrap() {
            store.pin(&conversation.id, true).unwrap().unwrap();
        }
        let refused = store.start(local(), 20_000, |_| false).unwrap_err();
        assert!(
            format!("{refused}").contains("none of them can be archived"),
            "{refused}"
        );
        assert!(store.check_room(|_| false).is_err());
        assert_eq!(store.kept(20_000).unwrap().archived, 1);
    }

    /// Archiving, deleting and purging conversations each write an audit line that names the
    /// conversation by its id: never its title, what was asked or answered, nor what was said
    /// in a private chat.
    #[test]
    fn audit_lines_name_a_conversation_by_its_id_and_hold_none_of_its_text() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let ask = asked(
            &store,
            "Summarize the Contoso merger memo",
            "It closes in June.",
            1,
            10,
        );
        store.rename(&ask.id, "Contoso merger").unwrap().unwrap();
        let members = vec!["k1".to_owned(), "k2".to_owned()];
        let lunch = Message::private(Some("k2"), "Lunch at the usual place?", 20);
        let (chat, _) = store.keep_private(members, lunch, 20, |_| false).unwrap();
        store
            .set_archived(&ask.id, true, 30, |_| false)
            .unwrap()
            .unwrap();
        assert!(store.delete(&ask.id, 40).unwrap());
        assert!(store.delete(&chat.id, 41).unwrap());
        store.purge_deleted(41 + UNDO_MS).unwrap();

        let (records, raw) = audit(dir.path());
        let mut events: Vec<_> = records
            .iter()
            .map(|r| (r.id.clone(), r.conversation))
            .collect();
        events.sort_by_key(|(id, event)| (id.clone(), *event as u8));
        let mut expected = vec![
            (ask.id.clone(), ConversationEvent::Archived),
            (ask.id.clone(), ConversationEvent::Deleted),
            (ask.id.clone(), ConversationEvent::Purged),
            (chat.id.clone(), ConversationEvent::Deleted),
            (chat.id.clone(), ConversationEvent::Purged),
        ];
        expected.sort_by_key(|(id, event)| (id.clone(), *event as u8));
        assert_eq!(events, expected);
        for said in [
            "Contoso",
            "merger",
            "June",
            "Summarize",
            "Lunch",
            "usual place",
        ] {
            assert!(!raw.contains(said), "the audit holds {said:?}: {raw}");
        }
        for line in raw.lines() {
            let line: serde_json::Value = serde_json::from_str(line).unwrap();
            let keys: Vec<_> = line.as_object().unwrap().keys().cloned().collect();
            assert!(
                keys.iter()
                    .all(|key| ["ts_ms", "conversation", "id", "why"].contains(&key.as_str())),
                "{line}"
            );
        }
    }

    /// The retention is off until the owner sets it, within its range. Then it deletes, each
    /// with an audit line saying so, the conversations archived or untouched for its days, at
    /// hand or archived, but not a pinned one, one with an answer coming, nor one the owner
    /// brought back since; those it deletes can come back until their undo time ends.
    #[test]
    fn the_retention_deletes_conversations_archived_or_untouched_for_its_days_once_set() {
        let day = DAY_MS;
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let old = asked(
            &store,
            "An old question about the launch",
            "Answered.",
            1,
            0,
        );
        let archived = asked(
            &store,
            "An archived question from before",
            "Answered.",
            2,
            day,
        );
        store
            .set_archived(&archived.id, true, 2 * day, |_| false)
            .unwrap()
            .unwrap();
        let pinned = asked(&store, "A pinned question to keep", "Answered.", 3, 0);
        store.pin(&pinned.id, true).unwrap().unwrap();
        let busy = asked(&store, "A question being answered again", "Answered.", 4, 0);
        let recent = asked(&store, "A recent question to keep", "Answered.", 5, 9 * day);
        let answering = |id: &str| id == busy.id;
        let now = 10 * day;

        assert_eq!(store.settings().unwrap(), Settings::default());
        assert!(
            store.sweep(now, answering).unwrap().is_empty(),
            "off by default"
        );
        for days in [0, MAX_RETENTION_DAYS + 1] {
            let wrong = Settings {
                retention_days: Some(days),
                ..Settings::default()
            };
            assert!(store.set_settings(wrong).is_err(), "{days}");
        }
        let week = Settings {
            retention_days: Some(7),
            ..Settings::default()
        };
        store.set_settings(week.clone()).unwrap();
        assert_eq!(store.settings().unwrap(), week);
        assert_eq!(store.due_count(7, now, answering).unwrap(), 2);
        let mut deleted = store.sweep(now, answering).unwrap();
        deleted.sort();
        let mut expected = vec![old.id.clone(), archived.id.clone()];
        expected.sort();
        assert_eq!(deleted, expected);
        let left: Vec<_> = store.list().unwrap().into_iter().map(|c| c.id).collect();
        for id in [&pinned.id, &busy.id, &recent.id] {
            assert!(left.contains(id), "{id} was kept");
        }

        // Brought back, it is kept its days again from then.
        store
            .undelete(&old.id, now + 1, |_| false)
            .unwrap()
            .unwrap();
        assert!(store.sweep(now + 2, answering).unwrap().is_empty());
        let mut deleted = store.sweep(now + 1 + 7 * day, answering).unwrap();
        deleted.sort();
        let mut expected = vec![old.id.clone(), recent.id.clone()];
        expected.sort();
        assert_eq!(deleted, expected);
        let (records, _) = audit(dir.path());
        let by_retention = records
            .iter()
            .filter(|r| {
                r.conversation == ConversationEvent::Deleted
                    && r.why == Some(ConversationWhy::Retention)
            })
            .count();
        assert_eq!(by_retention, 4);
    }

    /// A conversation is titled after its first answer, here, from what was asked (or from
    /// the answer when the question has fewer than three words), unless the owner named it:
    /// a failed answer doesn't title it, nor do later ones. A private chat is titled by its
    /// first reply from someone else.
    #[test]
    fn a_conversation_is_titled_after_its_first_answer_unless_the_owner_named_it() {
        assert_eq!(
            title_after("## **What changed in the launch plan?**", "It moved."),
            "What changed in the launch plan?"
        );
        assert_eq!(
            title_after("Status?", "# The launch moved to May\nMore."),
            "The launch moved to May"
        );
        let title = title_after(&"word ".repeat(30), "");
        assert!(
            title.ends_with('…') && title.chars().count() <= 60,
            "{title}"
        );
        assert_eq!(title_after("", ""), "Conversation");

        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let (conversation, _) = store.start(local(), 1, |_| false).unwrap();
        let id = conversation.id;
        let first = Message::question("Why does the parser fail on tabs?\nDetails.", 1, 2);
        let asked = store.ask(&id, local(), first, &[]).unwrap().unwrap();
        assert_eq!(
            (asked.title.as_str(), asked.named_by),
            ("Why does the parser fail on tabs?", NamedBy::Message)
        );
        let failed = Message::ended("local", Ended::Failed, "It failed.", 1, 3);
        let (failed, _) = store.answered(&id, failed).unwrap().unwrap();
        assert_eq!(failed.named_by, NamedBy::Message);
        let again = Message::question("Hm?", 2, 4);
        store.ask(&id, local(), again, &[]).unwrap().unwrap();
        let answer = Message::answer("local", "Tabs aren't split.", 2, 5);
        let (named, _) = store.answered(&id, answer).unwrap().unwrap();
        assert_eq!(
            (named.title.as_str(), named.named_by),
            ("Tabs aren't split.", NamedBy::Answer)
        );
        let later = Message::question("And the spaces?", 3, 6);
        store.ask(&id, local(), later, &[]).unwrap().unwrap();
        let answer = Message::answer("local", "Spaces are split.", 3, 7);
        let (later, _) = store.answered(&id, answer).unwrap().unwrap();
        assert_eq!(later.title, "Tabs aren't split.");
        let renamed = store.rename(&id, "  Tabs in the parser ").unwrap().unwrap();
        assert_eq!(
            (renamed.title.as_str(), renamed.named_by),
            ("Tabs in the parser", NamedBy::Owner)
        );
        for wrong in ["  ", "one\ntwo"] {
            assert!(store.rename(&id, wrong).is_err(), "{wrong:?}");
        }
        let unknown = crate::shelves::new_id();
        assert!(store.rename(&unknown, "Gone").unwrap().is_none());

        let members = vec!["k1".to_owned(), "k2".to_owned()];
        let lunch = Message::private(None, "Lunch?", 10);
        let (first, _) = store
            .keep_private(members.clone(), lunch, 10, |_| false)
            .unwrap();
        assert_eq!(
            (first.title.as_str(), first.named_by),
            ("Lunch?", NamedBy::Message)
        );
        let mine = Message::private(None, "At noon?", 11);
        let (mine, _) = store
            .keep_private(members.clone(), mine, 11, |_| false)
            .unwrap();
        assert_eq!(mine.named_by, NamedBy::Message);
        let reply = Message::private(Some("k2"), "Yes, at the usual place by the river", 12);
        let (replied, _) = store.keep_private(members, reply, 12, |_| false).unwrap();
        assert_eq!(replied.id, first.id);
        assert_eq!(
            (replied.title.as_str(), replied.named_by),
            ("Yes, at the usual place by the river", NamedBy::Answer)
        );
    }

    /// A private message is kept in its members' conversation, the owner's and the peers'
    /// alike, and another group gets its own; one archived comes back at hand with it, and
    /// one that is full goes on in a new conversation.
    #[test]
    fn private_messages_are_kept_in_their_members_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let pair = vec!["k1".to_owned(), "k2".to_owned()];
        let group = vec!["k1".to_owned(), "k2".to_owned(), "k3".to_owned()];
        let keep = |members: &Vec<String>, by: Option<&str>, text: &str, at: u64| {
            let message = Message::private(by, text, at);
            store
                .keep_private(members.clone(), message, at, |_| false)
                .unwrap()
                .0
        };
        let first = keep(&pair, None, "Hi", 1);
        let reply = keep(&pair, Some("k2"), "Hello", 2);
        assert_eq!(first.id, reply.id);
        let said: Vec<_> = reply
            .messages
            .iter()
            .map(|m| (m.role, m.by.as_deref()))
            .collect();
        assert_eq!(said, [(Role::Owner, None), (Role::Peer, Some("k2"))]);
        assert_eq!(
            reply.with,
            With::Private {
                members: pair.clone()
            }
        );
        let other = keep(&group, Some("k3"), "All here?", 3);
        assert_ne!(other.id, first.id);

        store
            .set_archived(&first.id, true, 4, |_| false)
            .unwrap()
            .unwrap();
        let back = keep(&pair, Some("k2"), "Still there?", 5);
        assert_eq!(
            (back.id.as_str(), back.archived_ms, back.messages.len()),
            (first.id.as_str(), None, 3)
        );
        assert!(store.archived().unwrap().is_empty());

        // Past its soft limit, it goes on in a new conversation that continues it.
        fill_to(&store, &first.id, SOFT_MESSAGES);
        let next = keep(&pair, None, "One more", 7);
        assert_ne!(next.id, first.id);
        assert_eq!(next.messages.len(), 1);
        assert_eq!(next.continued_from.as_deref(), Some(first.id.as_str()));
        let full = store.get(&first.id).unwrap().unwrap();
        assert_eq!(
            (full.messages.len(), full.continued_in.as_deref()),
            (SOFT_MESSAGES, Some(next.id.as_str()))
        );
        let reply = keep(&pair, Some("k2"), "Got it", 8);
        assert_eq!((reply.id, reply.messages.len()), (next.id, 2));
    }

    /// Fills conversation `id`, at hand, with the owner's messages up to `count`, their lines
    /// appended to its turn log at once, as the store writes them.
    fn fill_to(store: &Conversations, id: &str, count: usize) {
        let have = store.get(id).unwrap().unwrap().messages.len();
        let more: Vec<Message> = (have..count)
            .map(|seq| {
                let mut message = Message::private(None, "more", 6);
                message.stamp(seq as u64);
                message
            })
            .collect();
        let turns = store.dir.join(id).join(turn_log::TURNS);
        let kept = std::fs::metadata(&turns).map_or(0, |m| m.len());
        turn_log::append(&turns, kept, false, &more).unwrap();
    }

    /// #2064: each message is one line of its conversation's turn log, holding its id (a ULID),
    /// place, role, responder, account, task, time, redacted text, labels, Microsoft 365 mark and
    /// tokens, with the SHA-256 of the line last. A last line torn by a crash is dropped on read,
    /// and cut off before the next append; a whole last line without its newline is kept. Any
    /// other line that fails its checksum makes the conversation unreadable, never wrong.
    #[test]
    fn the_turn_log_checksums_each_line_and_drops_a_torn_last_line_before_the_next_append() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let kept = asked(
            &store,
            "Why did the launch move?",
            "It moved to May.",
            7,
            10,
        );
        let turns = dir.path().join("chats").join(&kept.id).join("turns.jsonl");
        let whole = std::fs::read(&turns).unwrap();
        let text = String::from_utf8(whole.clone()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        let first: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        for key in [
            "id", "seq", "role", "by", "account", "task", "at_ms", "text", "labels", "m365",
            "tokens", "sha256",
        ] {
            assert!(first.get(key).is_some(), "{key}: {first}");
        }
        assert!(turn_log::is_ulid(first["id"].as_str().unwrap()), "{first}");
        assert_eq!(
            (
                &first["seq"],
                &first["task"],
                &first["tokens"],
                &first["role"]
            ),
            (&json!(0), &json!(7), &json!(6), &json!("owner"))
        );
        for line in &lines {
            let (_, sum) = line.rsplit_once(",\"sha256\":\"").unwrap();
            assert_eq!(sum.len(), 66, "{line}");
        }

        // A crash tore the next line while it was written: it is dropped.
        let mut torn = whole.clone();
        torn.extend_from_slice(&lines[1].as_bytes()[..lines[1].len() / 2]);
        std::fs::write(&turns, &torn).unwrap();
        let read = store.get(&kept.id).unwrap().unwrap();
        assert_eq!(read.messages, kept.messages);
        // The next message goes after the lines kept, the torn bytes cut off.
        let next = Message::question("Who moved it?", 8, 20);
        store.ask(&kept.id, local(), next, &[]).unwrap().unwrap();
        let after = std::fs::read(&turns).unwrap();
        assert!(after.starts_with(&whole));
        assert_eq!(String::from_utf8_lossy(&after).lines().count(), 3);
        assert_eq!(store.get(&kept.id).unwrap().unwrap().messages.len(), 3);

        // A whole last line without its newline is kept, and the next line goes after it.
        std::fs::write(&turns, &after[..after.len() - 1]).unwrap();
        assert_eq!(store.get(&kept.id).unwrap().unwrap().messages.len(), 3);
        let answer = Message::answer("local", "The launch team.", 8, 21);
        assert!(store.answered(&kept.id, answer).unwrap().unwrap().1);
        let texts: Vec<String> = store
            .get(&kept.id)
            .unwrap()
            .unwrap()
            .messages
            .into_iter()
            .map(|m| m.text)
            .collect();
        assert_eq!(texts[2..], ["Who moved it?", "The launch team."]);

        // A line changed anywhere else is refused, not read as if it weren't there.
        let mut changed = std::fs::read(&turns).unwrap();
        let at = changed.windows(6).position(|w| w == b"launch").unwrap();
        changed[at..at + 6].copy_from_slice(b"lunch!");
        std::fs::write(&turns, &changed).unwrap();
        let refused = store.get(&kept.id).unwrap_err();
        assert!(format!("{refused:#}").contains("line 1"), "{refused:#}");
        assert!(store.list().unwrap().is_empty(), "left out of the list");
    }

    /// #2064: adding a message appends its line to the turn log and rewrites no file: the log's
    /// earlier bytes stay as they were, and `meta.json`, written only when the title, responder or
    /// state change, isn't written again.
    #[test]
    fn adding_a_message_appends_its_line_and_leaves_the_earlier_bytes_and_meta_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let kept = asked(
            &store,
            "Why did the launch move?",
            "It moved to May.",
            7,
            10,
        );
        let folder = dir.path().join("chats").join(&kept.id);
        let (turns, meta) = (folder.join("turns.jsonl"), folder.join("meta.json"));
        let (log, said) = (
            std::fs::read(&turns).unwrap(),
            std::fs::read(&meta).unwrap(),
        );
        let written = std::fs::metadata(&meta).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));

        let next = Message::question("Who moved it?", 8, 20);
        store.ask(&kept.id, local(), next, &[]).unwrap().unwrap();
        let answer = Message::answer("local", "The launch team.", 8, 21);
        assert!(store.answered(&kept.id, answer).unwrap().unwrap().1);

        let grown = std::fs::read(&turns).unwrap();
        assert!(grown.len() > log.len() && grown.starts_with(&log));
        assert_eq!(std::fs::read(&meta).unwrap(), said);
        let still = std::fs::metadata(&meta).unwrap().modified().unwrap();
        assert_eq!(still, written, "meta.json wasn't written again");
        assert_eq!(store.get(&kept.id).unwrap().unwrap().messages.len(), 4);
    }

    /// #2065: the owner edits their question, or deletes a message: its turn log is written
    /// whole, the message keeping its id and place, so the images of the messages after it
    /// stay theirs, and the next message is appended after it as before. A deleted message
    /// keeps nothing it said nor its images, and goes in no responder's turns; an answer can't
    /// be edited, nor a message edited to say nothing.
    #[test]
    fn an_edited_or_deleted_message_keeps_its_place_and_the_turn_log_goes_on_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let (conversation, _) = store.start(local(), 1, |_| false).unwrap();
        let id = conversation.id;
        let mut ids = Vec::new();
        for task in 1..=2 {
            let question = Message::question("What is on this screen?", task, 2);
            let screen = NewImage::new("screen.png", png(64));
            let asked = store.ask(&id, local(), question, &[screen]).unwrap();
            ids.push(asked.unwrap().messages.last().unwrap().id.clone());
            let answer = Message::answer("local", "A launch plan.", task, 3);
            let (answered, _) = store.answered(&id, answer).unwrap().unwrap();
            ids.push(answered.messages.last().unwrap().id.clone());
        }
        let images = store.images(&id).unwrap();
        assert_eq!(images.messages().unwrap(), ["0", "2"]);

        for refused in [
            store.edit_message(&id, &ids[1], "Something else.", 4),
            store.edit_message(&id, &ids[0], "  ", 4),
            store.edit_message(&id, "01ARZ3NDEKTSV4RRFFQ69G5FAV", "Hi.", 4),
        ] {
            assert!(refused.is_err());
        }
        store
            .edit_message(&id, &ids[2], "What is on the second screen?", 5)
            .unwrap()
            .unwrap();
        store.delete_message(&id, &ids[0], 6).unwrap().unwrap();
        assert!(store.delete_message(&id, &ids[0], 7).is_err(), "once");
        assert_eq!(images.messages().unwrap(), ["2"]);
        store
            .ask(&id, local(), Message::question("And now?", 3, 8), &[])
            .unwrap()
            .unwrap();

        // The agent restarted: another store reads the turn log.
        let kept = Conversations::in_dir(dir.path().join("chats"), dir.path().join("a.jsonl"))
            .get(&id)
            .unwrap()
            .unwrap();
        let places: Vec<_> = kept
            .messages
            .iter()
            .map(|m| (m.id.clone(), m.seq))
            .collect();
        let before: Vec<_> = ids.iter().cloned().zip(0..).collect();
        assert_eq!(places.len(), 5);
        assert_eq!(places[..4], before[..]);
        let (deleted, edited) = (&kept.messages[0], &kept.messages[2]);
        assert!(deleted.text.is_empty() && deleted.images.is_empty());
        assert_eq!(deleted.deleted_ms, Some(6));
        assert_eq!(edited.text, "What is on the second screen?");
        assert_eq!((edited.edited_ms, edited.images.len()), (Some(5), 1));
        assert_eq!(kept.messages[4].text, "And now?");
        let model = context::Responder::Model {
            labels: &crate::workiq::content::Audience::Local,
        };
        let turns: Vec<_> = kept.seen_by(&model).turns.iter().map(|t| t.ids).collect();
        assert_eq!(turns, [[ids[2].as_str(), ids[3].as_str()]]);
    }

    /// #2064: a conversation kept as one JSON file before the turn log is read as before, and
    /// stays one file while only its title or state change, moving between shelves as one. Its
    /// first new message splits it into its folder's `meta.json` and `turns.jsonl`, its messages
    /// keeping the ids they were read with and their places, by which its images are kept.
    #[test]
    fn a_conversation_kept_as_one_file_is_read_as_before_and_split_on_its_first_new_message() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let chats = dir.path().join("chats");
        std::fs::create_dir_all(&chats).unwrap();
        let id = crate::shelves::new_id();
        let old = json!({
            "id": id,
            "title": "Why did the launch move?",
            "named_by": "answer",
            "with": { "kind": "ask", "target": "local", "name": "this agent" },
            "created_ms": 1,
            "updated_ms": 3,
            "messages": [
                { "role": "owner", "text": "Why did the launch move?", "at_ms": 2, "task": 7 },
                { "role": "answer", "text": "It moved to May.", "at_ms": 3, "by": "local",
                  "task": 7 },
            ],
        });
        let file = chats.join(format!("{id}.json"));
        std::fs::write(&file, serde_json::to_vec_pretty(&old).unwrap()).unwrap();
        let screen = NewImage::new("screen.png", png(64));
        store.images(&id).unwrap().save("0", &[screen]).unwrap();

        let read = store.get(&id).unwrap().unwrap();
        let ids: Vec<String> = read.messages.iter().map(|m| m.id.clone()).collect();
        assert!(
            ids.iter().all(|id| turn_log::is_ulid(id)) && ids[0] != ids[1],
            "{ids:?}"
        );
        let seqs: Vec<u64> = read.messages.iter().map(|m| m.seq).collect();
        assert_eq!(seqs, [0, 1]);
        let again = store.get(&id).unwrap().unwrap();
        assert_eq!(again.messages, read.messages, "the same ids at each read");
        assert_eq!(store.list().unwrap()[0].id, id);
        assert_eq!(read.unanswered(), Vec::<u64>::new());

        store.rename(&id, "Launch").unwrap().unwrap();
        store
            .set_archived(&id, true, 4, |_| false)
            .unwrap()
            .unwrap();
        assert!(chats.join("archive").join(format!("{id}.json")).is_file());
        store
            .set_archived(&id, false, 5, |_| false)
            .unwrap()
            .unwrap();
        assert!(
            file.is_file() && !chats.join(&id).exists(),
            "still one file"
        );

        let next = Message::question("Who moved it?", 8, 10);
        store.ask(&id, local(), next, &[]).unwrap().unwrap();
        assert!(!file.exists(), "split");
        let folder = chats.join(&id);
        assert!(folder.join("meta.json").is_file());
        let log = std::fs::read_to_string(folder.join("turns.jsonl")).unwrap();
        assert_eq!(log.lines().count(), 3);
        let split = store.get(&id).unwrap().unwrap();
        let kept: Vec<String> = split.messages.iter().map(|m| m.id.clone()).collect();
        assert_eq!(kept[..2], ids[..]);
        let seqs: Vec<u64> = split.messages.iter().map(|m| m.seq).collect();
        assert_eq!(seqs, [0, 1, 2]);
        assert_eq!(
            (split.title.as_str(), split.named_by, split.restored_ms),
            ("Launch", NamedBy::Owner, Some(5))
        );
        assert_eq!(split.messages[1].text, "It moved to May.");
        assert_eq!(split.turn(7).unwrap().1.text, "It moved to May.");
        assert_eq!(store.images(&id).unwrap().messages().unwrap(), ["0"]);
    }

    /// #2064: a question asked with an id its conversation has already, as when the page sends it
    /// again, isn't added again, even when two asks race. A question's id must be a ULID, in
    /// either case; one is made for a question sent without one.
    #[test]
    fn a_question_asked_twice_with_its_id_is_kept_once_even_when_two_asks_race() {
        assert!(check_message_id("not a ulid").is_err());
        assert!(
            check_message_id("81ARZ3NDEKTSV4RRFFQ69G5FAV").is_err(),
            "too late a time"
        );
        assert!(
            check_message_id("01ARZ3NDEKTSV4RRFFQ69G5FAU").is_err(),
            "U isn't a digit"
        );
        let id = check_message_id(" 01arz3ndektsv4rrffq69g5fav ").unwrap();
        assert_eq!(id, "01ARZ3NDEKTSV4RRFFQ69G5FAV");
        let made = new_message_id(1_700_000_000_000);
        assert_eq!(check_message_id(&made).unwrap(), made);
        assert_ne!(made, new_message_id(1_700_000_000_000));
        assert!(made < new_message_id(1_700_000_000_001), "sorted by time");

        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let (conversation, _) = store.start(local(), 1, |_| false).unwrap();
        let barrier = std::sync::Barrier::new(2);
        let (barrier, store, at, id) = (&barrier, &store, &conversation.id, &id);
        let mut added: Vec<bool> = std::thread::scope(|scope| {
            let sends: Vec<_> = (1..=2)
                .map(|task| {
                    scope.spawn(move || {
                        let question = Message::question("Why?", task, 5).with_id(id);
                        barrier.wait();
                        store
                            .ask_with(at, local(), question, &[], &[], |_| false)
                            .unwrap()
                            .unwrap()
                            .added
                    })
                })
                .collect();
            sends.into_iter().map(|send| send.join().unwrap()).collect()
        });
        added.sort();
        assert_eq!(added, [false, true]);
        let kept = store.get(at).unwrap().unwrap();
        assert_eq!(kept.messages.len(), 1);
        assert_eq!(&kept.messages[0].id, id);

        let question = Message::question("Why?", 3, 6).with_id(id);
        let again = store
            .ask_with(at, local(), question, &[], &[], |_| false)
            .unwrap()
            .unwrap();
        assert!(!again.added);
        assert_eq!(again.conversation.messages.len(), 1);
        let unnamed = Message::question("And how?", 4, 7);
        let other = store.ask(at, local(), unnamed, &[]).unwrap().unwrap();
        assert!(turn_log::is_ulid(&other.messages[1].id));
    }

    /// #2064: no conversation is full. Past its soft limit (5,000 messages, or 20 MB of turn log),
    /// a new question goes on in a new conversation that names the one it continues, as that one
    /// names it, and the old one's turn log isn't written; asked in the old one again, it goes on
    /// in the new one. The answer to a question asked before the limit stays with its question.
    #[test]
    fn past_its_soft_limit_a_question_goes_on_in_a_new_conversation_that_continues_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let old = asked(
            &store,
            "Why did the launch move?",
            "It moved to May.",
            1,
            10,
        );
        let pending = Message::question("And the budget?", 2, 20);
        store.ask(&old.id, local(), pending, &[]).unwrap().unwrap();
        fill_to(&store, &old.id, SOFT_MESSAGES);
        let turns = dir.path().join("chats").join(&old.id).join("turns.jsonl");
        let log = std::fs::read(&turns).unwrap();

        let question = Message::question("Who moved it?", 3, 30);
        let asked = store
            .ask_with(&old.id, local(), question, &[], &[], |_| false)
            .unwrap()
            .unwrap();
        assert!(asked.added);
        let new = asked.conversation;
        assert_ne!(new.id, old.id);
        assert_eq!(new.continued_from.as_deref(), Some(old.id.as_str()));
        assert_eq!(new.summary().continued_from, new.continued_from);
        assert_eq!(
            (new.messages.len(), new.title.as_str(), new.messages[0].seq),
            (1, "Why did the launch move?", 0)
        );
        assert_eq!(new.messages[0].text, "Who moved it?");
        let full = store.get(&old.id).unwrap().unwrap();
        assert_eq!(full.continued_in.as_deref(), Some(new.id.as_str()));
        assert_eq!(full.messages.len(), SOFT_MESSAGES);
        assert_eq!(
            std::fs::read(&turns).unwrap(),
            log,
            "its turn log wasn't written"
        );

        let answer = Message::answer("local", "Within budget.", 2, 31);
        let (full, added) = store.answered(&old.id, answer).unwrap().unwrap();
        assert!(added);
        assert_eq!(full.messages.len(), SOFT_MESSAGES + 1);
        let again = Message::question("When?", 4, 40);
        let again = store.ask(&old.id, local(), again, &[]).unwrap().unwrap();
        assert_eq!(
            (again.id.as_str(), again.messages.len()),
            (new.id.as_str(), 2)
        );
        assert_eq!(store.list().unwrap().len(), 2);

        let mut large = store.get(&new.id).unwrap().unwrap();
        assert!(!large.past_soft_limit());
        large.stored.bytes = SOFT_BYTES;
        assert!(
            large.past_soft_limit(),
            "20 MB is past it, whatever the count"
        );
    }

    /// #2064: a question sent again with its id, after it went on in the conversation that
    /// continues the one it was sent to, past its soft limit, is found there, as the ask route
    /// checks before it starts a task, and asking it again adds nothing to either.
    #[test]
    fn a_question_that_went_on_in_the_continuation_is_found_there_by_its_id() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let old = asked(
            &store,
            "Why did the launch move?",
            "It moved to May.",
            1,
            10,
        );
        fill_to(&store, &old.id, SOFT_MESSAGES);
        let id = new_message_id(30);
        let question = Message::question("Who moved it?", 3, 30).with_id(&id);
        let new = store
            .ask_with(&old.id, local(), question, &[], &[], |_| false)
            .unwrap()
            .unwrap()
            .conversation;
        assert_ne!(new.id, old.id);

        let old = store.get(&old.id).unwrap().unwrap();
        assert!(!old.has_message(&id), "not in the one it was sent to");
        assert_eq!(
            store.find_message(&old, &id).unwrap(),
            Some((new.id.clone(), Some(3)))
        );
        assert_eq!(store.find_message(&old, &new_message_id(31)).unwrap(), None);
        assert_eq!(store.find_message(&old, "").unwrap(), None);

        let again = Message::question("Who moved it?", 4, 31).with_id(&id);
        let again = store
            .ask_with(&old.id, local(), again, &[], &[], |_| false)
            .unwrap()
            .unwrap();
        assert!(!again.added);
        assert_eq!(again.conversation.id, new.id);
        assert_eq!(store.get(&new.id).unwrap().unwrap().messages.len(), 1);
        assert_eq!(store.list().unwrap().len(), 2);
    }

    /// #2064: a conversation's history is served in pages: the latest 50 messages, then the 50
    /// before a given message, oldest first, each saying whether older ones are left.
    #[test]
    fn history_is_served_in_pages_of_the_latest_50_then_those_before_a_message() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let (conversation, _) = store.start(local(), 1, |_| false).unwrap();
        fill_to(&store, &conversation.id, 120);
        let kept = store.get(&conversation.id).unwrap().unwrap();
        let shown = |before: Option<u64>| {
            let (page, more) = kept.page(before);
            (page.len(), page.first().map(|m| m.seq), more)
        };
        assert_eq!(shown(None), (50, Some(70), true));
        assert_eq!(shown(Some(70)), (50, Some(20), true));
        assert_eq!(shown(Some(20)), (20, Some(0), false));
        assert_eq!(shown(Some(0)), (0, None, false));
        assert_eq!(shown(Some(10_000)), shown(None));
        let held = kept.holding(kept.page(None).0);
        assert_eq!((held.id, held.messages.len()), (kept.id.clone(), 50));
    }
}
