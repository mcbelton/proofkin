//! The stand-in's log: `standin/log.jsonl` in the owner's profile, owner-only (see
//! docs/stand-in.md). It has an entry for each question from Teams or a peer that the stand-in
//! decided: when it was asked, who asked it (their ID and name), where, the question, the
//! decision and why, the reply, the sources, the model and its calls, and later whether the
//! reply was posted. Secrets are redacted from them before they are kept, as elsewhere in
//! Proofkin (see [`crate::redact`]).
//!
//! The queue is every taken message, every reply whose posting failed, and every answer the
//! stand-in would have given where it practices ("Would have answered", for the owner to grade;
//! see [`super::practice`]), that the owner hasn't marked done: `proofkin standin queue` lists
//! it, and `proofkin standin queue done <id>` marks one done. The log keeps a question for the
//! retention period the owner sets (see [`StandIn::retention`]), and one while it waits in the
//! queue, for at most [`QUEUE_DAYS`] days. The agent removes the rest when it starts and once a
//! day (see [`keep_pruned`]). A clarifying question the stand-in asked waits a day for its
//! asker's answer where it was asked (see [`awaiting`]). Neither the log nor the queue keeps
//! the messages before a question, which reach the model only (see [`Question::before`]).
//!
//! The log stays on the owner's machine: it is never sent to peers, and never goes into
//! evidence runs or the audit log, which only notes that the stand-in decided a question, with
//! the kind of decision (see [`crate::audit::StandInRecord`]). `proofkin standin ask` keeps
//! nothing here.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::channels::Thread;
use super::confidence::{Applied, Confidence};
use super::drafting::{Kind, same_question};
use super::drafts::Draft;
use super::listening::{Listed, OffSubject};
use super::practice::{Graded, Practice};
use super::reactions::{Reacted, Reaction};
use super::rule_of_two::Held;
use super::writing::Writing;
use super::{
    DAY_SECS, Decision, Judgment, Lacking, ModelUse, Posted, Question, Source, StandIn, answers,
    duration_secs, indented,
};
use crate::audit::AuditLog;
use crate::plan::timeout_text;
use crate::profile::Profile;
use crate::redact::redact;
use crate::store::{FileLock, write_atomic_private};

/// How long a taken message may wait in the queue for the owner to mark it done, in days,
/// even past the log's retention period.
pub const QUEUE_DAYS: u32 = 90;

/// [`QUEUE_DAYS`] in seconds.
const QUEUE_SECS: u64 = QUEUE_DAYS as u64 * DAY_SECS;

/// How the log shows a dry run's reply (see [`Posting::DryRun`]).
pub const DRY_RUN: &str = "dry run: would reply, nothing was posted";

/// How the log shows the reply of a place that practices (see [`Posting::Practice`]).
pub const PRACTICE: &str = "practice: would reply, nothing was posted where it practices";

/// Who asked a question, as the log keeps them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Who {
    /// Their ID: an email address, a Teams user ID, or a peer's name.
    pub id: String,
    /// Their name, as they showed.
    pub name: String,
}

/// Whether the stand-in's reply was posted, added to the question's entry later (see
/// [`record_posting`]), or that it was a dry run that posted nothing (see [`record_dry_run`]),
/// or asked where it practices, posting nothing either (see [`record_practice`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "kebab-case")]
pub enum Posting {
    /// A dry run: the stand-in would reply, but Teams replies are off, so nothing was posted.
    /// The limits count it as a reply, as they would the reply.
    DryRun,
    /// The question was asked in a place where the stand-in practices (see
    /// [`super::listening::PlaceStatus`]): it would reply, but posts nothing there, whether
    /// Teams replies are on or off. The limits count it as a reply, as they would the reply.
    Practice,
    /// The reply was posted.
    Posted {
        /// When, in seconds since the Unix epoch.
        at: u64,
        /// The posted message's ID.
        id: String,
    },
    /// Posting the reply failed.
    Failed {
        /// When, in seconds since the Unix epoch.
        at: u64,
        /// What went wrong.
        error: String,
    },
}

impl Posting {
    /// The result in words: "dry run: would reply, nothing was posted", "practice: would
    /// reply, …", "posted *time* (message *id*)" or "failed *time*: *error*".
    pub fn describe(&self) -> String {
        match self {
            Self::DryRun => DRY_RUN.to_owned(),
            Self::Practice => PRACTICE.to_owned(),
            Self::Posted { at, id } => format!("posted {} (message {id})", time(*at)),
            Self::Failed { at, error } => format!("failed {}: {error}", time(*at)),
        }
    }

    /// The result with secrets redacted.
    fn redacted(self) -> Self {
        match self {
            Self::DryRun => Self::DryRun,
            Self::Practice => Self::Practice,
            Self::Posted { at, id } => Self::Posted {
                at,
                id: redacted(&id),
            },
            Self::Failed { at, error } => Self::Failed {
                at,
                error: redacted(&error),
            },
        }
    }
}

/// A question in the stand-in's log, and what became of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Its ID in the log, for `proofkin standin queue done`: 8 hexadecimal digits.
    pub id: String,
    /// When it was asked, in seconds since the Unix epoch.
    pub at: u64,
    /// Who asked it.
    pub asker: Who,
    /// Where it was asked: the chat's ID, or the peer's.
    #[serde(rename = "where")]
    pub chat: String,
    /// Where it was asked, named for the owner to read (see [`Question::chat_name`]); none for
    /// a peer's question, where nothing names it, and in entries logged before the log kept
    /// it. [`Entry::chat_shown`] names it either way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_name: Option<String>,
    /// The question's own ID (in Teams, the message's), so it is decided once and gets one
    /// reply at most; none in entries logged before it was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_id: Option<String>,
    /// For a question in a watched channel, the ID of the channel's team, so the owner's answer
    /// goes in the question's thread (see [`Entry::thread`]); none for a chat's or a peer's
    /// question, and in entries logged before it was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    /// For a question in a watched channel, the ID of its thread's first message, which the
    /// owner's answer replies to; none as for [`Entry::team_id`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_id: Option<String>,
    /// The question.
    pub question: String,
    /// The question's formatting, for the owner's reading pane: its Teams HTML through the
    /// sanitizer (see [`Question::html`]), with secrets redacted; none for a question in plain
    /// text, and in entries logged before the log kept it. The API sanitizes it again before
    /// it gives it (see [`super::teams_html::question_html`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_html: Option<String>,
    /// What the stand-in decided.
    pub decision: Decision,
    /// The rule that decided it, 0 to 8 (see [`Judgment::rule`]).
    pub rule: u8,
    /// Why, in words: the last of its reasons.
    pub reason: String,
    /// Every reason, in order (see [`Judgment::reasons`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
    /// The topic the model routed the question to, if it routed it to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    /// The reply the asker gets, the label first: none for a skip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    /// For a reply the stand-in gave while the owner was away, whether it said the away line,
    /// which each conversation hears once an absence (see [`super::conversations`]); none for
    /// any other entry, and in entries logged before the log kept it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away_line: Option<bool>,
    /// The sources of an answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<Source>,
    /// The provider and the model the stand-in asked, if it asked one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Each call to the model for the question, by its step (topic routing, the answer and
    /// the grounding check), and what the calls used, as the provider reported it; none when
    /// the model wasn't called, and in entries logged before the log kept it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_use: Option<ModelUse>,
    /// Whether the reply was posted, once that is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posting: Option<Posting>,
    /// When the owner marked a taken message done, in seconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<u64>,
    /// The answers the owner wrote to it from the queue, oldest first, each with whether it
    /// was sent to the asker and the topic it was saved to (see [`record_answer`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<OwnerAnswer>,
    /// For an answer the grounding check passed, how sure the stand-in was of it, with how
    /// each signal counted (see [`Confidence`]); none for any other entry, and in entries
    /// logged before the log kept it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<Confidence>,
    /// The thresholds that decided by the score, each with where it comes from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thresholds: Option<Applied>,
    /// An answer held as a draft for the owner, and whether they sent, edited or discarded it
    /// (see [`super::drafts`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<Draft>,
    /// The owner's mark on an answer, right or wrong, from the digest or the log (see
    /// [`mark`]): the history signal of the topic's next answers counts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark: Option<Mark>,
    /// What the writing step did with the reply: the tone it wrote it in, and the reply in
    /// Teams HTML as it was posted, or why the template reply went instead (see
    /// [`super::writing`]); none without a reply, and in entries logged before the log kept it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writing: Option<Writing>,
    /// For a question that mentions the owner, in a place set to suggest or add reactions:
    /// the reaction the stand-in picked, why, and whether it was suggested or added (see
    /// [`super::reactions`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reaction: Option<Reaction>,
    /// For an answer the stand-in would have posted where it practices: the answer, which
    /// waits in the queue as "Would have answered" for the owner to grade, and their grade
    /// (see [`super::practice`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub practice: Option<Practice>,
    /// For a question off the subject of the place the owner listed where it was asked: what
    /// the stand-in did with it there, staying quiet or taking a message (see
    /// [`Judgment::off_subject`]); none for any other entry, and in entries logged before the
    /// log kept it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off_subject: Option<OffSubject>,
    /// For a message taken, what the stand-in lacked to answer it, when the owner can add it
    /// (see [`Lacking`]): the digest groups those no source covered as knowledge gaps (see
    /// [`super::digest`]). None for any other entry, and in entries logged before the log kept
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lacking: Option<Lacking>,
    /// For an answer that would have posted but a rule held as a draft for the owner, what
    /// held it: the reason, the topic and its MCP tools (see [`super::rule_of_two`]); none for
    /// any other entry, and in entries logged before the log kept it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_by: Option<Held>,
    /// The questions the stand-in's drafts asked the owner about it while it waited in the
    /// queue, oldest first, each with the owner's answer once given (see
    /// [`super::drafting`]); kept across drafts. Once the question is answered or done, those
    /// still open are dropped, and those answered stay as long as the entry, so the owner can
    /// still choose to remember them (see [`super::remembering`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asked_owner: Vec<AskedOwner>,
}

