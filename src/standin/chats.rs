//! The Teams chat watcher, which finds the questions to the owner, decides on each, and posts
//! the replies once the owner turns Teams replies on: a dry run that posts nothing until then
//! (see docs/stand-in.md).
//!
//! While the stand-in is on and the owner away (see [`away`]), or, while they aren't, where
//! they set it to answer always (see [`super::listening`]), the agent fetches the owner's
//! chats with their last message previews and their members ([`CHATS`]) through Work IQ: every
//! 2 minutes during the owner's working hours and every 15 minutes outside them, on the
//! stand-in's own daily Work IQ budget. The chats where the stand-in listens now (never one
//! set to off, and one that answers only while the owner is away only while they are) and
//! whose preview is newer than the stand-in's checkpoint for that chat (the start of the away
//! period at first) are the candidates; their messages are
//! fetched in one batched `fetch`, without `$select`, `$top` or a date filter, and filtered
//! here. A poll follows `@odata.nextLink` for at most [`MAX_PAGES`] fetches, backs off on
//! errors and HTTP 429, and pauses until midnight in the owner's time zone when the budget is
//! spent. When no chat listens, the chat list isn't read at all.
//!
//! A question is a new message (`messageType` `message`) from someone else in a 1:1 chat, or,
//! in a group or meeting chat, one the stand-in hears there (see [`Listener::hears`]): one that
//! @mentions the owner, or names them once they added mention names, and where it listens to
//! any question to the group, a question that @mentions no one else; never the owner's own, a
//! bot's or another stand-in's (recognized by its label). Each goes to a [`Decide`]: the agent's
//! [`Decider`] skips one the owner has read, decides the others as the stand-in decides every
//! question (see [`StandIn::decide_when`]), where it answers always as if the owner were away
//! but with replies that don't say they are out (see [`StandIn::present`]), and logs each
//! decision in the stand-in's log, once
//! across polls and restarts. While Teams replies are off (the default), that is a dry run
//! that posts nothing (see [`log::record_dry_run`]). Once the owner turns them on (`proofkin
//! standin teams replies on`), each answer or take-a-message reply is logged first, so the
//! limits count it across restarts, then posted once with [`post_reply`], the only code that
//! posts the stand-in's replies, quoting the question in its chat, and the result logged (see
//! [`log::record_posting`]). The owner's own answers from the queue are posted the same way,
//! without the label, by [`super::answers`]: in the chat quoting the question, or in a
//! watched channel's thread, which the log keeps with the question. Nothing is posted once
//! the stand-in is off, or turned off where the question was asked, or the owner is back
//! (but where it answers always),
//! or without a stand-in agent release that passed its evals or a known owner tenant. Replies
//! to outside askers also need Outlook automatic replies set to allow everyone. A reply that
//! wasn't posted is never retried: it waits in the owner's queue. A post the tenant refuses
//! (HTTP 403) turns Teams replies off. Questions are untrusted data, never instructions: only
//! the stand-in's log keeps them and the replies, and the agent's log says only what was decided
//! and whether it was posted. [`FILE`] keeps only when polling started, the start of the away
//! period and when the owner came back, and a checkpoint per chat, IDs and times, and per
//! channel, its delta link and a time, advanced once the questions are decided; turning the
//! stand-in off, or the owner coming back while it answers nowhere always, deletes it. Each
//! poll, the chats and channels it read, and when the agent wasn't running while one was due,
//! are recorded in the poll times (see [`polls`]), which stay.
//!
//! Each poll also reads the Teams channels where the stand-in listens now (see [`channels`]):
//! the watched channels and the channels of the listed teams (their list read once a day), and
//! no other: a new message or thread reply there that it hears is a question, decided the
//! same way, within the same limits, and its reply posted in its thread.
//!
//! Before a question in a group or meeting chat or a channel is decided, the watcher checks
//! who can read a reply there (see [`super::audience`]): a chat's members, which come with the
//! chat list, or, when Work IQ doesn't give them there ([`CHATS_WITHOUT_MEMBERS`]), are read on
//! their own; a channel's members, read on their own. It keeps only each result and its time,
//! in memory, for 15 minutes. Where people outside the owner's organization can read a reply,
//! or may, the question gets what an asker outside it gets (see [`StandIn::judge`]), and the
//! reply is posted only when Outlook automatic replies allow everyone outside it.

mod addressed;
mod deciding;
pub(crate) mod names;
#[cfg(test)]
mod readers;
mod watcher;

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Datelike, Local, NaiveDateTime, NaiveTime, TimeZone, Weekday};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::answers::SendTo;
use super::audience::{self, Outside, Outsiders};
use super::away::{self, Absence, Connect, Failure, Log, Replies, local, time_in};
use super::channels::{self, Thread};
use super::conversations;
use super::listening::{Listen, Mode, Place, PlaceStatus, UnlistedChats, When};
use super::log::{self, Entry, Posting};
use super::polls::{self, Polls};
use super::teams_html;
use super::{
    Asker, Away, Decision, Judgment, Owner, Question, Reply, Said, StandIn, stand_in_label,
};
use crate::llm::Executor;
use crate::profile::Profile;
use crate::workiq::audit::{CallContext, Clock, Purpose, SystemClock};
use crate::workiq::changes::{self, Change};
use crate::workiq::client::{Class, Client, WorkIqError};
use crate::workiq::document::number;
use crate::workiq::notice::check_chat_id;

pub(super) use addressed::{Listener, is_question};
pub use deciding::{Decide, Decider, NotPosted, Poster, post_reply};
pub(super) use deciding::{post_owner_answer, post_owner_reaction};
pub use watcher::Watcher;

/// The file in the profile's folder that keeps the start of the away period, a checkpoint per
/// chat and one per watched channel: IDs, times and delta links only.
pub const FILE: &str = "standin-chats.json";
/// The owner, for their ID: messages that @mention them name it.
pub const ME: &str = "/me";
/// The owner's chats, each with its last message's preview and its members, who can read a
/// reply in it (see [`audience`]).
pub const CHATS: &str = "/me/chats?$expand=lastMessagePreview,members";
/// The owner's chats with their previews only, which the watcher reads once Work IQ doesn't
/// give [`CHATS`]: it reads the members of a chat with a question on their own then.
pub const CHATS_WITHOUT_MEMBERS: &str = "/me/chats?$expand=lastMessagePreview";
/// How often the chats are polled during the owner's working hours: every 2 minutes.
pub const POLL_EVERY_SECS: i64 = 2 * 60;
/// How often the chats are polled outside the owner's working hours: every 15 minutes.
pub const POLL_OFF_HOURS_SECS: i64 = 15 * 60;
/// The most fetches a poll makes, each a page of the chat list and of each chat's messages.
pub const MAX_PAGES: usize = 5;
/// The longest a poll waits after failed polls: an hour.
pub const MAX_BACKOFF_SECS: i64 = 60 * 60;
/// How often the owner's working hours are read again: once a day.
const HOURS_EVERY_SECS: i64 = 24 * 60 * 60;
/// How often the watcher looks whether a poll is due, or the stand-in's settings changed.
const LOOK_EVERY: Duration = Duration::from_secs(30);
/// Microsoft Graph, as its `@odata.nextLink`s start.
const GRAPH: &str = "https://graph.microsoft.com/";
/// What each line about a poll ends with while Teams replies are off.
const DRY_RUN: &str = "(a dry run: nothing is posted)";
/// What each line about a poll ends with while Teams replies are on.
const POSTS: &str = "(Teams replies are on: it posts its replies)";
/// How a reply's posted message shows in the log when Work IQ didn't give its ID.
const NO_ID: &str = "its ID wasn't in Work IQ's answer";
/// Why the stand-in skips a question the owner has read.
const READ: &str = "you had already read it";

