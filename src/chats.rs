//! The owner's chat conversations (#1744): each **Ask an agent** conversation (with this
//! agent, a peer's agent, Microsoft 365 Copilot or a Work IQ agent) and each private chat with
//! peers. They are kept in the profile's `chats` folder as lead sessions are (see
//! [`crate::shelves`]): one owner-only JSON file each, written atomically under a lock, with
//! secrets redacted before it is written. At most [`MAX_AT_HAND`] are at hand; starting one
//! past that archives the one least recently active that isn't pinned or answering (at most
//! [`MAX_ARCHIVED`] are archived), so none is dropped. A deleted one can be brought back for
//! [`UNDO_MS`]; then it is removed with its images. Archiving, deleting and purging one each
//! write a line in the profile's audit log naming it by its id, never by its title or text,
//! which can quote an answer (see [`crate::audit::ConversationRecord`]). The owner may set a
//! retention ([`Settings::retention_days`], off by default) that deletes those archived or
//! untouched for that many days (see [`Conversation::retention_due`]).
//!
//! A conversation is titled after its first answer, here, from what was asked (see
//! [`title_after`]), unless the owner named it: no model or peer is asked to title it. A
//! conversation never goes whole to a model or a peer. A question asked in it goes with only
//! the earlier turns its own responder answered there: a Work IQ responder's for the same
//! account (see [`Conversation::workiq_turns`]), and a peer's agent's unless the owner turned
//! that off for it (#2061, see [`Conversation::follow_up`]), the latest of them chosen alike
//! (see [`Turns`]). This agent's model gets the question alone. One that holds Microsoft 365
//! content is marked so ([`Conversation::m365`]). The next steps in Microsoft 365 its answers
//! offer are kept with it ([`Conversation::actions`], see [`crate::chat_actions`]), and those
//! through the owner's other tools ([`Conversation::tool_actions`], see
//! [`crate::chat_tools`]).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::audit::{AuditLog, ConversationEvent, ConversationRecord, ConversationWhy};
use crate::boundary;
use crate::chat_actions::{Action, MAX_KEPT, Status};
use crate::chat_tools::ToolAction;
use crate::develop::{check_title, cut, snippet, title_of};
use crate::images::{ImageRef, ImageStore, NewImage};
use crate::profile::{Profile, WorkIqAccount};
use crate::redact::redact;
use crate::shelves::{Kept, Kind, Moved, Shelved, Shelves};
use crate::store::write_atomic_private;
use crate::workiq::content::Source;

pub use crate::develop::check_query;
pub use crate::shelves::is_id;

/// The most conversations kept at hand; starting one past it archives the one least recently
/// active that isn't pinned or answering.
pub const MAX_AT_HAND: usize = 50;
/// The most archived conversations kept; past it, a conversation that would archive another
/// is refused (none is dropped).
pub const MAX_ARCHIVED: usize = 1_000;
/// How long a deleted conversation can be brought back.
pub const UNDO_MS: u64 = crate::develop::UNDO_MS;
/// The most messages a conversation keeps; a private chat past it goes on in a new one.
pub const MAX_MESSAGES: usize = 200;
/// How much of a message a conversation keeps, in characters.
pub const MAX_MESSAGE_CHARS: usize = 40_000;
/// The most conversations a search finds.
pub const MAX_FOUND: usize = 50;
/// The longest retention the owner may set, in days.
pub const MAX_RETENTION_DAYS: u32 = 3_650;
/// The most earlier turns a follow-up carries, Work IQ's and a peer's agent's alike (see
/// [`Turns`]).
pub const FOLLOW_UP_TURNS: usize = 6;
/// The most characters a follow-up's earlier turns take together, with the rule for external
/// content in front of them.
pub const FOLLOW_UP_CHARS: usize = 16_000;
/// How much of an earlier question a follow-up carries, in characters.
const FOLLOW_UP_QUESTION_CHARS: usize = 2_000;
/// How much of an earlier answer a follow-up carries, in characters.
const FOLLOW_UP_ANSWER_CHARS: usize = 6_000;
/// Where a peer's agent's earlier answers come from, as the envelope they go back to it in says.
const PEER_ANSWER: &str = "chat:your-answer";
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
    pub role: Role,
    pub text: String,
    pub at_ms: u64,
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
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// `text` as a conversation keeps it: trimmed, secrets redacted, cut at
/// [`MAX_MESSAGE_CHARS`].
fn kept_text(text: &str) -> String {
    cut(redact(text.trim()).0.trim(), MAX_MESSAGE_CHARS)
}