/// A question the stand-in's draft asked the owner about a message in the queue, before
/// drafting a response to it (see [`super::drafting`]), and the owner's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskedOwner {
    /// The question, on one line.
    pub question: String,
    /// The message it comes from, as the draft's prompt shows it, like `[before] Megan
    /// Bowen`, or `the question`; empty for a question the owner gave.
    #[serde(default)]
    pub from: String,
    /// The owner's answer, their own words; none while the question is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// The kind of response the draft that asked it suggested; none for a question the owner
    /// gave, and in entries logged before the log kept it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    /// Why that kind, on one line, as the draft gave it; none as for `kind`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// Where the owner chose to remember this answer (see [`super::remembering`]); none until
    /// they do, and again once they change the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remembered: Option<Remembered>,
}

/// When and where the owner chose to remember their answer to a question a draft asked them:
/// as a memory item, or as an FAQ entry of a topic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remembered {
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    /// The sensitivity labels the owner picked; empty when they picked none.
    pub labels: Vec<String>,
    /// The memory item's ID (see [`super::remembering::Item`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// The topic whose knowledge got the FAQ entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved: Option<Saved>,
}

/// The owner's mark on an answer the stand-in gave (see [`mark`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Mark {
    /// The answer was right.
    Right,
    /// The answer was wrong.
    Wrong,
}

impl Mark {
    /// The mark in a word: right or wrong.
    pub fn name(self) -> &'static str {
        match self {
            Self::Right => "right",
            Self::Wrong => "wrong",
        }
    }
}

/// An answer the owner wrote to a question in the queue (see [`super::answers`]), and what
/// became of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerAnswer {
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    /// The answer, as the owner wrote it.
    pub text: String,
    /// Whether it was posted in the asker's chat, or failed to; none when it wasn't to be sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<Posting>,
    /// Where it was saved as an FAQ entry; none when it wasn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved: Option<Saved>,
    /// Whether it started from the stand-in model's draft (see [`super::drafting`]): it was
    /// then sent and saved with the stand-in's AI label and the line saying the owner reviewed
    /// it; the log keeps the text as the owner sent it, without them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub drafted: bool,
}

/// Where the owner's answer was saved as an FAQ entry: the stand-in topic, and the knowledge
/// base topic it answers from that the entry was added to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    pub topic: String,
    pub knowledge: String,
}

impl OwnerAnswer {
    /// The answer in words: when, what it said, whether it was sent and where it was saved.
    pub fn describe(&self) -> String {
        let mut text = format!("{} {:?}", time(self.at), self.text);
        if self.drafted {
            text.push_str("\nfrom the stand-in's draft, with its AI label and your review");
        }
        match &self.sent {
            Some(Posting::Posted { at, id }) => {
                text.push_str(&format!("\nsent to the asker {} (message {id})", time(*at)))
            }
            Some(Posting::Failed { at, error }) => {
                text.push_str(&format!("\nnot sent {}: {error}", time(*at)));
            }
            Some(Posting::DryRun | Posting::Practice) | None => {}
        }
        if let Some(saved) = &self.saved {
            text.push_str(&format!(
                "\nsaved to the topic {} (knowledge base topic {}) as an FAQ entry",
                saved.topic, saved.knowledge
            ));
        }
        text
    }

    /// The answer with secrets redacted.
    fn redacted(self) -> Self {
        Self {
            at: self.at,
            text: redacted(&self.text),
            sent: self.sent.map(Posting::redacted),
            saved: self.saved,
            drafted: self.drafted,
        }
    }
}

impl Entry {
    /// The entry `id` for `question`, asked in `thread` of a watched channel if given, decided
    /// as `judged`, with secrets redacted from its text.
    fn of(id: String, question: &Question, thread: Option<&Thread>, judged: &Judgment) -> Self {
        Self {
            id,
            at: question.at,
            asker: Who {
                id: redacted(&question.asker.id),
                name: redacted(&question.asker.name),
            },
            chat: redacted(&question.chat),
            chat_name: question.chat_name.as_deref().map(redacted),
            question_id: Some(redacted(&question.id)),
            team_id: thread.map(|thread| redacted(&thread.team)),
            root_id: thread.map(|thread| redacted(&thread.root)),
            question: redacted(&question.text),
            question_html: question.html.as_deref().map(redacted),
            decision: judged.decision,
            rule: judged.rule,
            reason: redacted(&judged.reason),
            reasons: all_redacted(&judged.reasons),
            topic: judged.topic.as_deref().map(redacted),
            reply: judged.reply.as_ref().map(|reply| redacted(reply.text())),
            away_line: judged.reply.as_ref().and(judged.away_line),
            sources: judged.sources.iter().map(redacted_source).collect(),
            model: judged.model.clone(),
            model_use: (!judged.model_use.calls.is_empty()).then(|| judged.model_use.clone()),
            posting: None,
            done: None,
            answers: Vec::new(),
            confidence: judged.confidence.clone(),
            thresholds: judged.thresholds,
            draft: judged.draft.clone().map(redacted_draft),
            mark: None,
            writing: judged.writing.clone().map(redacted_writing),
            reaction: None,
            practice: None,
            off_subject: judged.off_subject,
            lacking: judged.lacking,
            held_by: judged
                .draft
                .as_ref()
                .and_then(|draft| draft.held_by.clone())
                .map(redacted_held),
            asked_owner: Vec::new(),
        }
    }

    /// The thread of the watched channel the question was asked in, when the entry has both
    /// its team's ID and its first message's: none for a chat's or a peer's question, and for
    /// a channel's logged before the log kept its thread.
    pub fn thread(&self) -> Option<Thread> {
        Some(Thread {
            team: self.team_id.clone()?,
            root: self.root_id.clone()?,
        })
    }

    /// The question as the owner reads it: each line's trailing whitespace trimmed, and each
    /// run of blank lines one blank line, as the watcher keeps a new question's text (see
    /// [`super::text::readable_lines`]), for entries logged before it did.
    pub fn question_shown(&self) -> String {
        super::text::readable_lines(&self.question)
    }

    /// Where it was asked, as the owner reads it, never by a Teams chat's or channel's raw ID:
    /// the name the watcher gave it (see [`Entry::chat_name`]), or, for an entry logged
    /// without one, a Teams channel, the owner's chat with the asker, a group or meeting chat
    /// with them, or, for a peer's question, the peer.
    pub fn chat_shown(&self) -> String {
        let named = self.chat_name.as_deref().map(str::trim);
        if let Some(name) = named.filter(|name| !name.is_empty()) {
            return name.to_owned();
        }
        let chat = self.chat.trim().to_ascii_lowercase();
        if self.team_id.is_some() || self.root_id.is_some() || super::channels::is_channel(&chat) {
            return "a Teams channel".to_owned();
        }
        if !chat.starts_with("19:") {
            return self.chat.clone();
        }
        let asker = &self.asker.name;
        if chat.ends_with("@unq.gbl.spaces") {
            format!("your chat with {asker}")
        } else if chat.starts_with("19:meeting_") {
            format!("a meeting chat with {asker}")
        } else {
            format!("a group chat with {asker}")
        }
    }

    /// Whether it waits in the queue at `now`: a taken message, a reply whose posting failed,
    /// or an answer the stand-in would have posted where it practices, that the owner hasn't
    /// marked done or graded, asked less than [`QUEUE_DAYS`] days before.
    pub fn waits(&self, now: u64) -> bool {
        self.queued() && self.done.is_none() && now.saturating_sub(self.at) < QUEUE_SECS
    }

    /// Whether it goes into the queue: a taken message, a reply whose posting failed (the
    /// stand-in never retries it, so the owner answers it), or an answer the stand-in would
    /// have posted where it practices, for the owner to grade ("Would have answered").
    fn queued(&self) -> bool {
        self.decision == Decision::TakeMessage
            || matches!(self.posting, Some(Posting::Failed { .. }))
            || self.practice.is_some()
    }

    /// Whether the log keeps it at `now`, with a retention period of `retention_secs`: when it
    /// was asked less than that before, or waits in the queue.
    pub fn kept(&self, now: u64, retention_secs: u64) -> bool {
        now.saturating_sub(self.at) < retention_secs || self.waits(now)
    }