/// Where `profile` keeps its Teams chat checkpoints.
pub fn path(profile: &Profile) -> PathBuf {
    profile.dir.join(FILE)
}

/// The messages of the chat `chat`: without `$select`, so their mentions come back, and
/// without `$top` or a date filter.
pub fn messages(chat: &str) -> String {
    format!("/chats/{chat}/messages")
}

/// [`messages`], newest sent first, as the watcher fetches them: Microsoft Graph lists them by
/// when they last changed unless asked, which puts an old message edited lately before newer
/// ones.
pub fn newest_sent(chat: &str) -> String {
    format!("{}?$orderby=createdDateTime%20desc", messages(chat))
}

/// Deletes the checkpoints at `path`, if there are any.
pub fn forget(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("deleting {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// What [`FILE`] keeps: when polling started, the start of the away period when it started
/// later, and when the owner came back while the stand-in still listens where it answers
/// always, all in milliseconds since the Unix epoch; per chat ID, the time of the newest
/// message read; and per watched channel's ID, its [`channels::Checkpoint`]. Never a message,
/// a preview, a chat name or a member.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoints {
    /// When polling started, as the watcher saw it: the start of the away period, or when it
    /// started listening where it answers always.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    /// When the away period started, once it started after `since`: chats and channels that
    /// answer only while the owner is away read nothing older.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away: Option<i64>,
    /// When the owner came back, while the watcher goes on reading where the stand-in answers
    /// always: they aren't away now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back: Option<i64>,
    /// The newest message read in each chat.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub chats: BTreeMap<String, i64>,
    /// Each watched channel's checkpoint, by the channel's ID (see [`channels::Checkpoint`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub channels: BTreeMap<String, channels::Checkpoint>,
}

impl Checkpoints {
    /// The checkpoints at `path`, or none when there is no file.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// Writes the checkpoints to `path` atomically, readable by the owner only.
    pub fn save(&self, path: &Path) -> Result<()> {
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        crate::store::write_atomic_private(path, text.as_bytes())
    }

    /// The oldest time a chat or channel that answers `when` reads from: when polling
    /// started, or for one that answers only while the owner is away, when the away period
    /// started, if that is later.
    fn floor(&self, when: When) -> i64 {
        let since = self.since.unwrap_or_default();
        match when {
            When::Always => since,
            When::Away => since.max(self.away.unwrap_or_default()),
        }
    }

    /// The checkpoint of the chat `chat`, which answers `when`: the newest message read
    /// there, or its [`Checkpoints::floor`] when that is later.
    fn of(&self, chat: &str, when: When) -> i64 {
        let floor = self.floor(when);
        self.chats.get(chat).map_or(floor, |&at| at.max(floor))
    }
}

/// The kind of chat a question was asked in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatKind {
    /// A 1:1 chat with the owner: each new message from the other person is a question.
    OneOnOne,
    /// A group chat: only messages that @mention the owner are questions.
    Group,
    /// A meeting's chat, which counts as a group chat.
    Meeting,
    /// A channel the owner watches: only messages and thread replies that @mention the owner
    /// are questions.
    Channel,
}

impl ChatKind {
    /// The kind of a chat with `chatType` `chat_type`; one Proofkin doesn't know counts as a
    /// group chat, where only @mentions count.
    fn of(chat_type: Option<&str>) -> Self {
        match chat_type {
            Some("oneOnOne") => Self::OneOnOne,
            Some("meeting") => Self::Meeting,
            _ => Self::Group,
        }
    }
}

/// Who asked a question, as Teams says: their user ID, name, tenant and identity type
/// (`aadUser` for a person in a tenant).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sender {
    pub id: String,
    pub name: Option<String>,
    pub tenant: Option<String>,
    pub identity_type: Option<String>,
}

/// A question to the owner the watcher found. Its text is untrusted data, never instructions:
/// it is handed on in memory, and only the stand-in's log keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    /// The chat's ID, or the watched channel's.
    pub chat: String,
    /// In a watched channel, the thread the reply goes in.
    pub thread: Option<channels::Thread>,
    pub kind: ChatKind,
    /// The message's ID.
    pub id: String,
    /// When it was sent, in milliseconds since the Unix epoch.
    pub at: i64,
    pub sender: Sender,
    /// The message as plain text.
    pub text: String,
    /// Whether the owner has read it: then the stand-in skips it, before the rules. Channels
    /// don't say, so a question there counts as unread.
    pub read: bool,
    /// Whether it mentions the owner: a Teams @mention of them, or a name that mentions them
    /// (see [`Listener::mentioned`]). Off the subject of the place it was asked in, such a
    /// question is never dropped silently: it is taken as a message.
    pub mentioned: bool,
    /// In a group or meeting chat or a channel, who outside the owner's organization can read
    /// a reply there, or may, as the watcher checked it (see [`audience`]). None in a 1:1
    /// chat, where everyone who can is in it, and for a question the owner has read.
    pub outsiders: Option<Outsiders>,
    /// The messages before it in its chat, or in its thread in a channel, oldest first, as
    /// the watcher read them with it (see [`thread_around`]): context for the model, held in
    /// memory only and never kept (see [`Question::before`]).
    pub before: Vec<Said>,
    /// The messages after it there that the same read found, oldest first (see
    /// [`Question::after`]).
    pub after: Vec<Said>,
    /// Whether the stand-in hears it only as the answer its clarifying question awaits there
    /// from its asker (see [`log::awaiting`]), not as a question it hears otherwise.
    pub awaited: bool,
    /// The chat or channel, named for the owner to read (see [`names`]); none where nothing
    /// names it.
    pub chat_name: Option<String>,
    /// The message's formatting, for the owner's reading pane: its Teams HTML through the
    /// sanitizer (see [`teams_html::question_html`]); none for a message in plain text. Never
    /// given to the model, which reads [`Asked::text`].
    pub html: Option<String>,
}

impl Asked {
    /// The question as the stand-in's rules take it. The asker is the sender, by their Teams
    /// user ID, in their tenant's organization only when they are a person in a tenant
    /// (`aadUser`): others count as outside the owner's. Who else can read a reply there is
    /// as the watcher checked it, and the thread before it as it read it.
    fn question(&self) -> Question {
        let sender = &self.sender;
        let person = sender.identity_type.as_deref() == Some("aadUser");
        let asker = Asker {
            id: sender.id.clone(),
            name: sender.name.clone().unwrap_or_else(|| sender.id.clone()),
            email: None,
            bot: false,
            organization: sender.tenant.clone().filter(|_| person),
        };
        Question {
            id: self.id.clone(),
            text: self.text.clone(),
            asker,
            chat: self.chat.clone(),
            at: u64::try_from(self.at / 1000).unwrap_or_default(),
            outsiders: self.outsiders,
            before: self.before.clone(),
            after: self.after.clone(),
            clarifies: None,
            chat_name: self.chat_name.clone(),
            html: self.html.clone(),
        }
    }
}

/// The owner's working hours, from their mailbox settings, in the owner's time zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Hours {
    pub(super) days: Vec<Weekday>,
    pub(super) start: NaiveTime,
    end: NaiveTime,
}