impl Message {
    fn new(role: Role, text: &str, at_ms: u64) -> Self {
        Self {
            role,
            text: kept_text(text),
            at_ms,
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
        }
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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

    /// Refused when it has no room for a question and its answer.
    pub fn check_room(&self) -> Result<()> {
        if self.messages.len() + 2 > MAX_MESSAGES {
            bail!(
                "this conversation has {} messages and keeps at most {MAX_MESSAGES}: start a \
                 new conversation to go on",
                self.messages.len()
            );
        }
        Ok(())
    }

    /// Adds the owner's `question` (see [`Message::question`]) for `with`, the responder
    /// that answers it, refused when it has no room for it and its answer. Its first message
    /// titles it until its first answer.
    pub fn ask(&mut self, with: With, question: Message) -> Result<()> {
        self.check_room()?;
        if self.messages.is_empty() && self.named_by == NamedBy::Message {
            self.title = title_of(&question.text);
        }
        self.with = with;
        self.updated_ms = question.at_ms;
        self.messages.push(question);
        Ok(())
    }

    /// Adds how the question asked as task `message.task` ended: its answer, or why none
    /// came, unless it has it already or has no room. Its first answer titles it (see
    /// [`title_after`]) unless the owner named it. Whether it added it.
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
        if known || end >= MAX_MESSAGES {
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
        self.messages.push(message);
        true
    }

    /// Adds a private message, the owner's or a peer's. Its first message titles it until
    /// the first reply from someone else, which titles it (see [`title_after`]) unless the
    /// owner named it.
    pub fn private_message(&mut self, message: Message) -> Result<()> {
        if self.messages.len() >= MAX_MESSAGES {
            bail!("this conversation has {MAX_MESSAGES} messages, the most it keeps");
        }
        match self.messages.first() {
            None if self.named_by == NamedBy::Message => self.title = title_of(&message.text),
            Some(first) if self.named_by == NamedBy::Message && first.by != message.by => {
                self.title = title_after(&first.text, &message.text);
                self.named_by = NamedBy::Answer;
            }
            _ => {}
        }
        self.updated_ms = self.updated_ms.max(message.at_ms);
        self.messages.push(message);
        Ok(())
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

    /// The turns whose answer `picked` picks, oldest first: each question with the answer it
    /// got, never one that got only word of why none came.
    fn turns_answered(&self, picked: impl Fn(&Message) -> bool) -> Vec<(&str, &str)> {
        self.messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m.role == Role::Answer && m.ended.is_none() && picked(m))
            .filter_map(|(at, answer)| {
                let (_, question) = self.question_before(at, answer.task?)?;
                Some((question.text.as_str(), answer.text.as_str()))
            })
            .collect()
    }

    /// The turns Work IQ responder `target` answered in it for `account` (see
    /// [`account_key`]), oldest first: each question with its answer. Only they go back to
    /// Work IQ, as the context of a question that goes on from them.
    pub fn workiq_turns(&self, target: &str, account: &str) -> Vec<(&str, &str)> {
        self.turns_answered(|m| {
            m.by.as_deref() == Some(target) && m.account.as_deref() == Some(account)
        })
    }

    /// What a question to peer `target` (its key, as [`With::Ask`] names it) carries of it
    /// (#2061): the turns that peer answered in it, the owner's questions to it with its
    /// answers, the latest of them chosen as Work IQ's are (see [`Turns`]). The peer gets back
    /// only what it answered and was asked, so nothing it hasn't seen: never a turn another
    /// responder answered (Microsoft 365, another peer or this agent's model), nor what was
    /// attached to a question. Those withheld are named, with why (see [`Withheld`]).
    pub fn follow_up(&self, target: &str) -> FollowUp {
        let mut turns = Turns::new(PEER_ANSWER);
        for (question, answer) in self.turns_answered(|m| m.by.as_deref() == Some(target)) {
            turns.remember(question, answer);
        }
        let withheld = self
            .messages
            .iter()
            .filter(|m| {
                m.role == Role::Answer && m.ended.is_none() && m.by.as_deref() != Some(target)
            })
            .map(|m| {
                if m.m365 {
                    Withheld::M365
                } else {
                    Withheld::Others
                }
            })
            .max();
        FollowUp { turns, withheld }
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

/// The earlier turns of a conversation that go with a follow-up, oldest first: Work IQ's (see
/// [`crate::workiq::conversation::Conversation`]) and a peer's agent's (see
/// [`Conversation::follow_up`]) are chosen alike (#2061). Each is a question, secrets redacted
/// and cut at 2,000 characters, with the answer the owner was shown, cut at 6,000, as external
/// content from `source`. Past [`FOLLOW_UP_TURNS`], or past [`FOLLOW_UP_CHARS`] with the rule
/// for external content, the oldest go first.
#[derive(Debug, Clone)]
pub struct Turns {
    /// Where the answers came from, as their envelope says.
    source: &'static str,
    kept: VecDeque<String>,
}

impl Turns {
    pub fn new(source: &'static str) -> Self {
        Self {
            source,
            kept: VecDeque::new(),
        }
    }

    /// Adds `question`, answered `answer`, as the latest turn; the oldest go past the limits.
    pub fn remember(&mut self, question: &str, answer: &str) {
        let question: String = redact(question)
            .0
            .chars()
            .take(FOLLOW_UP_QUESTION_CHARS)
            .collect();
        let answer: String = answer.chars().take(FOLLOW_UP_ANSWER_CHARS).collect();
        let turn = format!(
            "Question: {question}\nAnswer: {}",
            boundary::wrap(self.source, &answer)
        );
        self.kept.push_back(turn);
        while self.kept.len() > FOLLOW_UP_TURNS || self.chars() > FOLLOW_UP_CHARS {
            self.kept.pop_front();
        }
    }

    /// How many turns go.
    pub fn len(&self) -> usize {
        self.kept.len()
    }

    pub fn is_empty(&self) -> bool {
        self.kept.is_empty()
    }

    /// The turns as one text with the rule for external content in front, as Work IQ gets them
    /// beside a question; none without turns.
    pub fn context(&self) -> Option<String> {
        self.joined().map(|turns| boundary::guard(&turns))
    }

    /// The turns as one text, oldest first; none without turns.
    fn joined(&self) -> Option<String> {
        (!self.kept.is_empty()).then(|| {
            self.kept
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("\n\n")
        })
    }

    /// The characters they take, with the rule for external content in front of them.
    fn chars(&self) -> usize {
        boundary::DIRECTIVE.chars().count()
            + self
                .kept
                .iter()
                .map(|turn| turn.chars().count() + 2)
                .sum::<usize>()
    }
}

/// What a question to a peer's agent carries of the conversation it is asked in (#2061, see
/// [`Conversation::follow_up`]): the turns that peer answered there, and why the others were
/// withheld, when some were.
#[derive(Debug, Clone)]
pub struct FollowUp {
    turns: Turns,
    withheld: Option<Withheld>,
}

/// Why earlier turns of a conversation stay out of a follow-up to a peer's agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Withheld {
    /// Other responders answered them.
    Others,
    /// Other responders answered them, and some hold Microsoft 365 content.
    M365,
}

impl Withheld {
    /// What the question a peer's agent gets says of them.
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

impl FollowUp {
    /// Why earlier turns were withheld from it, when some were.
    pub fn withheld(&self) -> Option<Withheld> {
        self.withheld
    }

    /// The prompt a peer's agent gets for the owner's `question`: the earlier turns it
    /// answered, each answer as external content (with the rule for it in front), and why the
    /// others were withheld, then the question; the question alone when nothing came before.
    pub fn prompt(&self, question: &str) -> String {
        let turns = self.turns.joined();
        if turns.is_none() && self.withheld.is_none() {
            return question.to_owned();
        }
        let mut earlier = Vec::new();
        if let Some(turns) = turns {
            earlier.push(format!(
                "You answered these questions earlier in this conversation, oldest first:\n\n\
                 {turns}"
            ));
        }
        if let Some(withheld) = self.withheld {
            earlier.push(format!(
                "{} If the new question needs them, ask for what you need.",
                withheld.said()
            ));
        }
        boundary::guard(&format!(
            "## Earlier turns of this conversation\n\n{}\n\n## The new question\n\n{question}",
            earlier.join("\n\n")
        ))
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

impl Found {
    /// What `conversation` has of `needle` (lowercase); none when nothing.
    fn of(conversation: &Conversation, needle: &str) -> Option<Self> {
        let in_title = conversation.title.to_lowercase().contains(needle);
        let mut matching = conversation
            .messages
            .iter()
            .filter_map(|m| snippet(&m.text, needle).map(|snippet| (m, snippet)));
        let latest = matching.next_back();
        let messages = matching.count() + usize::from(latest.is_some());
        if !in_title && latest.is_none() {
            return None;
        }
        Some(Self {
            conversation: conversation.summary(),
            in_title,
            messages,
            latest: latest.map(|(m, snippet)| FoundMessage {
                at_ms: m.at_ms,
                role: m.role,
                snippet,
            }),
        })
    }
}

/// What the owner sets of how conversations are kept.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Deletes the conversations archived or untouched for this many days (see
    /// [`Conversation::retention_due`]), pinned ones aside; none (the default): they are
    /// kept until the owner deletes them.
    pub retention_days: Option<u32>,
}

impl Settings {
    fn check(&self) -> Result<()> {
        if let Some(days) = self.retention_days
            && !(1..=MAX_RETENTION_DAYS).contains(&days)
        {
            bail!("the retention must be from 1 to {MAX_RETENTION_DAYS} days, not {days}");
        }
        Ok(())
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
    /// [`Conversation::ask`]), with the `images` sent with it kept beside it by its place;
    /// none if there is no such conversation at hand.
    pub fn ask(
        &self,
        id: &str,
        with: With,
        question: Message,
        images: &[NewImage],
    ) -> Result<Option<Conversation>> {
        self.ask_with(id, with, question, images, &[])
    }

    /// [`Conversations::ask`], keeping the text of the documents, topics and links attached to
    /// the question (#1840, see [`crate::attachments`]) beside its images, and what is told of
    /// them (never their text) with it: they go when it is purged, as its images do.
    pub fn ask_with(
        &self,
        id: &str,
        with: With,
        question: Message,
        images: &[NewImage],
        attached: &[crate::attachments::AttachedText],
    ) -> Result<Option<Conversation>> {
        let store = self.images(id)?;
        let asked = self.shelves.update(id, |conversation| {
            let at = conversation.messages.len();
            conversation.ask(with, question)?;
            if !images.is_empty() || !attached.is_empty() {
                let told = store.save_with(&at.to_string(), images, attached)?;
                conversation.messages[at].images = told;
                conversation.messages[at].attachments = crate::attachments::told(attached);
            }
            Ok(())
        })?;
        Ok(asked.map(|(conversation, ())| conversation))
    }

    /// Keeps in conversation `id` (at hand or archived) how the question asked as task
    /// `message.task` ended (see [`Conversation::answered`]). Returns it and whether it was
    /// added; none if there is no such conversation.
    pub fn answered(&self, id: &str, message: Message) -> Result<Option<(Conversation, bool)>> {
        self.shelves
            .update_any(id, |conversation| Ok(conversation.answered(message)))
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
    /// in their conversation: the latest active at hand, else archived, with room for it (an
    /// archived one comes back at hand when room can be made), else a new one. Returns it,
    /// and the id of another one archived to make room.
    pub fn keep_private(
        &self,
        members: Vec<String>,
        message: Message,
        now_ms: u64,
        busy: impl Fn(&str) -> bool,
    ) -> Result<(Conversation, Option<String>)> {
        let with = With::Private { members };
        let (conversation, (), archived) = self.shelves.change_or_start(
            |conversation| conversation.with == with && conversation.messages.len() < MAX_MESSAGES,
            |id| Conversation::new(id, with.clone(), now_ms),
            |conversation| conversation.private_message(message),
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

    /// The conversations, at hand and archived, whose title or messages have `query` (see
    /// [`check_query`]), whatever its case; the latest active first.
    pub fn search(&self, query: &str) -> Result<Vec<Found>> {
        let needle = query.to_lowercase();
        let mut found = Vec::new();
        for conversations in [self.list()?, self.archived()?] {
            found.extend(
                conversations
                    .iter()
                    .filter_map(|conversation| Found::of(conversation, &needle)),
            );
        }
        found.sort_by(|a, b| {
            (b.conversation.last_activity_ms, &b.conversation.id)
                .cmp(&(a.conversation.last_activity_ms, &a.conversation.id))
        });
        Ok(found)
    }

    /// Forgets, with their images and an audit line each, the deleted conversations that
    /// can't be brought back any more as of `now_ms`; returns when the first of those left
    /// can't be (none when none is left).
    pub fn purge_deleted(&self, now_ms: u64) -> Result<Option<u64>> {
        self.shelves.purge_deleted(now_ms)
    }

    fn settings_path(&self) -> PathBuf {
        self.dir.join("settings.json")
    }

    /// The owner's settings: the defaults (no retention) until they change them.
    pub fn settings(&self) -> Result<Settings> {
        let path = self.settings_path();
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("parsing {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Saves `settings`, refused when the retention is out of its range.
    pub fn set_settings(&self, settings: Settings) -> Result<Settings> {
        settings.check()?;
        let _lock = self.shelves.lock()?;
        write_atomic_private(
            &self.settings_path(),
            &serde_json::to_vec_pretty(&settings)?,
        )?;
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
        let path = dir.path().join("chats").join(format!("{id}.json"));
        let file = std::fs::read_to_string(&path).unwrap();
        assert!(
            !file.contains(&secret) && file.contains("[REDACTED"),
            "{file}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{mode:o}");
            let dir_mode = std::fs::metadata(dir.path().join("chats"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(dir_mode & 0o077, 0, "{dir_mode:o}");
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
                .ask_with(&id, with, question, &[], attached)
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

        let follow = kept.follow_up(&reader);
        assert_eq!(follow.withheld(), Some(Withheld::M365));
        let prompt = follow.prompt("Turn that into a reply");
        assert!(prompt.starts_with(boundary::DIRECTIVE), "{prompt}");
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
        let prompt = kept.follow_up(&builder).prompt("Still green?");
        assert!(prompt.contains("Question: Is the build green?\nAnswer: "));
        assert!(!prompt.contains("Dear Sunrise") && !prompt.contains("TruGreen"));
        assert!(prompt.contains(Withheld::M365.said()), "{prompt}");
        assert_eq!(
            kept.follow_up(&"3".repeat(64)).prompt("Who reviews it?"),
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
            going_on.follow_up(&builder).prompt("Is it green?"),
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
        assert_eq!(alone.follow_up(&builder).prompt("Green?"), "Green?");
        let yes = Message::answer(&builder, "Yes.", 8, 202);
        let (alone, _) = store.answered(&alone.id, yes).unwrap().unwrap();
        let follow = alone.follow_up(&builder);
        assert_eq!(follow.withheld(), None);
        let prompt = follow.prompt("And tomorrow?");
        assert!(prompt.contains("Question: Green?\nAnswer: "), "{prompt}");
        assert!(!prompt.contains("withheld"), "{prompt}");
    }

    /// #2061: a follow-up to a peer's agent carries its latest 6 turns within 16,000
    /// characters, as Work IQ's do, after a restart too: the oldest go first.
    #[test]
    fn a_follow_up_to_a_peer_carries_its_latest_6_turns_within_16000_characters() {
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
        let follow = store.get(&id).unwrap().unwrap().follow_up(&peer);
        assert_eq!(follow.turns.len(), FOLLOW_UP_TURNS);
        let prompt = follow.prompt("Next?");
        assert!(!prompt.contains("turn-0") && !prompt.contains("turn-1"));
        assert!(prompt.find("turn-2").unwrap() < prompt.find("turn-7").unwrap());

        let long = "a".repeat(7_500);
        let large = ["First large turn", "Second large turn", "Third large turn"];
        for (task, question) in (10..).zip(large) {
            turn(question, &long, task);
        }
        let follow = store.get(&id).unwrap().unwrap().follow_up(&peer);
        let carried = follow.turns.context().unwrap();
        assert!(carried.chars().count() <= FOLLOW_UP_CHARS);
        let prompt = follow.prompt("Next?");
        assert!(!prompt.contains("First large turn"));
        assert!(prompt.contains("Second large turn") && prompt.contains("Third large turn"));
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
        assert!(!trash.join(format!("{}.json", gone.id)).exists());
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
            .ask_with(&conversation.id, local(), question, &[], attached)
            .unwrap()
            .unwrap();
        let told = &asked.messages[0].attachments;
        assert_eq!((told[0].name.as_str(), told[0].chars), ("albums.md", 23));
        let file = dir
            .path()
            .join("chats")
            .join(format!("{}.json", conversation.id));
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
            };
            assert!(store.set_settings(wrong).is_err(), "{days}");
        }
        let week = Settings {
            retention_days: Some(7),
        };
        store.set_settings(week).unwrap();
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

        store
            .shelves
            .update(&first.id, |conversation| {
                while conversation.messages.len() < MAX_MESSAGES {
                    conversation
                        .messages
                        .push(Message::private(None, "more", 6));
                }
                Ok(())
            })
            .unwrap()
            .unwrap();
        let next = keep(&pair, None, "One more", 7);
        assert_ne!(next.id, first.id);
        assert_eq!(next.messages.len(), 1);
    }
}