    /// The entry as `proofkin standin log` and `queue` print it: its ID and when it was asked,
    /// then who asked, where (with the channel's thread), the question, the decision and its
    /// rule, why, the topic, the sources, the model with its calls and what they used, the
    /// reply, whether it was posted, when it was marked done, and the owner's answers.
    pub fn describe(&self) -> String {
        let place = match self.thread() {
            Some(thread) => format!(
                "{} (the thread of message {}, team {})",
                self.chat, thread.root, thread.team
            ),
            None => self.chat.clone(),
        };
        let mut rows = vec![
            ("asker", format!("{} ({})", self.asker.name, self.asker.id)),
            ("where", place),
            ("question", format!("{:?}", self.question)),
            (
                "decision",
                format!("{} (rule {})", self.decision.name(), self.rule),
            ),
        ];
        if self.reasons.len() > 1 {
            rows.push(("reasons", self.reasons.join("\n")));
        } else {
            rows.push(("reason", self.reason.clone()));
        }
        if let Some(topic) = &self.topic {
            rows.push(("topic", topic.clone()));
        }
        if !self.sources.is_empty() {
            let topic = self.topic.as_deref().unwrap_or_default();
            let sources: Vec<String> = self
                .sources
                .iter()
                .map(|source| source.describe(topic))
                .collect();
            rows.push(("sources", sources.join("\n")));
        }
        let model = match (&self.model, &self.model_use) {
            (Some(model), Some(used)) => Some(format!("{model}: {}", used.describe())),
            (Some(model), None) => Some(model.clone()),
            (None, used) => used.as_ref().map(ModelUse::describe),
        };
        if let Some(model) = model {
            rows.push(("model", model));
        }
        if let Some(confidence) = &self.confidence {
            rows.push(("score", confidence.describe()));
        }
        if let Some(applied) = &self.thresholds {
            rows.push(("applied", applied.describe()));
        }
        let reply = match &self.reply {
            Some(reply) => reply.clone(),
            None => "none: the asker sees nothing".to_owned(),
        };
        rows.push(("reply", reply));
        if let Some(writing) = &self.writing {
            rows.push(("written", writing.describe()));
        }
        if let Some(draft) = &self.draft {
            rows.push(("draft", draft.describe()));
        }
        if let Some(held) = &self.held_by {
            rows.push(("held by", held.describe()));
        }
        if let Some(practice) = &self.practice {
            rows.push(("practice", practice.describe()));
        }
        if let Some(posting) = &self.posting {
            rows.push(("posting", posting.describe()));
        }
        if let Some(reaction) = &self.reaction {
            rows.push(("reaction", reaction.describe()));
        }
        if let Some(mark) = self.mark {
            rows.push(("marked", mark.name().to_owned()));
        }
        if let Some(done) = self.done {
            rows.push(("done", time(done)));
        }
        for answer in &self.answers {
            rows.push(("answered", answer.describe()));
        }
        let mut text = format!("{}  {}\n", self.id, time(self.at));
        for (field, value) in rows {
            text.push_str(&format!("  {field:<9} {}\n", indented(&value)));
        }
        text
    }
}

/// `text` with its secrets redacted (see [`crate::redact::redact`]).
pub(super) fn redacted(text: &str) -> String {
    redact(text).0
}

/// `texts`, each with its secrets redacted.
fn all_redacted(texts: &[String]) -> Vec<String> {
    texts.iter().map(String::as_str).map(redacted).collect()
}

/// `source` with secrets redacted from its title, link and section.
fn redacted_source(source: &Source) -> Source {
    Source {
        title: redacted(&source.title),
        link: source.link.as_deref().map(redacted),
        section: source.section.as_deref().map(redacted),
    }
}

/// `draft` with secrets redacted from its topic, answer and the answer's HTML, sources, who it
/// names for the rest and whether it was sent.
fn redacted_draft(draft: Draft) -> Draft {
    Draft {
        topic: redacted(&draft.topic),
        answer: redacted(&draft.answer),
        html: draft.html.as_deref().map(redacted),
        sources: draft.sources.iter().map(redacted_source).collect(),
        ask_for_rest: draft.ask_for_rest.as_deref().map(redacted),
        sent: draft.sent.map(Posting::redacted),
        held_by: draft.held_by.map(redacted_held),
        ..draft
    }
}

/// `held` with secrets redacted from its topic and the names of its MCP servers.
fn redacted_held(held: Held) -> Held {
    Held {
        reason: held.reason,
        topic: redacted(&held.topic),
        tools: all_redacted(&held.tools),
    }
}

/// `practice` with secrets redacted from its topic, answer, sources, who it names for the
/// rest, and the owner's edit of it and note on it.
pub(super) fn redacted_practice(practice: Practice) -> Practice {
    let graded = practice.graded.map(|graded| Graded {
        answer: graded.answer.as_deref().map(redacted),
        note: graded.note.as_deref().map(redacted),
        ..graded
    });
    Practice {
        topic: redacted(&practice.topic),
        answer: redacted(&practice.answer),
        sources: practice.sources.iter().map(redacted_source).collect(),
        ask_for_rest: practice.ask_for_rest.as_deref().map(redacted),
        graded,
        ..practice
    }
}
/// `writing` with secrets redacted from the written reply, its style note and why the
/// template went instead.
fn redacted_writing(writing: Writing) -> Writing {
    let mut tone = writing.tone;
    tone.style = tone.style.as_deref().map(redacted);
    Writing {
        tone,
        html: writing.html.as_deref().map(redacted),
        template: writing.template.as_deref().map(redacted),
    }
}

/// `at`, in seconds since the Unix epoch, as the log shows times: "2025-01-02 09:30 UTC".
pub(super) fn time(at: u64) -> String {
    i64::try_from(at)
        .ok()
        .and_then(|secs| chrono::DateTime::from_timestamp(secs, 0))
        .map_or_else(
            || at.to_string(),
            |time| time.format("%Y-%m-%d %H:%M UTC").to_string(),
        )
}

/// The entries in the log at `path`, oldest first as written: none when there is no log yet.
/// A line that isn't an entry (cut off by a crash) is skipped.
fn read(path: &Path) -> Result<Vec<Entry>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    Ok(text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect())
}

/// Writes `entries` to the log at `path` atomically, one JSON line each, owner-only.
fn write(path: &Path, entries: &[Entry]) -> Result<()> {
    let mut text = String::new();
    for entry in entries {
        text.push_str(&serde_json::to_string(entry)?);
        text.push('\n');
    }
    write_atomic_private(path, text.as_bytes())
}

/// Takes the lock on the log at `path`, making its folder first, owner-only (0700 on Unix), so
/// that changes from separate processes never overwrite each other. The practice's eval cases,
/// in the same folder, are locked the same way (see [`super::practice`]).
pub(super) fn lock(path: &Path) -> Result<FileLock> {
    let dir = path.parent().context("the stand-in's log has no folder")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("making {} owner-only", dir.display()))?;
    }
    FileLock::acquire(path)
}

/// A new entry ID: 8 hexadecimal digits that no entry in `entries` has.
fn new_id(entries: &[Entry]) -> String {
    loop {
        let id = uuid::Uuid::new_v4().simple().to_string()[..8].to_owned();
        if !entries.iter().any(|entry| entry.id == id) {
            return id;
        }
    }
}

/// Logs `question`, asked in `thread` of a watched channel if given, decided as `judged`, in
/// `profile`'s stand-in log, with secrets redacted, and notes in the audit log that the
/// stand-in decided a question, with the kind of decision only. For the questions the stand-in
/// gets from Teams and from peers: `proofkin standin ask` keeps nothing. Returns the entry as
/// logged, whose ID [`record_posting`] takes. Fails for an answer candidate, which the model
/// hasn't decided yet.
pub fn record(
    profile: &Profile,
    question: &Question,
    thread: Option<&Thread>,
    judged: &Judgment,
) -> Result<Entry> {
    log_entry(profile, question, thread, judged, None, None)
}

/// Logs `question`, decided as `judged`, as [`record`] does, for a dry run that posts nothing:
/// a reply the stand-in would post is marked [`Posting::DryRun`] at once.
pub fn record_dry_run(
    profile: &Profile,
    question: &Question,
    thread: Option<&Thread>,
    judged: &Judgment,
) -> Result<Entry> {
    let posting = judged.reply.as_ref().map(|_| Posting::DryRun);
    log_entry(profile, question, thread, judged, posting, None)
}

/// Logs `question`, decided as `judged`, as [`record`] does, asked in the place `place` the
/// owner listed, where the stand-in practices, posting nothing: a reply it would post is
/// marked [`Posting::Practice`] at once, and an answer waits in the queue as "Would have
/// answered", with its sources, for the owner to grade (see [`super::practice`]).
pub fn record_practice(
    profile: &Profile,
    question: &Question,
    thread: Option<&Thread>,
    judged: &Judgment,
    place: Option<&Listed>,
) -> Result<Entry> {
    let posting = judged.reply.as_ref().map(|_| Posting::Practice);
    let practice = Practice::of(judged, place).map(redacted_practice);
    log_entry(profile, question, thread, judged, posting, practice)
}

/// Logs `question`, asked in `thread` if given, decided as `judged`, with `posting` and the
/// answer it would have given where it practices, `practice` (see [`record`]).
fn log_entry(
    profile: &Profile,
    question: &Question,
    thread: Option<&Thread>,
    judged: &Judgment,
    posting: Option<Posting>,
    practice: Option<Practice>,
) -> Result<Entry> {
    if judged.decision == Decision::AnswerCandidate {
        bail!("the model hasn't decided the question yet: log it once it has");
    }
    let path = profile.standin_log_path();
    let entry = {
        let _lock = lock(&path)?;
        let mut entries = read(&path)?;
        let entry = Entry {
            posting,
            practice,
            ..Entry::of(new_id(&entries), question, thread, judged)
        };
        entries.push(entry.clone());
        write(&path, &entries)?;
        entry
    };
    AuditLog::new(profile.audit_path()).record_standin(entry.decision);
    Ok(entry)
}