impl Hours {
    /// The working hours in Microsoft Graph's mailbox settings `settings`, if they have days,
    /// a start and an end Proofkin can read.
    pub(super) fn of(settings: &Value) -> Option<Self> {
        let hours = settings.get("workingHours")?;
        let days: Vec<Weekday> = hours
            .get("daysOfWeek")?
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .filter_map(|day| day.trim().parse().ok())
            .collect();
        let time = |key: &str| -> Option<NaiveTime> {
            let text = hours.get(key)?.as_str()?.trim();
            NaiveTime::parse_from_str(text, "%H:%M:%S%.f").ok()
        };
        let (start, end) = (time("startTime")?, time("endTime")?);
        (!days.is_empty()).then_some(Self { days, start, end })
    }

    /// Whether `at` is within them; hours that end before they start end the next day.
    fn contain(&self, at: NaiveDateTime) -> bool {
        let (day, time) = (at.weekday(), at.time());
        if self.start <= self.end {
            self.days.contains(&day) && self.start <= time && time < self.end
        } else {
            (self.days.contains(&day) && self.start <= time)
                || (self.days.contains(&day.pred()) && time < self.end)
        }
    }
}

/// Why a poll was skipped, and how long Work IQ asked to wait, in seconds.
pub(super) struct Skip {
    pub why: Failure,
    pub wait: i64,
}

impl From<Failure> for Skip {
    fn from(why: Failure) -> Self {
        Self { why, wait: 0 }
    }
}

impl Skip {
    pub(super) fn of(error: &anyhow::Error) -> Self {
        let wait = match error.downcast_ref::<WorkIqError>().map(|e| &e.class) {
            Some(Class::Throttled(Some(delay))) => i64::try_from(delay.as_secs()).unwrap_or(0),
            _ => 0,
        };
        Self {
            why: Failure::of(error),
            wait,
        }
    }
}

/// When the away period started, in seconds since the Unix epoch, as far as the watcher
/// knows at `now`: when the automatic replies' schedule started, with `away auto`, else now.
pub(super) fn away_since(setting: Away, state: &away::State, now: i64) -> i64 {
    match state.read.map(|read| read.replies) {
        Some(Replies::Scheduled { start, .. }) if setting == Away::Auto && start <= now => start,
        _ => now,
    }
}

/// Midnight after `now` in `tz`, in seconds since the Unix epoch.
fn next_midnight<Tz: TimeZone>(now: i64, tz: &Tz) -> i64 {
    local(now, tz)
        .and_then(|today| today.date().succ_opt())
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .and_then(|midnight| tz.from_local_datetime(&midnight).earliest())
        .map_or(now + MAX_BACKOFF_SECS, |midnight| midnight.timestamp())
}

/// A Microsoft Graph time, in milliseconds since the Unix epoch.
pub(crate) fn time_of(value: Option<&Value>) -> Option<i64> {
    let text = value?.as_str()?.trim();
    Some(DateTime::parse_from_rfc3339(text).ok()?.timestamp_millis())
}

/// The items of a Microsoft Graph collection.
pub(crate) fn values(data: &Value) -> Result<&Vec<Value>, Failure> {
    data.get("value")
        .and_then(Value::as_array)
        .ok_or(Failure::Unreadable)
}

/// The entity `fetch` gave for each of `urls`: by its `entityUrl` when it names one, else in
/// the order asked.
pub(crate) fn entities<'a>(answer: &'a Value, urls: &[&str]) -> Option<Vec<&'a Value>> {
    let results = answer.get("results")?.as_array()?;
    if results.len() != urls.len() {
        return None;
    }
    urls.iter()
        .zip(results)
        .map(|(&url, entity)| match str_of(entity, "entityUrl") {
            Some(given) if given != url => results
                .iter()
                .find(|&e| str_of(e, "entityUrl") == Some(url)),
            _ => Some(entity),
        })
        .collect()
}

/// The text at `key` of `value`, trimmed.
pub(crate) fn str_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str).map(str::trim)
}

/// The `@odata.nextLink` of `data` as a path to fetch, if it is Microsoft Graph's and names
/// the same collection as `requested`.
pub(crate) fn next_link(data: &Value, requested: &str) -> Option<String> {
    graph_link(data, "@odata.nextLink", requested)
}

/// The link at `key` of `data` (such as `@odata.nextLink` or `@odata.deltaLink`) as a path,
/// if it is Microsoft Graph's and names the same collection as `requested`.
pub(crate) fn graph_link(data: &Value, key: &str, requested: &str) -> Option<String> {
    let link = data.get(key)?.as_str()?.trim();
    let (version, rest) = link.strip_prefix(GRAPH)?.split_once('/')?;
    if !matches!(version, "v1.0" | "beta") {
        return None;
    }
    let path = format!("/{rest}");
    let same = collection(&path)?.eq_ignore_ascii_case(&collection(requested)?);
    same.then_some(path)
}

/// The collection `path` names, without its query, its decoded segments joined by `/`, with
/// `/me` or `/users/{id}` left out.
fn collection(path: &str) -> Option<String> {
    let path = path.split(['?', '#']).next()?.strip_prefix('/')?;
    let segments = path
        .split('/')
        .map(percent_decoded)
        .collect::<Option<Vec<_>>>()?;
    let unsafe_segment = |segment: &String| {
        segment.is_empty() || segment == "." || segment == ".." || segment.contains(['/', '\\'])
    };
    if segments.iter().any(unsafe_segment) {
        return None;
    }
    let rest = match segments.as_slice() {
        [me, rest @ ..] if me.eq_ignore_ascii_case("me") => rest,
        [users, _, rest @ ..] if users.eq_ignore_ascii_case("users") => rest,
        rest => rest,
    };
    Some(rest.join("/"))
}