/// Test only: logs `entry`, a question as the stand-in would have decided it, under a new ID,
/// and notes its decision in the audit log, as [`record`] does, without a question to judge.
/// The web UI's performance fixture (`e2e/perf/`, issue #3185) streams new queue items with it.
/// Returns the entry as logged.
#[cfg(any(test, feature = "test-peers"))]
pub fn record_entry(profile: &Profile, entry: Entry) -> Result<Entry> {
    let path = profile.standin_log_path();
    let entry = {
        let _lock = lock(&path)?;
        let mut entries = read(&path)?;
        let entry = Entry {
            id: new_id(&entries),
            ..entry
        };
        entries.push(entry.clone());
        write(&path, &entries)?;
        entry
    };
    AuditLog::new(profile.audit_path()).record_standin(entry.decision);
    Ok(entry)
}

/// Adds `posting`, whether the reply to the question `id` was posted, to its entry in
/// `profile`'s stand-in log, with secrets redacted. Returns the entry as changed.
pub fn record_posting(profile: &Profile, id: &str, posting: Posting) -> Result<Entry> {
    change(profile, id, |entry| {
        entry.posting = Some(posting.redacted());
        Ok(())
    })
}

/// Adds `reaction`, the one the stand-in picked for the question `id` and what became of it,
/// to its entry in `profile`'s stand-in log, with secrets redacted from why. Returns the
/// entry as changed.
pub fn record_reaction(profile: &Profile, id: &str, reaction: Reaction) -> Result<Entry> {
    change(profile, id, |entry| {
        let reacted = match reaction.reacted.clone() {
            Reacted::NotAdded { why } => Reacted::NotAdded {
                why: redacted(&why),
            },
            reacted => reacted,
        };
        entry.reaction = Some(Reaction {
            why: redacted(&reaction.why),
            reacted,
            ..reaction
        });
        Ok(())
    })
}

/// Dismisses the reaction the stand-in suggested for the question `id` in `profile`'s log at
/// `now`: it no longer waits in the owner's Waiting for you, and stays in the log. Fails for
/// a question without a suggestion that waits. Returns the entry as changed.
pub fn dismiss_reaction(profile: &Profile, id: &str, now: u64) -> Result<Entry> {
    change(profile, id, |entry| {
        let Some(reaction) = entry.reaction.as_mut().filter(|reaction| reaction.waits()) else {
            bail!(
                "the question {} has no suggested reaction waiting for you",
                entry.id
            );
        };
        reaction.dismissed = Some(now);
        Ok(())
    })
}

/// The questions in `profile`'s stand-in log whose suggested reaction waits for the owner
/// (see [`Reaction::waits`]), within the log's retention period `retention_secs` at `now`,
/// oldest first.
pub fn suggested(profile: &Profile, now: u64, retention_secs: u64) -> Result<Vec<Entry>> {
    let mut entries = read(&profile.standin_log_path())?;
    entries.retain(|entry| {
        entry.kept(now, retention_secs) && entry.reaction.as_ref().is_some_and(Reaction::waits)
    });
    entries.sort_by_key(|entry| entry.at);
    Ok(entries)
}

/// Marks the question `id` waiting in `profile`'s queue (a taken message, or a reply whose
/// posting failed) done at `now`, so it leaves the queue; one already done keeps the time it
/// was first marked. Fails for a question that doesn't go into the queue. Returns the entry as
/// changed.
pub fn mark_done(profile: &Profile, id: &str, now: u64) -> Result<Entry> {
    change(profile, id, |entry| {
        if !entry.queued() {
            return Err(not_queued(entry));
        }
        entry.done.get_or_insert(now);
        Ok(())
    })
}

/// Why the question of `entry`, which the stand-in didn't take a message for, isn't in the
/// queue.
fn not_queued(entry: &Entry) -> anyhow::Error {
    anyhow::anyhow!(
        "the question {} isn't in the queue: the stand-in decided {} for it, and only taken \
         messages, replies that failed to post and answers it would have given where it \
         practices wait for you",
        entry.id,
        entry.decision.name()
    )
}

/// The question `id` (trimmed) waiting in `profile`'s queue at `now` (see [`Entry::waits`]).
/// Fails, saying why, for an ID the log doesn't have and for a question that doesn't wait.
pub fn waiting(profile: &Profile, id: &str, now: u64) -> Result<Entry> {
    let id = id.trim();
    let entry = read(&profile.standin_log_path())?
        .into_iter()
        .find(|entry| entry.id == id)
        .with_context(|| format!("the stand-in's log has no question {id:?}"))?;
    if !entry.queued() {
        return Err(not_queued(&entry));
    }
    if let Some(done) = entry.done {
        bail!(
            "the question {id} no longer waits for you: it was marked done {}",
            time(done)
        );
    }
    if !entry.waits(now) {
        bail!(
            "the question {id} no longer waits for you: it left the queue after {QUEUE_DAYS} \
             days"
        );
    }
    Ok(entry)
}

/// Adds `answer`, the owner's answer to the question `id` in `profile`'s queue, to its entry,
/// with secrets redacted, and marks the question done when the answer was (sending it didn't
/// fail); one already done keeps the time it was first marked. Fails for a question that
/// doesn't go into the queue. Returns the entry as changed.
pub fn record_answer(profile: &Profile, id: &str, answer: OwnerAnswer) -> Result<Entry> {
    change(profile, id, |entry| {
        if !entry.queued() {
            return Err(not_queued(entry));
        }
        if !matches!(answer.sent, Some(Posting::Failed { .. })) {
            entry.done.get_or_insert(answer.at);
        }
        entry.answers.push(answer.redacted());
        Ok(())
    })
}

/// Counts `used`, the model calls of a draft of the owner's answer to the question `id` in
/// `profile`'s stand-in log (see [`super::drafting`]), in its entry's model use, after the
/// calls it has. Returns the entry as changed.
pub(super) fn add_model_use(profile: &Profile, id: &str, used: &ModelUse) -> Result<Entry> {
    change(profile, id, |entry| {
        let total = entry.model_use.get_or_insert_with(ModelUse::default);
        total.calls.extend(used.calls.iter().cloned());
        if let Some(usage) = &used.usage {
            total.used(usage);
        }
        Ok(())
    })
}

/// Keeps what `keep` makes of the questions drafts asked the owner about the question `id` in
/// `profile`'s queue and the owner's answers (see [`Entry::asked_owner`]), with secrets
/// redacted: `keep` gets the entry as it is now, read holding the log's lock, so an answer
/// another request saved meanwhile isn't lost. An answer the entry had already, unchanged,
/// keeps where the owner remembered it, even if they chose that while the draft was made. A
/// question already done keeps only the answered ones (see [`change`]). Returns the entry as
/// changed.
pub(super) fn keep_asked(
    profile: &Profile,
    id: &str,
    keep: impl FnOnce(&Entry) -> Vec<AskedOwner>,
) -> Result<Entry> {
    change(profile, id, |entry| {
        let kept = keep(entry);
        let had = std::mem::take(&mut entry.asked_owner);
        entry.asked_owner = kept
            .into_iter()
            .map(|asked| {
                let question = redacted(&asked.question);
                let answer = asked.answer.as_deref().map(redacted);
                let remembered = had
                    .iter()
                    .find(|had| same_question(&had.question, &question) && had.answer == answer)
                    .and_then(|had| had.remembered.clone());
                AskedOwner {
                    question,
                    from: redacted(&asked.from),
                    answer,
                    kind: asked.kind,
                    why: asked.why.as_deref().map(redacted),
                    remembered,
                }
            })
            .collect();
        Ok(())
    })
}

/// Changes the draft held for the owner in the entry `id` of `profile`'s stand-in log with
/// `edit`, holding the log's lock, then redacts secrets from what it changed. Fails for an
/// entry without a draft. Returns the entry as changed; when `edit` fails, nothing is saved.
pub(super) fn change_draft(
    profile: &Profile,
    id: &str,
    edit: impl FnOnce(&mut Draft, &mut Option<u64>) -> Result<()>,
) -> Result<Entry> {
    change(profile, id, |entry| {
        let Some(draft) = entry.draft.as_mut() else {
            bail!("the question {} has no draft waiting for you", entry.id);
        };
        edit(draft, &mut entry.done)?;
        let changed = redacted_draft(draft.clone());
        *draft = changed;
        Ok(())
    })
}

/// Changes the answer the stand-in would have given where it practices, in the entry `id` of
/// `profile`'s stand-in log, with `edit`, holding the log's lock, then redacts secrets from
/// it. Fails for an entry without one. Returns the entry as changed; when `edit` fails,
/// nothing is saved.
pub(super) fn change_practice(
    profile: &Profile,
    id: &str,
    edit: impl FnOnce(&mut Practice, &mut Option<u64>) -> Result<()>,
) -> Result<Entry> {
    change(profile, id, |entry| {
        let Some(practice) = entry.practice.as_mut() else {
            bail!(
                "the question {} has no answer the stand-in would have given where it practices",
                entry.id
            );
        };
        edit(practice, &mut entry.done)?;
        *practice = redacted_practice(practice.clone());
        Ok(())
    })
}

/// Marks the answer `id` in `profile`'s stand-in log right or wrong (`mark`), or clears its
/// mark: the history signal of its topic's next answers counts it (see
/// [`super::confidence::History`]). Fails for a question the stand-in didn't answer: only an
/// answer it posted, or a draft the owner sent, can be marked; an answer it would have given
/// where it practices is graded instead (see [`super::practice`]). Returns the entry as
/// changed.
pub fn mark(profile: &Profile, id: &str, mark: Option<Mark>) -> Result<Entry> {
    change(profile, id, |entry| {
        if entry.practice.is_some() {
            bail!(
                "the question {} was asked where the stand-in practices, so it posted nothing: \
                 grade its answer instead (proofkin standin queue grade {})",
                entry.id,
                entry.id
            );
        }
        let answered =
            entry.decision == Decision::Answer || entry.draft.as_ref().is_some_and(Draft::was_sent);
        if !answered {
            bail!(
                "the question {} wasn't answered: the stand-in decided {} for it, and only its \
                 answers, and the drafts you sent, can be marked right or wrong",
                entry.id,
                entry.decision.name()
            );
        }
        entry.mark = mark;
        Ok(())
    })
}

/// Every question in `profile`'s stand-in log, oldest first as written, whatever its age: the
/// history signal reads them all (see [`super::confidence::History::of`]).
pub(super) fn all(profile: &Profile) -> Result<Vec<Entry>> {
    read(&profile.standin_log_path())
}

/// Changes the entry `id` (trimmed) in `profile`'s stand-in log with `edit`, holding the log's
/// lock; an entry it leaves done (answered or marked done) drops the questions its drafts
/// asked the owner that they didn't answer. Returns it as changed; when `edit` fails, nothing
/// is saved.
pub(super) fn change(
    profile: &Profile,
    id: &str,
    edit: impl FnOnce(&mut Entry) -> Result<()>,
) -> Result<Entry> {
    let id = id.trim();
    let path = profile.standin_log_path();
    let missing = || anyhow::anyhow!("the stand-in's log has no question {id:?}");
    if !path.exists() {
        return Err(missing());
    }
    let _lock = lock(&path)?;
    let mut entries = read(&path)?;
    let entry = entries
        .iter_mut()
        .find(|entry| entry.id == id)
        .ok_or_else(missing)?;
    edit(entry)?;
    if entry.done.is_some() {
        entry.asked_owner.retain(|asked| asked.answer.is_some());
    }
    let entry = entry.clone();
    write(&path, &entries)?;
    Ok(entry)
}

/// The questions waiting in `profile`'s queue at `now` (see [`Entry::waits`]), oldest first.
pub fn queue(profile: &Profile, now: u64) -> Result<Vec<Entry>> {
    let mut entries = read(&profile.standin_log_path())?;
    entries.retain(|entry| entry.waits(now));
    entries.sort_by_key(|entry| entry.at);
    Ok(entries)
}

/// The replies in `profile`'s stand-in log, as the limits count them (see
/// [`StandIn::judge`]): each entry with a reply whose posting didn't fail, a dry run's
/// included, in its chat, to its asker, at the time it was asked, for its question's ID (the
/// entry's ID for entries logged before the log kept the question's).
pub fn replies(profile: &Profile) -> Result<Vec<Posted>> {
    let entries = read(&profile.standin_log_path())?;
    Ok(entries
        .into_iter()
        .filter(|entry| entry.reply.is_some())
        .filter(|entry| !matches!(entry.posting, Some(Posting::Failed { .. })))
        .map(|entry| Posted {
            chat: entry.chat,
            question: entry.question_id.unwrap_or(entry.id),
            asker: entry.asker.id,
            at: entry.at,
        })
        .collect())
}

/// Whether `profile`'s stand-in log has an entry for the question `id` asked in `chat`: the
/// stand-in decides each question once.
pub fn decided(profile: &Profile, chat: &str, id: &str) -> Result<bool> {
    let (chat, id) = (redacted(chat), redacted(id));
    Ok(read(&profile.standin_log_path())?
        .iter()
        .any(|entry| entry.chat == chat && entry.question_id.as_deref() == Some(id.as_str())))
}

/// How long a clarifying question waits for its asker's answer, in seconds: a day after the
/// question it clarifies was asked (see [`awaiting`]).
pub const CLARIFYING_WAITS_SECS: u64 = DAY_SECS;

/// A clarifying question the stand-in asked that waits for its asker's answer (see
/// [`awaiting`]), as the log keeps it: its entry's ID, where it was asked, who it asked and
/// when the question it clarifies was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Awaited {
    /// The ID of its entry in the log.
    pub id: String,
    /// The chat's ID, or the watched channel's.
    pub chat: String,
    /// In a watched channel, the ID of its thread's first message.
    pub root: Option<String>,
    /// Who it asked, by their ID (see [`Who::id`]).
    pub asker: String,
    /// When the question it clarifies was asked, in seconds since the Unix epoch.
    pub at: u64,
}

impl Awaited {
    /// Whether a message from `sender` (their ID), sent at `at`, in seconds since the Unix
    /// epoch, in the chat `chat`, in the thread of the message `root` for a watched channel's,
    /// may be the answer it waits for: there, from its asker, after the question it clarifies
    /// and less than [`CLARIFYING_WAITS_SECS`] after it.
    pub fn awaits(&self, chat: &str, root: Option<&str>, sender: &str, at: u64) -> bool {
        self.chat == redacted(chat)
            && self.root == root.map(redacted)
            && self
                .asker
                .trim()
                .eq_ignore_ascii_case(redacted(sender).trim())
            && self.at < at
            && at < self.at.saturating_add(CLARIFYING_WAITS_SECS)
    }
}

/// The clarifying questions in `profile`'s stand-in log that wait for their askers' answers at
/// `now`: each question the stand-in asked to clarify (see [`Decision::Clarify`]) less than
/// [`CLARIFYING_WAITS_SECS`] before, whose reply wasn't a failed post (a dry run's counts, as
/// it would have been posted), and after which its asker asked nothing more in its chat, or
/// in its thread for a watched channel's. The watcher hears its asker's next message there,
/// whether it mentions the owner or not.
pub fn awaiting(profile: &Profile, now: u64) -> Result<Vec<Awaited>> {
    let entries = read(&profile.standin_log_path())?;
    Ok(waiting_answers(&entries)
        .filter(|awaited| now < awaited.at.saturating_add(CLARIFYING_WAITS_SECS))
        .collect())
}

/// The clarifying question in `profile`'s stand-in log that the question asked by `asker`
/// (their ID) at `at` in the chat `chat`, in `thread` for a watched channel's, answers, if it
/// does: the latest that waits there for that asker's answer then (see [`Awaited::awaits`]).
/// Its entry's ID.
pub fn clarified(
    profile: &Profile,
    chat: &str,
    thread: Option<&Thread>,
    asker: &str,
    at: u64,
) -> Result<Option<String>> {
    let entries = read(&profile.standin_log_path())?;
    let root = thread.map(|thread| thread.root.as_str());
    Ok(waiting_answers(&entries)
        .filter(|awaited| awaited.awaits(chat, root, asker, at))
        .max_by_key(|awaited| awaited.at)
        .map(|awaited| awaited.id))
}

/// Each clarifying question in `entries` whose reply wasn't a failed post, nor left unposted
/// where the stand-in practices, and after which its asker asked nothing more where it was
/// asked: no later entry from them in its chat, and in its thread for a watched channel's.
fn waiting_answers(entries: &[Entry]) -> impl Iterator<Item = Awaited> + '_ {
    let answered = |entry: &Entry| {
        entries.iter().any(|later| {
            later.at > entry.at
                && later.chat == entry.chat
                && later.root_id == entry.root_id
                && later.asker.id.eq_ignore_ascii_case(&entry.asker.id)
        })
    };
    entries
        .iter()
        .filter(|entry| entry.decision == Decision::Clarify && entry.reply.is_some())
        .filter(|entry| {
            !matches!(
                entry.posting,
                Some(Posting::Failed { .. } | Posting::Practice)
            )
        })
        .filter(move |entry| !answered(entry))
        .map(|entry| Awaited {
            id: entry.id.clone(),
            chat: entry.chat.clone(),
            root: entry.root_id.clone(),
            asker: entry.asker.id.clone(),
            at: entry.at,
        })
}

/// The replies the stand-in gave while the owner was away in the conversation of the chat
/// `chat`, or of its thread `thread` for a watched channel's question, to questions asked at
/// `since` or later, as `profile`'s log keeps them (see [`Entry::away_line`]): all but those
/// whose posting failed or that it left unposted where it practices, a dry run's included,
/// oldest first as written.
pub(super) fn conversation(
    profile: &Profile,
    chat: &str,
    thread: Option<&Thread>,
    since: u64,
) -> Result<Vec<Entry>> {
    let chat = redacted(chat);
    let root = thread.map(|thread| redacted(&thread.root));
    let mut entries = read(&profile.standin_log_path())?;
    entries.retain(|entry| {
        let unsaid = matches!(
            entry.posting,
            Some(Posting::Failed { .. } | Posting::Practice)
        );
        entry.chat == chat
            && entry.root_id == root
            && entry.at >= since
            && entry.away_line.is_some()
            && !unsaid
    });
    Ok(entries)
}

/// The questions in `profile`'s stand-in log at `now`, with a retention period of
/// `retention_secs` (see [`Entry::kept`]), oldest first: with `since`, only those asked at
/// most that many seconds before.
pub fn entries(
    profile: &Profile,
    now: u64,
    retention_secs: u64,
    since: Option<u64>,
) -> Result<Vec<Entry>> {
    let mut entries = read(&profile.standin_log_path())?;
    entries.retain(|entry| {
        let age = now.saturating_sub(entry.at);
        entry.kept(now, retention_secs) && since.is_none_or(|since| age <= since)
    });
    entries.sort_by_key(|entry| entry.at);
    Ok(entries)
}