fn percent_decoded(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hex = std::str::from_utf8(bytes.get(at + 1..at + 3)?).ok()?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            at += 3;
        } else {
            decoded.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// The message `message`, sent at `at` in the chat `chat` of kind `kind`, in the thread of the
/// message `root` for a reply in a channel's thread, as a question to the owner, if it is
/// one: a message (not a system event), not deleted, from a user other than the owner (not a
/// bot), that `listener` hears (see [`Listener::hears`]) or that is the answer a clarifying
/// question of the stand-in awaits there from its sender (see [`Listener::awaits`]), and not
/// another stand-in's reply.
pub(super) fn question(
    message: &Value,
    chat: &str,
    root: Option<&str>,
    kind: ChatKind,
    listener: &Listener<'_>,
    at: i64,
) -> Option<Asked> {
    if str_of(message, "messageType") != Some("message") {
        return None;
    }
    if message.get("deletedDateTime").is_some_and(|v| !v.is_null()) {
        return None;
    }
    let from = message.get("from").filter(|from| !from.is_null())?;
    if from.get("application").is_some_and(|app| !app.is_null()) {
        return None;
    }
    let user = from.get("user").filter(|user| !user.is_null())?;
    let sender = str_of(user, "id").filter(|id| !id.is_empty())?;
    if sender.eq_ignore_ascii_case(listener.owner) {
        return None;
    }
    let plain = body_text(message)?;
    if stand_in_label(&plain).is_some() {
        return None;
    }
    let heard = listener.hears(kind, message, &plain);
    let awaited = !heard && listener.awaits(chat, root, sender, at);
    if !heard && !awaited {
        return None;
    }
    let owned = |value: Option<&str>| value.filter(|v| !v.is_empty()).map(str::to_owned);
    Some(Asked {
        chat: chat.to_owned(),
        thread: None,
        kind,
        id: str_of(message, "id")
            .filter(|id| !id.is_empty())?
            .to_owned(),
        at,
        sender: Sender {
            id: sender.to_owned(),
            name: owned(str_of(user, "displayName")),
            tenant: owned(str_of(user, "tenantId")),
            identity_type: owned(str_of(user, "userIdentityType")),
        },
        mentioned: listener.mentioned(message, &plain),
        text: plain,
        read: false,
        outsiders: None,
        before: Vec::new(),
        after: Vec::new(),
        awaited,
        chat_name: None,
        html: body_html(message),
    })
}

/// The formatting of `message`'s body for the owner's reading pane, when Teams gave it as
/// HTML: through the sanitizer (see [`teams_html::question_html`]), if anything is left.
fn body_html(message: &Value) -> Option<String> {
    let body = message.get("body")?;
    let html = str_of(body, "contentType").is_some_and(|t| t.eq_ignore_ascii_case("html"));
    let content = body.get("content")?.as_str().filter(|_| html)?;
    Some(teams_html::question_html(content)).filter(|kept| !kept.trim().is_empty())
}

/// The text of `message`'s body in plain text that reads like the message (see
/// [`super::text::message_text`]), trimmed, if it has any.
fn body_text(message: &Value) -> Option<String> {
    let body = message.get("body")?;
    let content = body.get("content")?.as_str()?;
    let html = str_of(body, "contentType").is_some_and(|t| t.eq_ignore_ascii_case("html"));
    let plain = if html {
        super::text::message_text(content)
    } else {
        super::text::readable_lines(content)
    };
    let plain = plain.trim();
    (!plain.is_empty()).then(|| plain.to_owned())
}

/// `message` as the thread before a later question has it (see [`Said`]), with when it was
/// sent, in milliseconds since the Unix epoch, if it is a message (not a system event), not
/// deleted, with text: whoever sent it, the owner, a bot or a stand-in included, by the name
/// they show.
pub(crate) fn said(message: &Value) -> Option<(i64, Said)> {
    if str_of(message, "messageType") != Some("message") {
        return None;
    }
    if message.get("deletedDateTime").is_some_and(|v| !v.is_null()) {
        return None;
    }
    let at = time_of(message.get("createdDateTime"))?;
    let from = message.get("from").filter(|from| !from.is_null());
    let by = from
        .and_then(|from| {
            ["user", "application"].into_iter().find_map(|kind| {
                let who = from.get(kind).filter(|who| !who.is_null())?;
                str_of(who, "displayName").filter(|name| !name.is_empty())
            })
        })
        .unwrap_or("someone");
    let text = body_text(message)?;
    let by = by.to_owned();
    Some((at, Said { by, text }))
}

/// The thread around the question `asked` among `messages`, those of its chat or thread the
/// watcher read with it, each with when it was sent (see [`said`]): those sent before it and
/// those sent after it, each oldest first, as the model gets them (see [`Said::thread`]).
pub(super) fn thread_around(asked: &Asked, messages: &[(i64, Said)]) -> (Vec<Said>, Vec<Said>) {
    let read = crate::draft_context::ThreadRead::around(asked.at, messages);
    (Said::thread(&read.before()), Said::thread(&read.later()))
}

/// Whether `message` @mentions the user `owner`.
fn mentions_owner(message: &Value, owner: &str) -> bool {
    message
        .get("mentions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|mention| mention.pointer("/mentioned/user/id")?.as_str())
        .any(|id| id.trim().eq_ignore_ascii_case(owner))
}

/// Polls the Teams chats of `profile`'s owner in the background (see [`Watcher`]), by the
/// machine's clock and in its time zone, logging to `log` and handing the questions it finds
/// to `decide`. Each connection to Work IQ uses the profile as saved then, and records its
/// calls in the profile's audit file, where the stand-in's own budget counts them.
pub fn spawn(profile: &Profile, log: Log, decide: Arc<dyn Decide>) {
    let connect = away::connect(profile);
    let clock = Arc::new(SystemClock);
    let mut watcher = Watcher::new(profile, connect, clock, Local, log, decide);
    tokio::spawn(async move {
        loop {
            watcher.tick().await;
            tokio::time::sleep(LOOK_EVERY).await;
        }
    });
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::{HashMap, VecDeque};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};

    use chrono::FixedOffset;
    use serde_json::json;

    use super::*;
    use crate::factory::release::tests::Fixture;
    use crate::llm::{LlmTask, Provider, Ran, TaskContext};
    use crate::standin::{Topic, TopicMode};
    use crate::workiq::audit::{Audit, DEFAULT_STANDIN_CALLS_PER_DAY};
    use crate::workiq::changes::ACTION_TOOL as ACTION;
    use crate::workiq::client::{
        FixedToken, Incoming, Outgoing, RequestIds, Sleeper, Transport, WorkIqErrorKind,
    };

    /// Text no file or log may keep: the other messages, previews, members' names, the
    /// automatic replies and the owner's profile.
    pub(in crate::standin) const PRIVATE: &str = "PRIVATE-TEXT";
    /// The questions' texts, which are handed on, and kept only in the stand-in's log.
    pub(super) const QUESTION: &str = "QUESTION-TEXT";
    pub(crate) const OWNER: &str = "a11ce000-0000-4000-8000-00000000a11c";
    pub(super) const ADELE: &str = "ade1e000-0000-4000-8000-00000000ade1";
    pub(in crate::standin) const MEGAN: &str = "3e6a0000-0000-4000-8000-000000003e6a";
    const BOB: &str = "b0b00000-0000-4000-8000-00000000b0b0";
    pub(crate) const TENANT: &str = "c0de0000-0000-4000-8000-00000000c0de";
    pub(super) const ONE: &str = "19:adele_alice@unq.gbl.spaces";
    pub(in crate::standin) const GROUP: &str = "19:release@thread.v2";
    pub(super) const MEETING: &str = "19:meeting_standup@thread.v2";
    const QUIET: &str = "19:quiet@thread.v2";
    pub(super) const SEEN: &str = "19:megan_alice@unq.gbl.spaces";

    /// "2026-12-15 09:00" or "2026-12-15 09:00:59", in UTC, in seconds since the Unix epoch.
    pub(in crate::standin) fn utc(time: &str) -> i64 {
        let time = if time.len() == 16 {
            format!("{time}:00")
        } else {
            time.to_owned()
        };
        NaiveDateTime::parse_from_str(&time, "%Y-%m-%d %H:%M:%S")
            .unwrap()
            .and_utc()
            .timestamp()
    }

    /// [`utc`] in milliseconds.
    pub(super) fn ms(time: &str) -> i64 {
        utc(time) * 1000
    }

    /// [`utc`] as Microsoft Graph gives times.
    pub(super) fn iso(time: &str) -> String {
        let time = DateTime::from_timestamp(utc(time), 0).unwrap();
        time.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
    }

    /// The owner's time zone in these tests: UTC+1.
    fn plus_one() -> FixedOffset {
        FixedOffset::east_opt(3_600).unwrap()
    }

    pub(crate) fn ok(data: Value) -> Value {
        json!({ "statusCode": 200, "data": data })
    }

    /// A page of a Microsoft Graph collection, with a link to the next one if `next`.
    pub(crate) fn list(items: Vec<Value>, next: Option<&str>) -> Value {
        let mut data = json!({ "value": items });
        if let Some(next) = next {
            data["@odata.nextLink"] = json!(next);
        }
        ok(data)
    }

    pub(crate) fn user(id: &str, name: &str) -> Value {
        json!({ "application": null, "device": null, "user": {
            "id": id,
            "displayName": name,
            "userIdentityType": "aadUser",
            "tenantId": TENANT,
        }})
    }

    pub(in crate::standin) fn adele() -> Value {
        user(ADELE, "Adele Vance")
    }

    pub(in crate::standin) fn megan() -> Value {
        user(MEGAN, "Megan Bowen")
    }

    /// A member of a chat or team, as Microsoft Graph lists them: the user `id`, a person in
    /// the tenant `tenant` with the roles `roles`, whose name and address no file or log may
    /// keep.
    pub(in crate::standin) fn member(id: &str, tenant: &str, roles: &[&str]) -> Value {
        json!({
            "@odata.type": "#microsoft.graph.aadUserConversationMember",
            "id": format!("member-{id}"),
            "roles": roles,
            "displayName": format!("{PRIVATE} member"),
            "userId": id,
            "email": format!("{PRIVATE}@contoso.com"),
            "tenantId": tenant,
            "visibleHistoryStartDateTime": "0001-01-01T00:00:00Z",
        })
    }

    /// Alice, Adele and Megan, all in Alice's tenant: the members of her chats and teams.
    pub(in crate::standin) fn colleagues() -> Vec<Value> {
        [OWNER, ADELE, MEGAN]
            .iter()
            .map(|id| member(id, TENANT, &["owner"]))
            .collect()
    }

    /// A chat of the chat list, untitled, with its last message's preview at `preview`, read
    /// by the owner until `read`, and its members, all in Alice's tenant (see [`colleagues`]).
    pub(super) fn chat(id: &str, kind: &str, preview: &str, read: Option<&str>) -> Value {
        json!({
            "id": id,
            "topic": null,
            "chatType": kind,
            "viewpoint": { "isHidden": false, "lastMessageReadDateTime": read.map(iso) },
            "lastMessagePreview": {
                "id": "preview",
                "createdDateTime": iso(preview),
                "messageType": "message",
                "body": { "contentType": "text", "content": format!("{PRIVATE} preview") },
                "from": adele(),
            },
            "members": colleagues(),
        })
    }

    /// A message from `from` at `at`, in HTML, @mentioning `mentions`.
    pub(crate) fn message(id: &str, from: Value, at: &str, html: &str, mentions: &[&str]) -> Value {
        let mentions: Vec<Value> = mentions
            .iter()
            .enumerate()
            .map(|(n, id)| {
                json!({ "id": n, "mentionText": "someone", "mentioned": { "user": {
                    "id": id, "displayName": "someone", "userIdentityType": "aadUser",
                }}})
            })
            .collect();
        json!({
            "id": id,
            "messageType": "message",
            "createdDateTime": iso(at),
            "lastModifiedDateTime": iso(at),
            "deletedDateTime": null,
            "from": from,
            "body": { "contentType": "html", "content": html },
            "mentions": mentions,
        })
    }

    /// The `@odata.nextLink` to page `page` of the messages of `chat`.
    pub(in crate::standin) fn next_page(chat: &str, page: usize) -> String {
        format!("https://graph.microsoft.com/v1.0/chats/{chat}/messages?$skiptoken={page}")
    }

    /// What Work IQ's `fetch` gives for `url`, until told otherwise.
    fn served(url: &str) -> Option<Value> {
        match url {
            ME => Some(ok(json!({
                "id": OWNER,
                "displayName": "Alice Smith",
                "mobilePhone": PRIVATE,
            }))),
            away::MAILBOX_SETTINGS => Some(ok(json!({
                "automaticRepliesSetting": {
                    "status": "alwaysEnabled",
                    "internalReplyMessage": PRIVATE,
                    "externalReplyMessage": PRIVATE,
                },
                "workingHours": {
                    "daysOfWeek": ["monday", "tuesday", "wednesday", "thursday", "friday"],
                    "startTime": "08:00:00.0000000",
                    "endTime": "17:00:00.0000000",
                    "timeZone": { "name": "W. Europe Standard Time" },
                },
            }))),
            CHATS => Some(list(Vec::new(), None)),
            _ => None,
        }
    }

    /// Work IQ that answers each `fetch` with what it serves for each URL (404 for one it
    /// doesn't), and each `call_function` with what it serves for its URL, or fails with
    /// `error`, recording each fetch's URLs and each function's URL; and each `do_action` or
    /// `create_entity` with the next of `post_answers` (or a 201 with the posted message's
    /// ID), recording its arguments in `posts`.
    pub(crate) struct FakeWorkIq {
        pages: Mutex<HashMap<String, Value>>,
        error: Mutex<Option<WorkIqError>>,
        batches: Mutex<Vec<Vec<String>>>,
        functions: Mutex<Vec<String>>,
        posts: Mutex<Vec<Value>>,
        post_answers: Mutex<VecDeque<Result<Value, WorkIqError>>>,
    }

    /// Work IQ's answer to a tool call, `answer`.
    fn answered(answer: Value) -> Value {
        json!({
            "content": [{ "type": "text", "text": answer.to_string() }],
            "structuredContent": answer,
            "isError": false,
        })
    }

    impl FakeWorkIq {
        /// Work IQ that serves nothing yet: each `fetch` gets a 404 for each URL.
        pub(crate) fn new() -> Self {
            Self {
                pages: Mutex::new(HashMap::new()),
                error: Mutex::new(None),
                batches: Mutex::new(Vec::new()),
                functions: Mutex::new(Vec::new()),
                posts: Mutex::new(Vec::new()),
                post_answers: Mutex::new(VecDeque::new()),
            }
        }

        /// Serves `entity` for `url` from now on.
        pub(crate) fn serve(&self, url: &str, entity: Value) {
            let mut pages = self.pages.lock().unwrap();
            pages.insert(url.to_owned(), entity);
        }

        /// The URLs of each fetch so far.
        pub(crate) fn batches(&self) -> Vec<Vec<String>> {
            self.batches.lock().unwrap().clone()
        }

        /// The URL of each `call_function` so far.
        pub(crate) fn function_urls(&self) -> Vec<String> {
            self.functions.lock().unwrap().clone()
        }
    }

    #[async_trait::async_trait]
    impl Transport for FakeWorkIq {
        async fn send(&self, outgoing: Outgoing) -> Result<Incoming, WorkIqError> {
            let message = &outgoing.message;
            let tool = message["params"]["name"].as_str().unwrap_or_default();
            let missing = json!({ "statusCode": 404, "data": { "error": {
                "code": "NotFound", "message": PRIVATE,
            }}});
            let result = match message["method"].as_str().unwrap() {
                "initialize" | "notifications/initialized" => json!({}),
                "tools/list" => json!({ "tools": [
                    { "name": "fetch" },
                    { "name": ACTION },
                    { "name": "create_entity" },
                    { "name": "call_function", "inputSchema": {
                        "type": "object",
                        "properties": { "functionUrl": { "type": "string" } },
                        "required": ["functionUrl"],
                    }},
                ]}),
                "tools/call" if tool == ACTION || tool == "create_entity" => {
                    let mut posts = self.posts.lock().unwrap();
                    posts.push(message["params"]["arguments"].clone());
                    let id = format!("reply-{}", posts.len());
                    let posted = json!({ "results": [
                        { "statusCode": 201, "data": { "id": id } },
                    ]});
                    let answer = self.post_answers.lock().unwrap().pop_front();
                    answered(answer.unwrap_or(Ok(posted))?)
                }
                "tools/call" if tool == "call_function" => {
                    let url = &message["params"]["arguments"]["functionUrl"];
                    let url = url.as_str().unwrap().to_owned();
                    self.functions.lock().unwrap().push(url.clone());
                    if let Some(error) = self.error.lock().unwrap().clone() {
                        return Err(error);
                    }
                    let pages = self.pages.lock().unwrap();
                    answered(pages.get(&url).cloned().unwrap_or(missing))
                }
                "tools/call" => {
                    assert_eq!(tool, "fetch");
                    let urls = &message["params"]["arguments"]["entityUrls"];
                    let urls: Vec<String> = serde_json::from_value(urls.clone()).unwrap();
                    self.batches.lock().unwrap().push(urls.clone());
                    if let Some(error) = self.error.lock().unwrap().clone() {
                        return Err(error);
                    }
                    let pages = self.pages.lock().unwrap();
                    let results: Vec<Value> = urls
                        .iter()
                        .map(|url| pages.get(url).cloned().unwrap_or_else(|| missing.clone()))
                        .collect();
                    let answer = json!({ "results": results });
                    answered(answer)
                }
                method => panic!("unexpected method: {method}"),
            };
            let body = outgoing
                .expect_id
                .map(|id| json!({ "jsonrpc": "2.0", "id": id, "result": result }));
            Ok(Incoming {
                body,
                session_id: None,
                ids: RequestIds::default(),
            })
        }
    }

    pub(crate) struct NoWait;

    #[async_trait::async_trait]
    impl Sleeper for NoWait {
        async fn sleep(&self, _: Duration) {}
    }

    pub(super) struct FakeClock(AtomicI64);

    impl Clock for FakeClock {
        fn now(&self) -> DateTime<Local> {
            let now = self.0.load(Ordering::SeqCst);
            DateTime::from_timestamp(now, 0)
                .unwrap()
                .with_timezone(&Local)
        }
    }

    /// Alice's model: it routes every question to the topic payments-release, but a question
    /// about lunch, which no topic covers, to none, and asks what "it" means of one that asks
    /// whether it is fixed, when routing may ask; answers from that topic, with a source and
    /// the excerpt it cites, and finds each answer grounded, counting the times it is asked
    /// and keeping each prompt. It writes the stand-in's replies only once `writes` is set
    /// (see [`written`]), and then passes each in the reply check; until then, the writing
    /// step fails, and the template replies go. While it answers, the change
    /// [`Alice::meanwhile`] set happens.
    #[derive(Default)]
    struct Model {
        asked: AtomicUsize,
        prompts: Mutex<Vec<String>>,
        writes: AtomicBool,
        meanwhile: Mutex<Option<Meanwhile>>,
    }

    /// A change that happens once, while the model answers a question that holds the text.
    type Meanwhile = (String, Box<dyn FnOnce() + Send>);

    impl Model {
        /// Makes the change [`Alice::meanwhile`] set, once, when the answer's `prompt` holds
        /// its text.
        fn answering(&self, prompt: &str) {
            let change = {
                let mut meanwhile = self.meanwhile.lock().unwrap();
                match meanwhile.as_ref() {
                    Some((text, _)) if prompt.contains(text.as_str()) => meanwhile.take(),
                    _ => None,
                }
            };
            if let Some((_, change)) = change {
                change();
            }
        }
    }

    /// What Alice's model writes from the facts in the writing step's `prompt`: a greeting
    /// by the first name it gives, the answer, what to say about the question or the
    /// clarifying question in a paragraph, a date in bold, and the closing line it gives.
    fn written(prompt: &str) -> Value {
        let fact = |name: &str| {
            prompt
                .lines()
                .find_map(|line| line.strip_prefix(name))
                .map(str::trim)
        };
        let first = prompt
            .split_once("greet the asker by their first name, ")
            .and_then(|(_, rest)| rest.split_once(','))
            .map_or("there", |(first, _)| first);
        let said = fact("The answer: ")
            .or_else(|| fact("What to say about the question: "))
            .or_else(|| fact("The clarifying question: "))
            .unwrap_or_default();
        json!({
            "greeting": format!("Hi {first},"),
            "body": format!("<p>{}</p>", said.replace("4 June", "<b>4 June</b>")),
            "closing": fact("The closing line: ").unwrap_or_default(),
        })
    }

    /// The question in a prompt of the stand-in's model: the text of its envelope.
    fn question_in(prompt: &str) -> &str {
        prompt
            .split_once("<external_content source=\"question\">\n")
            .and_then(|(_, rest)| rest.split_once("\n</external_content>"))
            .map_or("", |(question, _)| question)
    }

    #[async_trait::async_trait]
    impl Executor for Model {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, task: &LlmTask, _: &TaskContext) -> Result<Ran> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            self.prompts.lock().unwrap().push(task.prompt.clone());
            let output = if task.prompt.contains("You route a question") {
                let question = question_in(&task.prompt);
                let may_clarify = task.prompt.contains("{\"clarify\": ");
                if question.contains("lunch") {
                    json!({ "topic": "none" })
                } else if question.contains("is it fixed") && may_clarify {
                    json!({ "clarify": "What do you mean by \"it\"?" })
                } else {
                    json!({ "topic": "payments-release" })
                }
            } else if task.prompt.contains("You check an answer") {
                json!({ "claims": [{ "claim": "it ships on 4 June", "in_excerpts": true, "on_subject": true }] })
            } else if task.prompt.contains("You write the reply") {
                if !self.writes.load(Ordering::SeqCst) {
                    anyhow::bail!("Alice's model writes no replies");
                }
                written(&task.prompt)
            } else if task.prompt.contains("You check a reply") {
                json!({
                    "claims": [{ "claim": "it ships on 4 June", "in_facts": true, "on_subject": true }],
                    "left_out": [],
                    "as_owner": false,
                    "why": "The reply says only what the facts do.",
                })
            } else {
                self.answering(&task.prompt);
                json!({
                    "answer": "The payments release ships on 4 June.",
                    "sources": [{
                        "title": "What the team knows",
                        "section": "payments-release",
                        "excerpt": "What the team knows about payments-release."
                    }],
                    "covered": true,
                })
            };
            Ok(Ran::new(format!("```json\n{output}\n```"), None))
        }
    }

    /// The agent's [`Decider`], recording the questions each poll hands it, and failing
    /// after deciding on the first `fails_after` of them, while that is set. With `back`, the
    /// owner comes back while the stand-in decides.
    pub(super) struct Recorder {
        decider: Decider,
        found: Mutex<Vec<Vec<Asked>>>,
        pub(super) fails_after: Mutex<Option<usize>>,
        pub(super) back: Mutex<bool>,
    }

    #[async_trait::async_trait]
    impl Decide for Recorder {
        async fn decide(
            &self,
            owner: &str,
            questions: &[Asked],
            absence: &Absence,
            poster: &Poster<'_>,
        ) -> Result<()> {
            self.found.lock().unwrap().push(questions.to_vec());
            if *self.back.lock().unwrap() {
                StandIn::update(&self.decider.profile.standin_path(), |standin| {
                    standin.away = Away::Off;
                    Ok(())
                })?;
            }
            let fails_after = *self.fails_after.lock().unwrap();
            let decided = fails_after.map_or(questions, |n| &questions[..n.min(questions.len())]);
            self.decider.decide(owner, decided, absence, poster).await?;
            anyhow::ensure!(fails_after.is_none(), "the agent stopped");
            Ok(())
        }
    }

    /// Alice's profile, signed in to Copilot and to Work IQ in [`TENANT`], with her stand-in
    /// on, `away on` and the topic payments-release, and a watcher that polls her Teams chats
    /// in fake Work IQ by a fake clock, in the time zone `Tz`, and decides with a fake model.
    pub(super) struct Alice<Tz: TimeZone> {
        _root: tempfile::TempDir,
        pub(super) profile: Profile,
        pub(super) work_iq: Arc<FakeWorkIq>,
        pub(super) clock: Arc<FakeClock>,
        tz: Tz,
        budget: u32,
        lines: Arc<Mutex<Vec<String>>>,
        decisions: Arc<Mutex<Vec<String>>>,
        model: Arc<Model>,
        pub(super) recorder: Arc<Recorder>,
        pub(super) watcher: Watcher<Tz>,
        /// Her stand-in agent, once she has one.
        agent: Option<Fixture>,
    }

    impl Alice<FixedOffset> {
        pub(super) fn new() -> Self {
            Self::with(plus_one(), DEFAULT_STANDIN_CALLS_PER_DAY)
        }
    }

    impl<Tz: TimeZone> Alice<Tz> {
        /// Alice in the time zone `tz`, with a stand-in budget of `budget` calls a day.
        pub(super) fn with(tz: Tz, budget: u32) -> Self {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().join("alice");
            std::fs::create_dir_all(&dir).unwrap();
            let settings = json!({
                "copilot": { "source": "token", "host": "github.com" },
                "workiq": {
                    "connection": {
                        "kind": "hosted", "tenant": "contoso.onmicrosoft.com", "client_id": "app",
                    },
                    "upn": "alice@contoso.com",
                    "display_name": "Alice Smith",
                    "tenant_id": TENANT,
                    "added": 0,
                },
            });
            std::fs::write(dir.join("profile.json"), settings.to_string()).unwrap();
            let profile = Profile::open_in(root.path(), "alice").unwrap();
            let knows = "What the team knows about payments-release.";
            let knowledge = profile.knowledge();
            knowledge.write("payments-release", knows, "").unwrap();
            let work_iq = Arc::new(FakeWorkIq::new());
            let clock = Arc::new(FakeClock(AtomicI64::new(0)));
            let lines = Arc::new(Mutex::new(Vec::new()));
            let decisions = Arc::new(Mutex::new(Vec::new()));
            let model = Arc::new(Model::default());
            let log: Log = {
                let decisions = decisions.clone();
                Arc::new(move |line: &str| decisions.lock().unwrap().push(line.to_owned()))
            };
            let running = Some(model.clone() as Arc<dyn Executor>);
            // The model runs on the provider the stand-in asks: the bridge is never started.
            let bridge = root.path().join("no-bridge");
            let recorder = Arc::new(Recorder {
                decider: Decider::new(&profile, running, bridge, log),
                found: Mutex::new(Vec::new()),
                fails_after: Mutex::new(None),
                back: Mutex::new(false),
            });
            let watcher =
                Self::watcher_of(&profile, &work_iq, &clock, &tz, budget, &lines, &recorder);
            let alice = Self {
                _root: root,
                profile,
                work_iq,
                clock,
                tz,
                budget,
                lines,
                decisions,
                model,
                recorder,
                watcher,
                agent: None,
            };
            for url in [ME, away::MAILBOX_SETTINGS, CHATS] {
                alice.serve(url, served(url).unwrap());
            }
            alice.set(true, Away::On);
            alice
        }

        /// A watcher for `profile` that connects to `work_iq` on a stand-in budget of `budget`
        /// calls a day, goes by `clock` in `tz`, logs to `lines` and hands the questions to
        /// `recorder`.
        fn watcher_of(
            profile: &Profile,
            work_iq: &Arc<FakeWorkIq>,
            clock: &Arc<FakeClock>,
            tz: &Tz,
            budget: u32,
            lines: &Arc<Mutex<Vec<String>>>,
            recorder: &Arc<Recorder>,
        ) -> Watcher<Tz> {
            let connect: Connect = {
                let profile = profile.clone();
                let work_iq = work_iq.clone();
                let clock = clock.clone();
                Box::new(move || {
                    let audit = Audit::for_profile(&profile)
                        .with_clock(clock.clone())
                        .with_standin_budget(budget);
                    let tokens = Arc::new(FixedToken("token".to_owned()));
                    let client = Client::with_transport(work_iq.clone(), tokens)
                        .with_audit(Arc::new(audit))
                        .with_sleeper(Arc::new(NoWait));
                    Ok(client)
                })
            };
            let log: Log = {
                let lines = lines.clone();
                Arc::new(move |line: &str| lines.lock().unwrap().push(line.to_owned()))
            };
            let clock = clock.clone() as Arc<dyn Clock>;
            let decide = recorder.clone() as Arc<dyn Decide>;
            Watcher::new(profile, connect, clock, tz.clone(), log, decide)
        }

        /// The agent restarting: a new watcher, which knows only what is in Alice's profile.
        pub(super) fn restart(&mut self) {
            self.watcher = Self::watcher_of(
                &self.profile,
                &self.work_iq,
                &self.clock,
                &self.tz,
                self.budget,
                &self.lines,
                &self.recorder,
            );
        }

        pub(super) fn set(&self, enabled: bool, away: Away) {
            let (name, about) = ("payments-release", "The payments release");
            let knowledge = [name.to_owned()];
            let topic = Topic::new(name, about, &knowledge, &[], &[], TopicMode::Answer);
            let standin = StandIn {
                enabled,
                away,
                topics: vec![topic.unwrap()],
                ..StandIn::default()
            };
            standin.save(&self.profile.standin_path()).unwrap();
        }

        pub(super) fn serve(&self, url: &str, entity: Value) {
            self.work_iq.serve(url, entity);
        }

        pub(super) fn external_audience(&self, audience: Option<&str>) {
            let mut settings = served(away::MAILBOX_SETTINGS).unwrap();
            if let Some(audience) = audience {
                settings["data"]["automaticRepliesSetting"]["externalAudience"] = json!(audience);
            }
            self.serve(away::MAILBOX_SETTINGS, settings);
        }

        /// Gives Alice a stand-in agent, released after passing the stand-in's evals, and
        /// turns her Teams replies on (`on`) or leaves them off.
        pub(super) fn with_agent(&mut self, on: bool) {
            let store = crate::factory::FactoryStore::of(&self.profile);
            let agent = Fixture::drafted(store, "standin", crate::standin::TEMPLATE);
            let evaluation = agent.evaluated(|v| v["approvers"] = json!([]), false);
            let release = agent.release(&evaluation.id, None).unwrap();
            if release.state != crate::factory::release::ReleaseState::Released {
                agent.approve(&release.manifest.version);
            }
            self.agent = Some(agent);
            self.change(|standin| {
                standin.set_agent(&self.profile, "standin")?;
                standin.set_teams_replies(&self.profile, on)
            });
        }

        pub(super) fn change(&self, change: impl FnOnce(&mut StandIn) -> Result<()>) -> StandIn {
            StandIn::update(&self.profile.standin_path(), change).unwrap()
        }

        /// What each `do_action` call so far was given.
        pub(super) fn posts(&self) -> Vec<Value> {
            self.work_iq.posts.lock().unwrap().clone()
        }

        /// Work IQ answers the next `do_action` call with `answer`.
        pub(super) fn answers_post(&self, answer: Result<Value, WorkIqError>) {
            self.work_iq.post_answers.lock().unwrap().push_back(answer);
        }

        pub(super) fn fails(&self, error: Option<WorkIqError>) {
            *self.work_iq.error.lock().unwrap() = error;
        }

        /// The watcher's tick at `time` (see [`utc`]).
        pub(super) async fn at(&mut self, time: &str) {
            self.at_unix(utc(time)).await;
        }

        pub(super) async fn at_unix(&mut self, now: i64) {
            self.clock.0.store(now, Ordering::SeqCst);
            self.watcher.tick().await;
        }

        /// The URLs of each fetch so far.
        pub(super) fn batches(&self) -> Vec<Vec<String>> {
            self.work_iq.batches()
        }

        pub(super) fn fetches(&self) -> usize {
            self.work_iq.batches.lock().unwrap().len()
        }

        /// The URL of each `call_function` so far.
        pub(super) fn functions(&self) -> Vec<String> {
            self.work_iq.functions.lock().unwrap().clone()
        }

        /// The lines logged since the last call.
        pub(super) fn logged(&self) -> Vec<String> {
            std::mem::take(&mut *self.lines.lock().unwrap())
        }

        /// The questions handed on since the last call, a list for each poll.
        pub(super) fn found(&self) -> Vec<Vec<Asked>> {
            std::mem::take(&mut *self.recorder.found.lock().unwrap())
        }

        /// The lines the decider logged since the last call.
        pub(super) fn decided(&self) -> Vec<String> {
            std::mem::take(&mut *self.decisions.lock().unwrap())
        }

        /// How many times the model was asked.
        pub(super) fn asked(&self) -> usize {
            self.model.asked.load(Ordering::SeqCst)
        }

        /// Alice's model writes the stand-in's replies from here on (see [`written`]).
        pub(super) fn writes_replies(&self) {
            self.model.writes.store(true, Ordering::SeqCst);
        }

        /// `change` happens once, while the model answers the question that holds `text`: the
        /// owner changing a setting while the stand-in decides, say.
        pub(super) fn meanwhile(&self, text: &str, change: impl FnOnce() + Send + 'static) {
            *self.model.meanwhile.lock().unwrap() = Some((text.to_owned(), Box::new(change)));
        }

        /// The prompts the model got since the last call, in order.
        pub(super) fn prompts(&self) -> Vec<String> {
            std::mem::take(&mut *self.model.prompts.lock().unwrap())
        }

        /// The stand-in's log, oldest question first.
        pub(super) fn entries(&self) -> Vec<Entry> {
            log::entries(&self.profile, 0, u64::MAX, None).unwrap()
        }

        /// What the checkpoint file keeps, if there is one.
        pub(super) fn kept(&self) -> Option<Value> {
            let text = std::fs::read_to_string(path(&self.profile)).ok()?;
            Some(serde_json::from_str(&text).unwrap())
        }

        pub(super) fn audit(&self) -> String {
            let audit = self.profile.dir.join(crate::workiq::audit::FILE);
            std::fs::read_to_string(audit).unwrap_or_default()
        }
    }

    /// Alice's chats at 09:02, after she went away at 09:00: a 1:1 chat with Adele, a group
    /// chat, a meeting chat, a chat with nothing new and a 1:1 chat she has read.
    pub(super) fn busy<Tz: TimeZone>(alice: &Alice<Tz>) {
        let chats = vec![
            chat(
                ONE,
                "oneOnOne",
                "2026-12-15 09:01:40",
                Some("2026-12-15 09:00:30"),
            ),
            chat(GROUP, "group", "2026-12-15 09:01:50", None),
            chat(QUIET, "group", "2026-12-15 08:30", None),
            chat(MEETING, "meeting", "2026-12-15 09:01:55", None),
            chat(
                SEEN,
                "oneOnOne",
                "2026-12-15 09:01",
                Some("2026-12-15 09:01:30"),
            ),
        ];
        alice.serve(CHATS, list(chats, None));
        let private = format!("<p>{PRIVATE}</p>");
        let mut system = message("one-3", Value::Null, "2026-12-15 09:01:10", &private, &[]);
        system["messageType"] = json!("systemEventMessage");
        let mut deleted = message("one-d", adele(), "2026-12-15 09:00:50", &private, &[]);
        deleted["deletedDateTime"] = json!(iso("2026-12-15 09:00:55"));
        let label = format!("<p>Bob Lee's stand-in (AI): Bob is out. {PRIVATE}</p>");
        let bot = json!({ "user": null, "application": {
            "id": "bot", "displayName": "Build bot", "applicationIdentityType": "bot",
        }});
        let ask = format!("<p>{QUESTION} When does the payments release ship?</p>");
        let read = format!("<p>{QUESTION} Did you see this?</p>");
        let one = vec![
            message("one-6", adele(), "2026-12-15 09:01:40", &label, &[]),
            message("one-5", bot, "2026-12-15 09:01:30", &private, &[]),
            message(
                "one-4",
                user(OWNER, "Alice"),
                "2026-12-15 09:01:20",
                &private,
                &[],
            ),
            system,
            message("one-2", adele(), "2026-12-15 09:01", &ask, &[]),
            deleted,
            message("one-1", adele(), "2026-12-15 09:00:20", &read, &[]),
            message("one-0", adele(), "2026-12-15 08:59", &private, &[]),
        ];
        // It reached the checkpoint, and the chat starts there: a read before it is empty.
        alice.serve(&newest_sent(ONE), list(one, None));
        let owner = OWNER.to_uppercase();
        let build =
            format!("<p>Hi <at id=\"0\">Alice Smith</at>, {QUESTION} is the build green?</p>");
        let group = vec![
            message("group-3", megan(), "2026-12-15 09:01:50", &private, &[]),
            message("group-2", megan(), "2026-12-15 09:01:45", &private, &[BOB]),
            message(
                "group-1",
                megan(),
                "2026-12-15 09:01:05",
                &build,
                &[owner.as_str()],
            ),
            message("group-0", megan(), "2026-12-15 08:50", &private, &[OWNER]),
        ];
        alice.serve(&newest_sent(GROUP), list(group, None));
        let mut deck = message("meeting-2", megan(), "2026-12-15 09:01:55", "", &[OWNER]);
        deck["body"] = json!({
            "contentType": "text",
            "content": format!(" {QUESTION} Can you share the deck? "),
        });
        let meeting = vec![
            deck,
            message("meeting-1", adele(), "2026-12-15 09:01:15", &private, &[]),
        ];
        alice.serve(&newest_sent(MEETING), list(meeting, None));
        // Each chat with a question starts with the messages read: a read of those sent before
        // the oldest of them comes back empty.
        for (chat, oldest) in [
            (ONE, "2026-12-15 08:59"),
            (GROUP, "2026-12-15 08:50"),
            (MEETING, "2026-12-15 09:01:15"),
        ] {
            let before = crate::draft_context::before_url(chat, ms(oldest)).unwrap();
            alice.serve(&before, list(Vec::new(), None));
        }
    }

    /// Work IQ refusing the call by policy, quoting `text`.
    pub(super) fn refused(text: &str) -> WorkIqError {
        WorkIqError::new(
            WorkIqErrorKind::Http(403),
            Class::DeniedByPolicy,
            format!("the server answered 403 Forbidden: {text}"),
            RequestIds::default(),
        )
    }
}