/// Removes from `profile`'s stand-in log at `now` the questions older than its retention
/// period of `retention_secs`, but for the taken messages still waiting in the queue (see
/// [`Entry::kept`]). Returns how many it removed; with no log, it makes none.
pub fn prune(profile: &Profile, now: u64, retention_secs: u64) -> Result<usize> {
    let path = profile.standin_log_path();
    if !path.exists() {
        return Ok(0);
    }
    let _lock = lock(&path)?;
    let mut entries = read(&path)?;
    let before = entries.len();
    entries.retain(|entry| entry.kept(now, retention_secs));
    let removed = before - entries.len();
    if removed > 0 {
        write(&path, &entries)?;
    }
    Ok(removed)
}

/// [`prune`] now, with the retention period `profile`'s stand-in configuration sets.
pub fn prune_now(profile: &Profile) -> Result<usize> {
    let standin = StandIn::load(&profile.standin_path())?;
    prune(profile, retention_now(), standin.retention_secs())
}

/// Both the stand-in log and Inbox are pruned before the fixture's UI opens.
pub(crate) fn retention_now() -> u64 {
    #[cfg(feature = "test-peers")]
    if let Some(ms) = crate::test_peers::FIXTURE_MS.get() {
        return ms / 1000;
    }
    crate::runs::unix_now()
}

/// Prunes `profile`'s stand-in log now and then once a day, for as long as the agent runs
/// (see [`prune_now`]). A failure is reported, and the next day's try goes ahead.
pub async fn keep_pruned(profile: Profile) {
    loop {
        match prune_now(&profile) {
            Ok(0) => {}
            Ok(removed) => println!(
                "stand-in: removed {removed} question{} older than the retention period from \
                 the log",
                if removed == 1 { "" } else { "s" }
            ),
            Err(e) => eprintln!("warning: could not prune the stand-in's log: {e:#}"),
        }
        tokio::time::sleep(Duration::from_secs(DAY_SECS)).await;
    }
}

/// The time `text` gives for `proofkin standin log --since`, in seconds: a number and a unit
/// (s, m, h or d), like 2d.
pub fn parse_since(text: &str) -> std::result::Result<u64, String> {
    duration_secs(text).ok_or_else(|| {
        format!("--since is a number and a unit (s, m, h or d), like 2d, not {text:?}")
    })
}

/// What `proofkin standin log` prints for the profile `profile`: how many questions `entries`
/// has, from the last `since` seconds if given, then each of them.
pub fn describe_log(profile: &str, entries: &[Entry], since: Option<u64>) -> String {
    let within = since
        .map(|since| format!(" from the last {}", timeout_text(since)))
        .unwrap_or_default();
    let mut text = match entries.len() {
        0 => format!("profile '{profile}': no questions in the stand-in's log{within}\n"),
        1 => format!("profile '{profile}': 1 question in the stand-in's log{within}\n"),
        n => format!("profile '{profile}': {n} questions in the stand-in's log{within}\n"),
    };
    for entry in entries {
        text.push('\n');
        text.push_str(&entry.describe());
    }
    text
}

/// What `proofkin standin queue` prints for the profile `profile`: how many questions wait
/// for the owner, each of them with where sending an answer posts it (see
/// [`answers::send_to`]), how to answer one, and how to mark one done.
pub fn describe_queue(profile: &str, entries: &[Entry]) -> String {
    let mut text = match entries.len() {
        0 => return format!("profile '{profile}': no questions wait for you\n"),
        1 => format!("profile '{profile}': 1 question waits for you\n"),
        n => format!("profile '{profile}': {n} questions wait for you\n"),
    };
    for entry in entries {
        text.push('\n');
        text.push_str(&entry.describe());
        let send = match answers::send_to(entry) {
            Ok(to) => format!("posts your answer in {}", to.describe()),
            Err(why) => why,
        };
        text.push_str(&format!("  {:<9} {}\n", "send", indented(&send)));
        if entry.draft.as_ref().is_some_and(Draft::held) {
            let id = &entry.id;
            let draft = format!(
                "the stand-in's answer waits for you: send it with proofkin standin queue send \
                 {id} (--text TEXT edits it first), edit it with proofkin standin queue edit \
                 {id} --text TEXT, or discard it with proofkin standin queue discard {id}"
            );
            text.push_str(&format!("  {:<9} {}\n", "held", indented(&draft)));
        }
        if entry.practice.as_ref().is_some_and(|p| p.graded.is_none()) {
            let id = &entry.id;
            let grade = format!(
                "would have answered, where it practices: grade it with proofkin standin queue \
                 grade {id} good, small-edits --text TEXT (the answer as you edited it) or \
                 wrong [--note NOTE]; with good or small-edits, --save-to TOPIC also saves it as \
                 an FAQ entry"
            );
            text.push_str(&format!("  {:<9} {}\n", "grade", indented(&grade)));
        }
    }
    text.push_str(&format!(
        "\nTo answer one, sending your answer to the asker, saving it to a topic, or both: \
         proofkin standin queue answer <id> --text TEXT [--send] [--save-to TOPIC] --profile \
         {profile}\nOnce you have answered one yourself: proofkin standin queue done <id> \
         --profile {profile}\n"
    ));
    text
}

/// What `proofkin standin queue` prints, after the questions that wait, for the profile
/// `profile`: the reactions the stand-in suggested for questions that mention the owner, in
/// `entries` (see [`suggested`]), each with the question it goes with, and how to dismiss
/// one. Nothing when none waits.
pub fn describe_suggested(profile: &str, entries: &[Entry]) -> String {
    let mut text = match entries.len() {
        0 => return String::new(),
        1 => "\n1 suggested reaction waits for you\n".to_owned(),
        n => format!("\n{n} suggested reactions wait for you\n"),
    };
    for entry in entries {
        let Some(reaction) = &entry.reaction else {
            continue;
        };
        text.push_str(&format!("\n{}  {}\n", entry.id, time(entry.at)));
        let rows = [
            (
                "asker",
                format!("{} ({})", entry.asker.name, entry.asker.id),
            ),
            ("where", entry.chat.clone()),
            ("question", format!("{:?}", entry.question)),
            ("reaction", reaction.describe()),
        ];
        for (field, value) in rows {
            text.push_str(&format!("  {field:<9} {}\n", indented(&value)));
        }
    }
    text.push_str(&format!(
        "\nReact in Teams as it suggests, or not; then: proofkin standin queue dismiss <id> \
         --profile {profile}\n"
    ));
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::AuditRecord;
    use crate::standin::{Asker, Reply};

    /// A fixed time to log questions at, in seconds since the Unix epoch.
    const NOW: u64 = 1_800_000_000;

    /// A profile in `dir`, where nothing is made until something is written.
    fn profile(dir: &tempfile::TempDir) -> Profile {
        Profile::open_in(dir.path(), "alice").unwrap()
    }

    /// `text`, asked by Adele Vance in a Teams chat `age` seconds before `now`.
    fn question(text: &str, now: u64, age: u64) -> Question {
        Question {
            id: format!("message-{age}"),
            text: text.to_owned(),
            asker: Asker {
                id: "adele@contoso.com".to_owned(),
                name: "Adele Vance".to_owned(),
                email: Some("adele@contoso.com".to_owned()),
                bot: false,
                organization: Some("contoso.com".to_owned()),
            },
            chat: "19:chat@thread.v2".to_owned(),
            at: now - age,
            outsiders: None,
            before: Vec::new(),
            after: Vec::new(),
            clarifies: None,
            chat_name: None,
            html: None,
        }
    }

    /// The judgment `decision`, with a reply unless it is a skip.
    fn judged(decision: Decision) -> Judgment {
        let rule = match decision {
            Decision::Skip => 2,
            Decision::TakeMessage => 6,
            Decision::AnswerCandidate | Decision::Answer | Decision::Clarify => 8,
        };
        let reason = format!("decided {}", decision.name());
        let reply = (decision != Decision::Skip)
            .then(|| Reply(format!("Alice's stand-in (AI): {}", decision.name()), None));
        Judgment {
            decision,
            rule,
            reason: reason.clone(),
            reasons: vec![reason],
            topic: None,
            answer: None,
            sources: Vec::new(),
            reply,
            off_subject: None,
            ask_for_rest: None,
            model: None,
            model_use: ModelUse::default(),
            away_line: None,
            lacking: None,
            confidence: None,
            thresholds: None,
            draft: None,
            writing: None,
        }
    }

    /// Logs a question in `profile`, asked `age` seconds before `now` and decided `decision`.
    fn logged(profile: &Profile, decision: Decision, now: u64, age: u64) -> Entry {
        let question = question("When is the offsite?", now, age);
        record(profile, &question, None, &judged(decision)).unwrap()
    }

    #[test]
    fn an_entry_names_where_it_was_asked_never_by_its_raw_teams_id() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(&dir);
        let named = Question {
            chat_name: Some("the group chat \"Payments release\"".to_owned()),
            ..question("When is the offsite?\n\n\n \nThanks  ", NOW, 60)
        };
        let entry = record(&profile, &named, None, &judged(Decision::TakeMessage)).unwrap();
        assert_eq!(entry.chat_shown(), "the group chat \"Payments release\"");
        let kept = all(&profile).unwrap();
        assert_eq!(kept[0].chat_name, named.chat_name, "the log keeps the name");
        assert_eq!(entry.question_shown(), "When is the offsite?\n\nThanks");

        let unnamed = |chat: &str| Entry {
            chat: chat.to_owned(),
            chat_name: None,
            ..entry.clone()
        };
        let shown = [
            "19:adele_alice@unq.gbl.spaces",
            "19:meeting_standup@thread.v2",
            "19:design@thread.v2",
            "19:releases@thread.tacv2",
            "peer:megan",
        ]
        .map(|chat| unnamed(chat).chat_shown());
        assert_eq!(
            shown,
            [
                "your chat with Adele Vance",
                "a meeting chat with Adele Vance",
                "a group chat with Adele Vance",
                "a Teams channel",
                "peer:megan",
            ]
        );
        let thread = Entry {
            team_id: Some("team".to_owned()),
            root_id: Some("1001".to_owned()),
            ..unnamed("19:design@thread.v2")
        };
        assert_eq!(thread.chat_shown(), "a Teams channel");
    }

    /// The IDs of `entries`, in order.
    fn ids(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.id.as_str()).collect()
    }

    /// Asserts that `text` has `part` in it.
    #[track_caller]
    fn shows(text: impl std::fmt::Display, part: &str) {
        let text = text.to_string();
        assert!(text.contains(part), "{part:?} isn't in:\n{text}");
    }

    /// A question from Teams is logged with when it was asked, the asker's ID and name only,
    /// where, the question, the decision and its reasons, the topic, the reply, the sources
    /// and the model, with secrets redacted from each of them, in `standin/log.jsonl`: a file
    /// only the owner may read, in a folder only the owner may open.
    #[test]
    fn a_decision_is_logged_with_its_secrets_redacted_in_an_owner_only_file() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(&dir);
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let sig = "c3D4".repeat(9);
        let link = format!("https://contoso.sharepoint.com/leave.docx?sig={sig}");
        let question = question(&format!("Is {token} still our deploy token?"), NOW, 60);
        let judgment = Judgment {
            decision: Decision::Answer,
            rule: 8,
            reason: format!("answered from leave, quoting {token}"),
            reasons: vec![
                "no fixed rule stopped it".to_owned(),
                "routed to leave".to_owned(),
                format!("answered from leave, quoting {token}"),
            ],
            topic: Some("leave".to_owned()),
            answer: Some(format!("It is {token}.")),
            sources: vec![Source {
                title: "Leave policy".to_owned(),
                link: Some(link),
                section: None,
            }],
            reply: Some(Reply(
                format!("Alice's stand-in (AI): It is {token}."),
                None,
            )),
            off_subject: None,
            ask_for_rest: None,
            model: Some("copilot claude-sonnet-5".to_owned()),
            model_use: ModelUse::default(),
            away_line: None,
            lacking: None,
            confidence: None,
            thresholds: None,
            draft: None,
            writing: None,
        };

        let entry = record(&profile, &question, None, &judgment).unwrap();

        let path = profile.standin_log_path();
        assert_eq!(path, profile.dir.join("standin").join("log.jsonl"));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&token) && !text.contains(&sig), "{text}");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 1, "{text}");
        let json: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(json["id"].as_str().unwrap().len(), 8, "{json}");
        assert_eq!(json["at"], NOW - 60);
        assert_eq!(
            json["asker"],
            serde_json::json!({"id": "adele@contoso.com", "name": "Adele Vance"})
        );
        assert_eq!(json["where"], "19:chat@thread.v2");
        assert_eq!(
            json["question"],
            "Is [REDACTED:github-token] still our deploy token?"
        );
        assert_eq!(json["decision"], "answer");
        assert_eq!(json["rule"], 8);
        let reason = "answered from leave, quoting [REDACTED:github-token]";
        assert_eq!(json["reason"], reason);
        assert_eq!(json["reasons"][2], reason);
        assert_eq!(json["topic"], "leave");
        assert_eq!(
            json["reply"],
            "Alice's stand-in (AI): It is [REDACTED:github-token]."
        );
        assert_eq!(
            json["sources"][0]["link"],
            "https://contoso.sharepoint.com/leave.docx?sig=[REDACTED:azure-sas]"
        );
        assert_eq!(json["model"], "copilot claude-sonnet-5");
        assert!(json.get("posting").is_none() && json.get("done").is_none());
        assert_eq!(read(&path).unwrap(), vec![entry.clone()]);
        shows(entry.describe(), "  model     copilot claude-sonnet-5\n");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode();
            assert_eq!(mode(&path) & 0o777, 0o600);
            assert_eq!(mode(path.parent().unwrap()) & 0o777, 0o700);
        }
    }

    /// Logging a decision notes in the audit log that the stand-in decided a question, with
    /// the kind of decision and the time only: nothing of who asked, where, what, or the reply.
    #[test]
    fn the_audit_log_notes_only_that_the_stand_in_decided_and_the_kind() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(&dir);
        for decision in [Decision::Skip, Decision::TakeMessage, Decision::Answer] {
            logged(&profile, decision, NOW, 60);
        }

        let text = std::fs::read_to_string(profile.audit_path()).unwrap();
        for private in ["Adele", "contoso", "19:chat", "offsite", "(AI)"] {
            assert!(!text.contains(private), "{private} in {text}");
        }
        let mut kinds = Vec::new();
        for line in text.lines() {
            let json: serde_json::Value = serde_json::from_str(line).unwrap();
            let object = json.as_object().unwrap();
            let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
            keys.sort_unstable();
            assert_eq!(keys, ["standin", "ts_ms"], "{line}");
            kinds.push(json["standin"].clone());
        }
        assert_eq!(kinds, ["skip", "take-message", "answer"]);
        let records = AuditLog::read_records(&profile.audit_path(), 10).unwrap();
        let decisions: Vec<Decision> = records
            .iter()
            .map(|record| match record {
                AuditRecord::StandIn(record) => record.standin,
                _ => panic!("not a stand-in record: {record:?}"),
            })
            .collect();
        assert_eq!(
            decisions,
            [Decision::Skip, Decision::TakeMessage, Decision::Answer]
        );
    }

    /// An answer candidate isn't decided yet, so it isn't logged, nor noted in the audit log.
    #[test]
    fn an_undecided_answer_candidate_is_not_logged() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(&dir);
        let question = question("When is the offsite?", NOW, 60);

        let error = record(
            &profile,
            &question,
            None,
            &judged(Decision::AnswerCandidate),
        )
        .unwrap_err();

        assert!(error.to_string().contains("hasn't decided"), "{error}");
        assert!(!profile.standin_log_path().exists());
        assert!(!profile.audit_path().exists());
    }

    /// The queue lists the taken messages, oldest first, until the owner marks them done, and
    /// for at most 90 days; not the skipped or answered questions. Marking one done again
    /// keeps when it was first marked, and it stays in the log. A question that isn't a taken
    /// message, or isn't in the log, can't be marked done.
    #[test]
    fn the_queue_lists_taken_messages_until_marked_done_for_at_most_90_days() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(&dir);
        assert!(queue(&profile, NOW).unwrap().is_empty());
        assert!(mark_done(&profile, "0123abcd", NOW).is_err());
        assert!(!profile.dir.exists());
        let recent = logged(&profile, Decision::TakeMessage, NOW, 60);
        let old = logged(&profile, Decision::TakeMessage, NOW, 89 * DAY_SECS);
        logged(&profile, Decision::TakeMessage, NOW, 90 * DAY_SECS);
        let skipped = logged(&profile, Decision::Skip, NOW, 30);
        logged(&profile, Decision::Answer, NOW, 30);

        let waiting = queue(&profile, NOW).unwrap();
        assert_eq!(ids(&waiting), [old.id.as_str(), recent.id.as_str()]);
        let text = describe_queue("alice", &waiting);
        let header = "profile 'alice': 2 questions wait for you\n\n";
        assert!(text.starts_with(header), "{text}");
        shows(&text, "  decision  take-message (rule 6)\n");
        assert!(text.ends_with("proofkin standin queue done <id> --profile alice\n"));

        let done = mark_done(&profile, &format!(" {} ", recent.id), NOW).unwrap();
        assert_eq!(done.done, Some(NOW));
        assert_eq!(ids(&queue(&profile, NOW).unwrap()), [old.id.as_str()]);
        let again = mark_done(&profile, &recent.id, NOW + 60).unwrap();
        assert_eq!(again.done, Some(NOW));
        let in_log = entries(&profile, NOW, 30 * DAY_SECS, None).unwrap();
        assert!(in_log.contains(&again), "{in_log:?}");
        shows(again.describe(), "  done      2027-01-15 08:00 UTC\n");
        assert!(queue(&profile, NOW + DAY_SECS).unwrap().is_empty());
        assert_eq!(
            describe_queue("alice", &[]),
            "profile 'alice': no questions wait for you\n"
        );

        let error = mark_done(&profile, &skipped.id, NOW).unwrap_err();
        shows(error, "isn't in the queue: the stand-in decided skip");
        let error = mark_done(&profile, "nope", NOW).unwrap_err();
        shows(error, "has no question \"nope\"");
    }

    /// `--since` lists only the questions asked within the time it gives, like 2d, oldest
    /// first; without it, the log lists every question it keeps, and none past the retention
    /// period.
    #[test]
    fn since_lists_only_the_questions_asked_within_it() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(&dir);
        let hour = logged(&profile, Decision::Skip, NOW, 3600);
        let three_days = logged(&profile, Decision::TakeMessage, NOW, 3 * DAY_SECS);
        let two_days = logged(&profile, Decision::Answer, NOW, 2 * DAY_SECS);
        logged(&profile, Decision::Skip, NOW, 31 * DAY_SECS);

        let since = parse_since("2d").unwrap();
        assert_eq!(since, 2 * DAY_SECS);
        let recent = entries(&profile, NOW, 30 * DAY_SECS, Some(since)).unwrap();
        assert_eq!(ids(&recent), [two_days.id.as_str(), hour.id.as_str()]);
        let all = entries(&profile, NOW, 30 * DAY_SECS, None).unwrap();
        let expected = [&three_days, &two_days, &hour].map(|entry| entry.id.as_str());
        assert_eq!(ids(&all), expected);

        let text = describe_log("alice", &recent, Some(since));
        let header = "profile 'alice': 2 questions in the stand-in's log from the last 2d\n";
        assert!(text.starts_with(header), "{text}");
        shows(&text, &format!("\n{}  2027-01-15 07:00 UTC\n", hour.id));
        shows(&text, "  asker     Adele Vance (adele@contoso.com)\n");
        shows(&text, "  where     19:chat@thread.v2\n");
        shows(&text, "  question  \"When is the offsite?\"\n");
        shows(&text, "  reply     none: the asker sees nothing\n");
        assert_eq!(
            describe_log("alice", &[], None),
            "profile 'alice': no questions in the stand-in's log\n"
        );

        assert_eq!(parse_since(" 36h "), Ok(36 * 3600));
        for bad in ["2", "d", "0d", "2 d", "-1d", "2w", "1.5d"] {
            let error = parse_since(bad).unwrap_err();
            shows(error, "--since is a number and a unit");
        }
    }

    /// Whether the reply was posted is added to the question's entry later, with secrets
    /// redacted from a failure's error. A question not in the log gets none.
    #[test]
    fn a_posting_result_is_added_to_its_entry_later() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(&dir);
        let answered = logged(&profile, Decision::Answer, NOW, 60);
        let taken = logged(&profile, Decision::TakeMessage, NOW, 30);
        assert_eq!(answered.posting, None);
        let token = format!("ghp_{}", "a1B2".repeat(9));

        let posted = Posting::Posted {
            at: NOW,
            id: "1700000000000".to_owned(),
        };
        let entry = record_posting(&profile, &answered.id, posted.clone()).unwrap();
        assert_eq!(entry.posting, Some(posted));
        let failed = Posting::Failed {
            at: NOW + 5,
            error: format!("Teams refused the token {token}"),
        };
        let entry = record_posting(&profile, &taken.id, failed).unwrap();
        let redacted = Posting::Failed {
            at: NOW + 5,
            error: "Teams refused the token [REDACTED:github-token]".to_owned(),
        };
        assert_eq!(entry.posting, Some(redacted));

        let path = profile.standin_log_path();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&token), "{text}");
        let first = text.lines().next().unwrap();
        let first: serde_json::Value = serde_json::from_str(first).unwrap();
        let expected = serde_json::json!({"result": "posted", "at": NOW, "id": "1700000000000"});
        assert_eq!(first["posting"], expected);
        assert_eq!(read(&path).unwrap()[1], entry);
        let row = "  posting   failed 2027-01-15 08:00 UTC: Teams refused the token [REDACTED:";
        shows(entry.describe(), row);

        let again = Posting::Posted {
            at: NOW,
            id: "1".to_owned(),
        };
        let error = record_posting(&profile, "nope", again).unwrap_err();
        shows(error, "the stand-in's log has no question \"nope\"");
    }

    /// A clarifying question the stand-in asked waits a day for its asker's answer where it
    /// was asked, as the log keeps it: their next question there, in its chat, or in its
    /// thread for a watched channel's, from their ID in any case, answers it, and then it
    /// waits no more. A question asked with it or before it, another asker's, one in another
    /// chat or thread and one a day later answer nothing; nor does any after a clarifying
    /// question whose post failed, which no one read.
    #[test]
    fn a_clarifying_question_awaits_its_askers_answer_for_a_day_where_it_was_asked() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(&dir);
        let chat = "19:chat@thread.v2";
        let adele = "adele@contoso.com";
        let asked = logged(&profile, Decision::Clarify, NOW, 600);
        let waits = awaiting(&profile, NOW).unwrap();
        let awaited = Awaited {
            id: asked.id.clone(),
            chat: chat.to_owned(),
            root: None,
            asker: adele.to_owned(),
            at: NOW - 600,
        };
        assert_eq!(waits, [awaited]);
        let answers = |chat: &str, thread: Option<&Thread>, asker: &str, at: u64| {
            clarified(&profile, chat, thread, asker, at).unwrap()
        };
        assert_eq!(
            answers(chat, None, " ADELE@Contoso.com ", NOW),
            Some(asked.id)
        );
        let thread = Thread {
            team: "team-1".to_owned(),
            root: "root-1".to_owned(),
        };
        let a_day = NOW - 600 + DAY_SECS;
        for (chat, thread, asker, at) in [
            (chat, None, adele, NOW - 600),
            (chat, None, "megan@contoso.com", NOW),
            ("19:other@thread.v2", None, adele, NOW),
            (chat, Some(&thread), adele, NOW),
            (chat, None, adele, a_day),
        ] {
            assert_eq!(
                answers(chat, thread, asker, at),
                None,
                "{chat} {asker} {at}"
            );
        }
        assert!(awaiting(&profile, a_day).unwrap().is_empty());

        let next = question("The offsite in March", NOW, 60);
        record(&profile, &next, None, &judged(Decision::Answer)).unwrap();
        assert!(awaiting(&profile, NOW).unwrap().is_empty());
        assert_eq!(answers(chat, None, adele, NOW), None);

        let channel = "19:channel@thread.tacv2";
        let in_thread = Question {
            chat: channel.to_owned(),
            ..question("Is it done?", NOW, 300)
        };
        let clarify = judged(Decision::Clarify);
        let entry = record(&profile, &in_thread, Some(&thread), &clarify).unwrap();
        let id = Some(entry.id.clone());
        assert_eq!(answers(channel, Some(&thread), adele, NOW), id);
        let other = Thread {
            root: "root-2".to_owned(),
            ..thread.clone()
        };
        assert_eq!(answers(channel, Some(&other), adele, NOW), None);
        assert_eq!(answers(channel, None, adele, NOW), None);
        let failed = Posting::Failed {
            at: NOW - 290,
            error: "Work IQ answered 500".to_owned(),
        };
        record_posting(&profile, &entry.id, failed).unwrap();
        assert_eq!(answers(channel, Some(&thread), adele, NOW), None);
        assert!(awaiting(&profile, NOW).unwrap().is_empty());
    }

    /// Retention removes the questions asked longer ago than the retention period, but for the
    /// taken messages still waiting in the queue: they stay until the owner marks them done,
    /// for at most 90 days. With no log, it makes none.
    #[test]
    fn retention_removes_old_questions_but_keeps_taken_messages_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(&dir);
        assert_eq!(prune(&profile, NOW, 30 * DAY_SECS).unwrap(), 0);
        assert!(!profile.dir.exists());
        let recent = logged(&profile, Decision::Answer, NOW, 10 * DAY_SECS);
        logged(&profile, Decision::Skip, NOW, 30 * DAY_SECS);
        let waiting = logged(&profile, Decision::TakeMessage, NOW, 60 * DAY_SECS);
        let done = logged(&profile, Decision::TakeMessage, NOW, 40 * DAY_SECS);
        mark_done(&profile, &done.id, NOW).unwrap();
        logged(&profile, Decision::TakeMessage, NOW, 90 * DAY_SECS);
        let in_log = || read(&profile.standin_log_path()).unwrap();

        assert_eq!(prune(&profile, NOW, 30 * DAY_SECS).unwrap(), 3);
        assert_eq!(ids(&in_log()), [recent.id.as_str(), waiting.id.as_str()]);
        assert_eq!(prune(&profile, NOW, 30 * DAY_SECS).unwrap(), 0);

        assert_eq!(prune(&profile, NOW, 7 * DAY_SECS).unwrap(), 1);
        assert_eq!(ids(&in_log()), [waiting.id.as_str()]);
        mark_done(&profile, &waiting.id, NOW).unwrap();
        assert_eq!(prune(&profile, NOW, 7 * DAY_SECS).unwrap(), 1);
        assert!(in_log().is_empty());
    }

    /// The agent prunes the log with the profile's retention period when it starts, then once
    /// a day while it runs.
    #[tokio::test(start_paused = true)]
    async fn the_agent_prunes_the_log_when_it_starts_and_once_a_day() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(&dir);
        StandIn::update(&profile.standin_path(), |s| s.set_retention(7)).unwrap();
        let now = crate::runs::unix_now();
        let recent = logged(&profile, Decision::Answer, now, DAY_SECS);
        logged(&profile, Decision::Skip, now, 10 * DAY_SECS);
        let in_log = || read(&profile.standin_log_path()).unwrap();

        let agent = tokio::spawn(keep_pruned(profile.clone()));
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(ids(&in_log()), [recent.id.as_str()]);

        let old = logged(&profile, Decision::Skip, now, 8 * DAY_SECS);
        tokio::time::sleep(Duration::from_secs(DAY_SECS - 2)).await;
        assert_eq!(ids(&in_log()), [recent.id.as_str(), old.id.as_str()]);
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(ids(&in_log()), [recent.id.as_str()]);
        agent.abort();
    }
}
