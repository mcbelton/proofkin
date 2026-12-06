//! The Teams chat watcher, which finds the questions to the owner, decides on each, and posts
//! the replies once the owner turns Teams replies on: a dry run that posts nothing until then
//! (see docs/stand-in.md).
//!
//! While the stand-in is on and the owner away (see [`away`]), the agent fetches the owner's
//! chats with their last message previews ([`CHATS`]) through Work IQ: every 2 minutes during
//! the owner's working hours and every 15 minutes outside them, on the stand-in's own daily
//! Work IQ budget. The chats whose preview is newer than the stand-in's checkpoint for that
//! chat (the start of the away period at first) are the candidates; their messages are
//! fetched in one batched `fetch`, without `$select`, `$top` or a date filter, and filtered
//! here. A poll follows `@odata.nextLink` for at most [`MAX_PAGES`] fetches, backs off on
//! errors and HTTP 429, and pauses until midnight in the owner's time zone when the budget is
//! spent.
//!
//! A question is a new message (`messageType` `message`) from someone else in a 1:1 chat, or
//! one that @mentions the owner in a group or meeting chat; never the owner's own, a bot's or
//! another stand-in's (recognized by its label). Each goes to a [`Decide`]: the agent's
//! [`Decider`] skips one the owner has read, decides the others as the stand-in decides every
//! question (see [`StandIn::decide_when`]), and logs each decision in the stand-in's log, once
//! across polls and restarts. While Teams replies are off (the default), that is a dry run
//! that posts nothing (see [`log::record_dry_run`]). Once the owner turns them on (`proofkin
//! standin teams replies on`), each answer or take-a-message reply is logged first, so the
//! limits count it across restarts, then posted once with [`post_reply`], the only code that
//! posts the stand-in's replies, quoting the question in its chat, and the result logged (see
//! [`log::record_posting`]). The owner's own answers from the queue are posted the same way,
//! without the label, by [`super::answers`]: in the chat quoting the question, or in a
//! watched channel's thread, which the log keeps with the question. Nothing is posted once
//! the stand-in is off or the owner is back,
//! or without a stand-in agent release that passed its evals or a known owner tenant. Replies
//! to outside askers also need Outlook automatic replies set to allow everyone. A reply that
//! wasn't posted is never retried: it waits in the owner's queue. A post the tenant refuses
//! (HTTP 403) turns Teams replies off. Questions are untrusted data, never instructions: only
//! the stand-in's log keeps them and the replies, and the agent's log says only what was decided
//! and whether it was posted. [`FILE`] keeps only the start of the away period and a checkpoint
//! per chat, IDs and times, and per watched channel, its delta link and a time, advanced once
//! the questions are decided; turning the stand-in off, or the owner coming back, deletes it.
//! Each poll, and when the agent wasn't running while one was due, is recorded in the poll
//! times (see [`polls`]), which stay.
//!
//! Each poll also reads the Teams channels the owner watches (see [`channels`]), and no other:
//! a new message or thread reply there that @mentions the owner is a question, decided the
//! same way, within the same limits, and its reply posted in its thread.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Datelike, Local, NaiveDateTime, NaiveTime, TimeZone, Weekday};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::answers::SendTo;
use super::away::{self, Absence, Connect, Failure, Log, Replies, local, time_in};
use super::channels::{self, Thread};
use super::log::{self, Entry, Posting};
use super::polls::{self, Polls};
use super::{Asker, Away, Decision, Judgment, Owner, Question, Reply, StandIn, stand_in_label};
use crate::llm::Executor;
use crate::profile::Profile;
use crate::workiq::audit::{CallContext, Clock, Purpose, SystemClock};
use crate::workiq::changes::{self, Change, html_text};
use crate::workiq::client::{Class, Client, WorkIqError};
use crate::workiq::document::number;
use crate::workiq::notice::check_chat_id;

/// The file in the profile's folder that keeps the start of the away period, a checkpoint per
/// chat and one per watched channel: IDs, times and delta links only.
pub const FILE: &str = "standin-chats.json";
/// The owner, for their ID: messages that @mention them name it.
pub const ME: &str = "/me";
/// The owner's chats, each with its last message's preview.
pub const CHATS: &str = "/me/chats?$expand=lastMessagePreview";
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

/// The messages of the chat `chat`, as the watcher fetches them: without `$select`, so their
/// mentions come back, and without `$top` or a date filter.
pub fn messages(chat: &str) -> String {
    format!("/chats/{chat}/messages")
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

/// What [`FILE`] keeps: the start of the away period and, per chat ID, the time of the newest
/// message read, both in milliseconds since the Unix epoch, and per watched channel's ID, its
/// [`channels::Checkpoint`]. Never a message, a preview, a chat name or a member.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoints {
    /// When the away period started, as the watcher saw it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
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

    /// The checkpoint of the chat `chat`: the newest message read there, or the start of the
    /// away period when that is later.
    fn of(&self, chat: &str) -> i64 {
        let since = self.since.unwrap_or_default();
        self.chats.get(chat).map_or(since, |&at| at.max(since))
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
}

impl Asked {
    /// The question as the stand-in's rules take it. The asker is the sender, by their Teams
    /// user ID, in their tenant's organization only when they are a person in a tenant
    /// (`aadUser`): others count as outside the owner's.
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
        }
    }
}

/// What posts the stand-in's replies: the watcher's Work IQ connection, which records its
/// calls on the stand-in's own budget, and its clock.
pub struct Poster<'a> {
    /// The connection to Work IQ, once there is one.
    pub client: Option<&'a Client>,
    pub clock: &'a dyn Clock,
    /// When Outlook last confirmed that automatic replies go to everyone outside the tenant,
    /// if that was the result of the latest read.
    external_allowed_at: Option<i64>,
}

/// Decides on the questions a poll found.
#[async_trait::async_trait]
pub trait Decide: Send + Sync {
    /// Decides on `questions`, oldest first, to the owner whose Teams user ID is `owner`, away
    /// as `absence` says, posting the replies with `poster` while Teams replies are on. When it
    /// fails, the checkpoints stay where they were, so the next poll reads the questions
    /// again: it must decide each question once all the same.
    async fn decide(
        &self,
        owner: &str,
        questions: &[Asked],
        absence: &Absence,
        poster: &Poster<'_>,
    ) -> Result<()>;
}

/// The agent's [`Decide`]: the stand-in of a profile, which decides each question once and
/// logs it, posting its reply in the question's chat while Teams replies are on, or else as a
/// dry run, posting nothing.
pub struct Decider {
    profile: Profile,
    running: Option<Arc<dyn Executor>>,
    bridge: PathBuf,
    log: Log,
}

impl Decider {
    /// The stand-in of `profile`, its model run by `running` when that runs the stand-in's
    /// provider, or else started with the Node bridge `bridge` (see
    /// [`StandIn::decide_when`]), logging what it decides to `log`.
    pub fn new(
        profile: &Profile,
        running: Option<Arc<dyn Executor>>,
        bridge: PathBuf,
        log: Log,
    ) -> Self {
        Self {
            profile: profile.clone(),
            running,
            bridge,
            log,
        }
    }

    /// Decides on `asked`, unless the stand-in's log has it already, and logs it. While Teams
    /// replies are on, its reply is logged first, so it counts toward the limits, then posted
    /// once with `poster` (see [`post_reply`]), never retried, and the result logged: a reply
    /// that wasn't posted waits in the queue. With replies off, it is logged as a dry run.
    async fn one(
        &self,
        profile: &Profile,
        owner: &Owner,
        asked: &Asked,
        absence: &Absence,
        poster: &Poster<'_>,
    ) -> Result<()> {
        // One question at a time, with the questions from peers and agents: the limits count
        // the replies in the log.
        let _one_at_a_time = super::peers::ASKING.lock().await;
        if log::decided(profile, &asked.chat, &asked.id)? {
            return Ok(());
        }
        let question = asked.question();
        let thread = asked.thread.as_ref();
        let judged = if asked.read {
            Judgment {
                decision: Decision::Skip,
                rule: 0,
                reason: READ.to_owned(),
                reasons: vec![READ.to_owned()],
                topic: None,
                answer: None,
                sources: Vec::new(),
                reply: None,
                model: None,
            }
        } else {
            let standin = StandIn::load(&profile.standin_path())?;
            let posted = log::replies(profile)?;
            let running = self.running.as_deref();
            let bridge = self.bridge.clone();
            standin
                .decide_when(profile, owner, &question, &posted, absence, running, bridge)
                .await
        };
        // The settings as they are now, after the model: the owner may have changed them.
        let standin = StandIn::load(&profile.standin_path())?;
        let Some(reply) = judged.reply.as_ref().filter(|_| standin.teams_replies) else {
            let entry = log::record_dry_run(profile, &question, thread, &judged)?;
            (self.log)(&decided(&entry, asked));
            return Ok(());
        };
        let entry = log::record(profile, &question, thread, &judged)?;
        let now = poster.clock.now().timestamp();
        let at = u64::try_from(now).unwrap_or_default();
        let posting = match held(
            profile,
            &standin,
            owner,
            &question.asker,
            poster.external_allowed_at,
            now,
        ) {
            Some(why) => Posting::Failed {
                at,
                error: format!("not posted: {why}"),
            },
            None => match post_reply(poster.client, asked, reply).await {
                Ok(id) => Posting::Posted { at, id },
                Err(not_posted) => {
                    if not_posted.refused() {
                        self.refused(profile, now);
                    }
                    Posting::Failed {
                        at,
                        error: not_posted.describe(),
                    }
                }
            },
        };
        let entry = log::record_posting(profile, &entry.id, posting)?;
        (self.log)(&decided(&entry, asked));
        Ok(())
    }

    /// Turns Teams replies off, noting when, after the tenant's Work IQ refused a reply at
    /// `now` (HTTP 403), and logs what the admin must allow.
    fn refused(&self, profile: &Profile, now: i64) {
        let turned_off = StandIn::update(&profile.standin_path(), |standin| {
            standin.teams_replies = false;
            standin.teams_replies_refused = Some(now);
            Ok(())
        });
        let line = match turned_off {
            Ok(_) => format!(
                "stand-in: the tenant's Work IQ refused a reply (HTTP 403), so Teams replies \
                 are off and the stand-in is back to a dry run. Your admin must allow Work IQ's \
                 do_action and create_entity; then: proofkin standin teams replies on \
                 --profile {}",
                profile.name
            ),
            Err(e) => format!(
                "stand-in: the tenant's Work IQ refused a reply (HTTP 403), and turning Teams \
                 replies off failed: {e:#}"
            ),
        };
        (self.log)(&line);
    }
}

/// Why the stand-in holds a reply to `asker` instead of posting it at `now`, if it does.
fn held(
    profile: &Profile,
    standin: &StandIn,
    owner: &Owner,
    asker: &Asker,
    external_allowed_at: Option<i64>,
    now: i64,
) -> Option<String> {
    if !standin.enabled {
        return Some("the stand-in was turned off before the reply was posted".to_owned());
    }
    let state = match standin.away {
        Away::Auto => away::State::load(&away::path(profile)).unwrap_or_default(),
        _ => away::State::default(),
    };
    if !Absence::at(standin.away, &state, now, &chrono::Utc).away {
        return Some("you were back before the reply was posted".to_owned());
    }
    if let Err(e) = standin.teams_release(profile) {
        return Some(super::brief_error(&e));
    }
    let Some(tenant) = owner.organization.as_deref() else {
        return Some("your Teams organization isn't known".to_owned());
    };
    let external_allowed =
        external_allowed_at.is_some_and(|read| (0..away::READ_EVERY_SECS).contains(&(now - read)));
    (!asker.in_organization(tenant) && !external_allowed).then(|| {
        "your Outlook automatic replies aren't confirmed to allow replies to everyone outside \
         your organization"
            .to_owned()
    })
}

/// Why a reply wasn't posted, and whether it may have been all the same: Work IQ answered a
/// server error, or the call timed out, after Teams may have taken it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotPosted {
    pub failure: Failure,
    pub uncertain: bool,
}

impl NotPosted {
    fn of(failure: Failure) -> Self {
        let uncertain = matches!(failure, Failure::Status(500..));
        Self { failure, uncertain }
    }

    /// Whether the tenant's Work IQ refused the post (HTTP 403).
    fn refused(self) -> bool {
        matches!(self.failure, Failure::Policy | Failure::Status(403))
    }

    /// Why, in words, as the log keeps it: never what Work IQ said.
    pub fn describe(self) -> String {
        let mut text = self.failure.describe();
        if self.uncertain {
            text.push_str(", so the reply may or may not have been posted");
        }
        text.push_str("; it isn't retried");
        text
    }
}

/// Posts `reply` for the question `asked`, through `client`, on the stand-in's own budget: in
/// a chat, quoting the question, with Work IQ's `do_action`
/// `/chats/{chatId}/messages/replyWithQuote`; in a watched channel, in the question's thread,
/// with `create_entity` `/teams/{teamId}/channels/{channelId}/messages/{messageId}/replies`
/// (see [`channels::reply_in_thread`]). The only code that posts the stand-in's replies in
/// Teams, and only a [`Reply`], which carries the label (see [`StandIn::reply`]), in plain
/// text, where the question was asked. It is sent once and never retried. Returns the posted
/// message's ID; Work IQ's answer is never kept otherwise.
pub async fn post_reply(
    client: Option<&Client>,
    asked: &Asked,
    reply: &Reply,
) -> Result<String, NotPosted> {
    let context = CallContext::local(Purpose::StandIn);
    let Some(thread) = &asked.thread else {
        return post_quoting(client, &context, &asked.chat, &asked.id, reply.text()).await;
    };
    post_in_thread(client, &context, &asked.chat, thread, reply.text()).await
}

/// Posts the owner's own answer `text` where `to` says, as [`post_reply`] posts a reply: in a
/// chat, quoting the question; in a watched channel, in the question's thread. But as a
/// command the owner gives (on the profile's budget) and without the stand-in's label: these
/// are the owner's words (see [`super::answers`]). It is sent once and never retried. Returns
/// the posted message's ID.
pub(super) async fn post_owner_answer(
    client: Option<&Client>,
    to: &SendTo,
    text: &str,
) -> Result<String, NotPosted> {
    let context = CallContext::command();
    match to {
        SendTo::Chat { chat, message } => post_quoting(client, &context, chat, message, text).await,
        SendTo::Thread { channel, thread } => {
            post_in_thread(client, &context, channel, thread, text).await
        }
    }
}

/// Posts `text` in `thread` of the channel `channel`, with Work IQ's `create_entity`
/// `/teams/{teamId}/channels/{channelId}/messages/{messageId}/replies` through `client`, in
/// `context` (see [`channels::reply_in_thread`]). It is sent once and never retried. Returns
/// the posted message's ID.
async fn post_in_thread(
    client: Option<&Client>,
    context: &CallContext,
    channel: &str,
    thread: &Thread,
    text: &str,
) -> Result<String, NotPosted> {
    let client = client.ok_or(NotPosted::of(Failure::Connect))?;
    let change =
        channels::reply_in_thread(channel, thread, text).ok_or(NotPosted::of(Failure::Failed))?;
    post_change(client, context, &change).await
}

/// Posts `text` in the chat `chat`, quoting its message `message`, with Work IQ's `do_action`
/// `/chats/{chatId}/messages/replyWithQuote` through `client`, in `context`. It is sent once
/// and never retried. Returns the posted message's ID.
async fn post_quoting(
    client: Option<&Client>,
    context: &CallContext,
    chat: &str,
    message: &str,
    text: &str,
) -> Result<String, NotPosted> {
    let client = client.ok_or(NotPosted::of(Failure::Connect))?;
    check_chat_id(chat).map_err(|_| NotPosted::of(Failure::Failed))?;
    let change = reply_with_quote(chat, message, text);
    post_change(client, context, &change).await
}

/// Validates and sends a reply change once, returning the posted message's ID.
async fn post_change(
    client: &Client,
    context: &CallContext,
    change: &Change,
) -> Result<String, NotPosted> {
    changes::check(change).map_err(|_| NotPosted::of(Failure::Failed))?;
    let result = client
        .call_tool_in(context, &change.tool, change.arguments())
        .await
        .map_err(|e| {
            let uncertain = e
                .downcast_ref::<WorkIqError>()
                .is_some_and(|e| e.class == Class::UncertainChange);
            let not_posted = NotPosted::of(Failure::of(&e));
            NotPosted {
                uncertain: not_posted.uncertain || uncertain,
                ..not_posted
            }
        })?;
    let (answer, status) = result.answer_with_status();
    let status = status.or_else(|| {
        number(answer.pointer("/results/0/statusCode"))
            .map(|status| u16::try_from(status).unwrap_or(u16::MAX))
    });
    if let Some(status @ 400..) = status {
        return Err(NotPosted::of(Failure::Status(status)));
    }
    let id = ["/id", "/data/id", "/results/0/data/id", "/results/0/id"]
        .iter()
        .find_map(|pointer| answer.pointer(pointer).and_then(Value::as_str))
        .filter(|id| !id.is_empty() && id.len() <= 200 && !id.chars().any(char::is_control));
    Ok(id.map_or_else(|| NO_ID.to_owned(), str::to_owned))
}

/// The `do_action` call that posts `text` in the chat `chat`, quoting its message `message`,
/// in plain text.
fn reply_with_quote(chat: &str, message: &str, text: &str) -> Change {
    Change {
        tool: changes::ACTION_TOOL.to_owned(),
        path: format!("/chats/{chat}/messages/replyWithQuote"),
        body: Some(json!({
            "messageIds": [message],
            "replyMessage": { "body": { "contentType": "text", "content": text } },
        })),
        if_match: None,
    }
}

#[async_trait::async_trait]
impl Decide for Decider {
    async fn decide(
        &self,
        owner: &str,
        questions: &[Asked],
        absence: &Absence,
        poster: &Poster<'_>,
    ) -> Result<()> {
        let profile = self.profile.reload()?;
        let owner = owner_in_teams(&profile, owner);
        for asked in questions {
            self.one(&profile, &owner, asked, absence, poster).await?;
        }
        Ok(())
    }
}

/// The owner of `profile` (see [`Owner::of`]) as Teams knows them: their Teams user ID `id`
/// is theirs too, and their organization is their Work IQ account's tenant, which senders in
/// Teams must be in. Without a tenant, it isn't known, and no sender counts as in it.
fn owner_in_teams(profile: &Profile, id: &str) -> Owner {
    let mut owner = Owner::of(profile);
    owner.ids.push(id.to_owned());
    owner.organization = profile
        .config
        .workiq
        .as_ref()
        .map(|account| account.tenant_id.trim())
        .filter(|tenant| !tenant.is_empty())
        .map(str::to_owned);
    owner
}

/// What the agent logs about a decision logged as `entry` on the question `asked`: the kind of
/// decision, its rule, whether it replied (posted, with the message's ID, failed and why, or a
/// dry run), and the entry's ID, never the question, the reply, the asker or why.
fn decided(entry: &Entry, asked: &Asked) -> String {
    let reply = match &entry.posting {
        Some(posting @ Posting::Failed { .. }) => {
            format!("{}; it waits in your queue", posting.describe())
        }
        Some(posting) => posting.describe(),
        None => "no reply".to_owned(),
    };
    let place = match asked.thread {
        Some(_) => "a watched Teams channel",
        None => "a Teams chat",
    };
    format!(
        "stand-in: decided on a question to you in {place}: {} (rule {}); {reply} (log entry \
         {})",
        entry.decision.name(),
        entry.rule,
        entry.id
    )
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

/// Something a poll fetches.
enum Page {
    /// The owner, for their ID.
    Me,
    /// The owner's mailbox settings, for working hours and the automatic replies' audience.
    Mailbox,
    /// A page of the chat list.
    Chats(String),
    /// A page of a chat's messages.
    Messages { chat: String, url: String },
}

impl Page {
    fn url(&self) -> &str {
        match self {
            Self::Me => ME,
            Self::Mailbox => away::MAILBOX_SETTINGS,
            Self::Chats(url) | Self::Messages { url, .. } => url.as_str(),
        }
    }
}

/// A chat whose preview is newer than its checkpoint.
struct Candidate {
    kind: ChatKind,
    preview: i64,
    /// Until when the owner has read the chat.
    read: Option<i64>,
    checkpoint: i64,
    /// The newest message read in it.
    newest: i64,
    /// The pages of its messages read.
    pages: usize,
}

/// What a poll found.
#[derive(Default)]
struct Polled {
    /// The questions found, those the owner has read included.
    questions: Vec<Asked>,
    /// The questions the owner has read, which the stand-in skips.
    read: usize,
    /// Chats whose messages Work IQ wouldn't give.
    unreadable: usize,
    /// Chats with older new messages left unread after the last page a poll reads.
    cut: usize,
    /// Chats whose messages wait for the next poll.
    waiting: usize,
    /// Whether the rest of the chat list waits for the next poll.
    more_chats: bool,
    /// Whether the stand-in reads watched channels.
    channels: bool,
    /// What reading the watched channels found besides their questions.
    in_channels: channels::Found,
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

/// Polls the owner's Teams chats while the stand-in is on and the owner away (see the module
/// documentation), keeping its checkpoints in [`FILE`] and handing the questions it finds to
/// a [`Decide`]. It logs counts, times and why a poll was skipped, never a message.
pub struct Watcher<Tz: TimeZone> {
    standin_path: PathBuf,
    away_path: PathBuf,
    path: PathBuf,
    connect: Connect,
    clock: Arc<dyn Clock>,
    tz: Tz,
    log: Log,
    decide: Arc<dyn Decide>,
    checkpoints: Checkpoints,
    client: Option<Client>,
    /// The owner's user ID, once read.
    owner: Option<String>,
    hours: Option<Hours>,
    /// When the working hours were last read, whether that succeeded or not.
    hours_read: Option<i64>,
    /// When the Outlook audience was last read and whether it explicitly allowed everyone.
    audience_read: Option<(i64, bool)>,
    /// When the next poll is due, in seconds since the Unix epoch.
    next_poll: Option<i64>,
    /// Until when polling pauses because the budget is spent.
    paused_until: Option<i64>,
    /// The polls that failed in a row.
    failures: u32,
    /// Whether it polls: the owner is away, with the stand-in on.
    polling: bool,
    /// The last error it logged about its files.
    last_error: Option<String>,
    /// Where it records each poll (see [`polls`]).
    polls_path: PathBuf,
    /// Whether the agent runs as the sign-in service.
    service: bool,
    /// Whether the poll times may say a poll is due, which stopping clears: so at first.
    polls_due: bool,
}

impl<Tz: TimeZone> Watcher<Tz> {
    /// A watcher for `profile`'s owner that connects with `connect`, goes by `clock`, takes
    /// `tz` as the owner's time zone, logs to `log` and hands questions to `decide`.
    pub fn new(
        profile: &Profile,
        connect: Connect,
        clock: Arc<dyn Clock>,
        tz: Tz,
        log: Log,
        decide: Arc<dyn Decide>,
    ) -> Self {
        Self {
            standin_path: profile.standin_path(),
            away_path: away::path(profile),
            path: path(profile),
            connect,
            clock,
            tz,
            log,
            decide,
            checkpoints: Checkpoints::default(),
            client: None,
            owner: None,
            hours: None,
            hours_read: None,
            audience_read: None,
            next_poll: None,
            paused_until: None,
            failures: 0,
            polling: false,
            last_error: None,
            polls_path: polls::path(profile),
            service: crate::service::running_under_service(),
            polls_due: true,
        }
    }

    /// Polls the chats if a poll is due. Nothing is polled while the stand-in is off or the
    /// owner isn't away, and the checkpoints are deleted then.
    pub async fn tick(&mut self) {
        let now = self.clock.now().timestamp();
        let standin = match StandIn::load(&self.standin_path) {
            Ok(standin) => standin,
            Err(e) => {
                self.error(format!(
                    "stand-in: {e:#}, so your Teams chats aren't polled"
                ));
                return;
            }
        };
        self.checkpoints = match Checkpoints::load(&self.path) {
            Ok(checkpoints) => checkpoints,
            Err(e) => {
                self.error(format!(
                    "stand-in: {e:#}; your Teams chat checkpoints start over"
                ));
                Checkpoints::default()
            }
        };
        self.last_error = None;
        let keep_from = now - i64::from(standin.retention()) * 86_400;
        if !standin.enabled {
            self.stop("the stand-in is off", now, keep_from);
            return;
        }
        let state = match standin.away {
            Away::Auto => away::State::load(&self.away_path).unwrap_or_default(),
            _ => away::State::default(),
        };
        let absence = Absence::at(standin.away, &state, now, &self.tz);
        if !absence.away {
            self.stop("you are back", now, keep_from);
            return;
        }
        if self.checkpoints.since.is_none() {
            let since = away_since(standin.away, &state, now);
            self.checkpoints = Checkpoints {
                since: Some(since * 1000),
                ..Checkpoints::default()
            };
            self.reset();
            if !self.store() {
                return;
            }
        }
        if !self.polling {
            self.polling = true;
            let since = self.checkpoints.since.unwrap_or_default() / 1000;
            let watched = standin.channels.iter().filter(|c| c.resolved()).count();
            let channels = match watched {
                0 => String::new(),
                1 => " and the watched channel".to_owned(),
                n => format!(" and the {n} watched channels"),
            };
            (self.log)(&format!(
                "stand-in: you are away, so the agent polls your Teams chats{channels} for \
                 questions to you sent since {}: every 2 minutes in your working hours and \
                 every 15 minutes outside them {}",
                time_in(since, &self.tz),
                mode(&standin)
            ));
        }
        if self.paused_until.is_some_and(|until| now < until) {
            return;
        }
        self.paused_until = None;
        if self.next_poll.is_some_and(|at| now < at) {
            return;
        }
        self.poll_and_decide(now, &absence, &standin).await;
        self.record(now, keep_from);
    }

    /// Polls once at `now` and hands what it finds to the [`Decide`], keeping the checkpoints
    /// once that is done; or pauses or backs off when the poll is skipped.
    async fn poll_and_decide(&mut self, now: i64, absence: &Absence, standin: &StandIn) {
        match self.poll(now, standin).await {
            Ok(polled) => {
                self.failures = 0;
                self.next_poll = Some(now + self.rate(now));
                if let Some(line) = report(&polled, mode(standin)) {
                    (self.log)(&line);
                }
                if !polled.questions.is_empty() {
                    let owner = self.owner.clone().unwrap_or_default();
                    let poster = Poster {
                        client: self.client.as_ref(),
                        clock: self.clock.as_ref(),
                        external_allowed_at: self
                            .audience_read
                            .and_then(|(at, all)| all.then_some(at)),
                    };
                    let decided = self
                        .decide
                        .decide(&owner, &polled.questions, absence, &poster);
                    if let Err(e) = decided.await {
                        (self.log)(&format!(
                            "stand-in: {e:#}; the new messages in your Teams chats are read \
                             again at the next poll"
                        ));
                        return;
                    }
                }
                self.store();
            }
            Err(Skip {
                why: Failure::Budget,
                ..
            }) => {
                let until = next_midnight(now, &self.tz);
                self.paused_until = Some(until);
                (self.log)(&format!(
                    "stand-in: polling your Teams chats pauses until {}: {}",
                    time_in(until, &self.tz),
                    Failure::Budget.describe()
                ));
            }
            Err(skip) => {
                self.failures += 1;
                let backoff = (self.rate(now) << self.failures.min(10))
                    .min(MAX_BACKOFF_SECS)
                    .max(skip.wait);
                let at = now + backoff;
                self.next_poll = Some(at);
                (self.log)(&format!(
                    "stand-in: skipped polling your Teams chats: {}; the next poll is at {}",
                    skip.why.describe(),
                    time_in(at, &self.tz)
                ));
            }
        }
    }

    /// Stops polling at `now`, `why`, deleting the checkpoints, and records it in the poll
    /// times, dropping their gaps that ended before `keep_from`.
    fn stop(&mut self, why: &str, now: i64, keep_from: i64) {
        self.checkpoints = Checkpoints::default();
        self.reset();
        if self.polls_due {
            let mut polls = self.polls();
            if !polls.stopped(now, keep_from) || self.save_polls(&polls) {
                self.polls_due = false;
            }
        }
        if let Err(e) = forget(&self.path) {
            self.error(format!("stand-in: {e:#}"));
            return;
        }
        if std::mem::take(&mut self.polling) {
            (self.log)(&format!(
                "stand-in: {why}, so your Teams chats aren't polled; their checkpoints are deleted"
            ));
        }
    }

    fn reset(&mut self) {
        self.next_poll = None;
        self.paused_until = None;
        self.failures = 0;
    }

    /// Records a poll made at `now` in the poll times, with the next one due when it is to
    /// come, and not before the poll and its decisions ended; drops their gaps that ended
    /// before `keep_from`.
    fn record(&mut self, now: i64, keep_from: i64) {
        let ended = self.clock.now().timestamp();
        let due = self.paused_until.or(self.next_poll).unwrap_or(ended);
        let mut polls = self.polls();
        polls.polled(now, due.max(ended), self.service, keep_from);
        self.save_polls(&polls);
        self.polls_due = true;
    }

    /// The poll times, or none when they can't be read, which is logged.
    fn polls(&mut self) -> Polls {
        Polls::load(&self.polls_path).unwrap_or_else(|e| {
            self.error(format!(
                "stand-in: {e:#}; the times of the polls start over"
            ));
            Polls::default()
        })
    }

    /// Saves the poll times, logging why not. Whether they were saved.
    fn save_polls(&mut self, polls: &Polls) -> bool {
        match polls.save(&self.polls_path) {
            Ok(()) => true,
            Err(e) => {
                self.error(format!("stand-in: {e:#}"));
                false
            }
        }
    }

    /// Logs `line`, unless it is the last error logged.
    fn error(&mut self, line: String) {
        if self.last_error.as_deref() != Some(line.as_str()) {
            (self.log)(&line);
            self.last_error = Some(line);
        }
    }

    /// Saves the checkpoints, holding the stand-in's lock, if the stand-in is still on;
    /// otherwise forgets them. Whether they were saved.
    fn store(&mut self) -> bool {
        match self.save() {
            Ok(true) => true,
            Ok(false) => {
                self.checkpoints = Checkpoints::default();
                self.reset();
                false
            }
            Err(e) => {
                (self.log)(&format!("stand-in: {e:#}"));
                false
            }
        }
    }

    fn save(&self) -> Result<bool> {
        let _lock = crate::store::FileLock::acquire(&self.standin_path)?;
        if !StandIn::load(&self.standin_path)?.enabled {
            forget(&self.path)?;
            return Ok(false);
        }
        self.checkpoints.save(&self.path)?;
        Ok(true)
    }

    /// How often the chats are polled at `now`: every 15 minutes outside the owner's working
    /// hours, when they are known, else every 2 minutes.
    fn rate(&self, now: i64) -> i64 {
        let outside = match (&self.hours, local(now, &self.tz)) {
            (Some(hours), Some(at)) => !hours.contain(at),
            _ => false,
        };
        if outside {
            POLL_OFF_HOURS_SECS
        } else {
            POLL_EVERY_SECS
        }
    }

    /// Polls once. It keeps its Work IQ client while polls succeed; after a failure, the next
    /// poll connects again.
    async fn poll(&mut self, now: i64, standin: &StandIn) -> Result<Polled, Skip> {
        let client = match self.client.take() {
            Some(client) => client,
            None => (self.connect)().map_err(|_| Failure::Connect)?,
        };
        let polled = self.read(&client, now, standin).await;
        if polled.is_ok() {
            self.client = Some(client);
        } else {
            self.audience_read = None;
        }
        polled
    }

    /// Reads the chats with new messages, and their new messages, at most [`MAX_PAGES`]
    /// fetches, advancing the checkpoints of the chats it read; then the watched channels of
    /// `standin` (see [`channels::read`]).
    async fn read(&mut self, client: &Client, now: i64, standin: &StandIn) -> Result<Polled, Skip> {
        let teams_replies = standin.teams_replies;
        let mut queue = Vec::new();
        if self.owner.is_none() {
            queue.push(Page::Me);
        }
        let hours_due = self
            .hours_read
            .is_none_or(|at| now < at || now - at >= HOURS_EVERY_SECS);
        let audience_due = teams_replies
            && self
                .audience_read
                .is_none_or(|(at, _)| now < at || now - at >= away::READ_EVERY_SECS);
        if hours_due || audience_due {
            queue.push(Page::Mailbox);
        }
        queue.push(Page::Chats(CHATS.to_owned()));
        let mut candidates: BTreeMap<String, Candidate> = BTreeMap::new();
        let mut polled = Polled::default();
        let mut seen = HashSet::new();
        let mut fetches = 0;
        while !queue.is_empty() && fetches < MAX_PAGES {
            fetches += 1;
            let pages = std::mem::take(&mut queue);
            let urls: Vec<&str> = pages.iter().map(Page::url).collect();
            let context = CallContext::local(Purpose::StandIn);
            let result = client
                .fetch_in(&context, &urls)
                .await
                .map_err(|e| Skip::of(&e))?;
            let (answer, _) = result.answer_with_status();
            let entities = entities(&answer, &urls).ok_or(Failure::Unreadable)?;
            for (page, entity) in pages.iter().zip(entities) {
                let status = number(entity.get("statusCode")).ok_or(Failure::Unreadable)?;
                let failed = Failure::Status(u16::try_from(status).unwrap_or(u16::MAX));
                match status {
                    429 => return Err(Failure::Throttled.into()),
                    500.. => return Err(failed.into()),
                    _ => {}
                }
                let ok = status == 200;
                let data = entity.get("data").unwrap_or(&Value::Null);
                match page {
                    Page::Me => {
                        if !ok {
                            return Err(failed.into());
                        }
                        let id = str_of(data, "id").filter(|id| !id.is_empty());
                        self.owner = Some(id.ok_or(Failure::Unreadable)?.to_owned());
                    }
                    Page::Mailbox => {
                        if hours_due {
                            self.hours_read = Some(now);
                            self.hours = if ok { Hours::of(data) } else { None };
                        }
                        let all = ok
                            && data
                                .pointer("/automaticRepliesSetting/externalAudience")
                                .and_then(Value::as_str)
                                == Some("all");
                        self.audience_read = Some((now, all));
                    }
                    Page::Chats(url) => {
                        if !ok {
                            return Err(failed.into());
                        }
                        for chat in values(data)? {
                            let Some((id, candidate)) = self.candidate(chat) else {
                                continue;
                            };
                            if candidates.contains_key(&id) {
                                continue;
                            }
                            // The owner has read up to its last message: nothing to fetch.
                            if candidate.read.is_none_or(|read| read < candidate.preview) {
                                let url = messages(&id);
                                queue.push(Page::Messages {
                                    chat: id.clone(),
                                    url,
                                });
                            }
                            candidates.insert(id, candidate);
                        }
                        if let Some(next) = next_link(data, url) {
                            queue.push(Page::Chats(next));
                        }
                    }
                    Page::Messages { chat, url } => {
                        let Some(candidate) = candidates.get_mut(chat) else {
                            continue;
                        };
                        candidate.pages += 1;
                        if !ok {
                            polled.unreadable += 1;
                            continue;
                        }
                        let owner = self.owner.as_deref().ok_or(Failure::Unreadable)?;
                        let mut reached = false;
                        for message in values(data)? {
                            let Some(at) = time_of(message.get("createdDateTime")) else {
                                continue;
                            };
                            if at <= candidate.checkpoint {
                                reached = true;
                                continue;
                            }
                            candidate.newest = candidate.newest.max(at);
                            let Some(asked) = question(message, chat, candidate.kind, owner, at)
                            else {
                                continue;
                            };
                            if seen.insert(asked.id.clone()) {
                                let read = candidate.read.is_some_and(|read| at <= read);
                                polled.read += usize::from(read);
                                polled.questions.push(Asked { read, ..asked });
                            }
                        }
                        let next = if reached { None } else { next_link(data, url) };
                        if let Some(next) = next {
                            queue.push(Page::Messages {
                                chat: chat.clone(),
                                url: next,
                            });
                        }
                    }
                }
            }
        }
        // What is left after the last page a poll reads.
        let mut waiting = HashSet::new();
        for page in &queue {
            match page {
                Page::Messages { chat, .. } => match candidates.get(chat) {
                    Some(candidate) if candidate.pages == 0 => {
                        waiting.insert(chat.clone());
                    }
                    _ => polled.cut += 1,
                },
                Page::Chats(_) => polled.more_chats = true,
                Page::Me | Page::Mailbox => {}
            }
        }
        polled.waiting = waiting.len();
        for (id, candidate) in candidates {
            if !waiting.contains(&id) {
                let at = candidate.preview.max(candidate.newest);
                self.checkpoints.chats.insert(id, at);
            }
        }
        polled.channels = standin.channels.iter().any(channels::Channel::resolved);
        let since = self.checkpoints.since.unwrap_or_default();
        let owner = self.owner.clone().unwrap_or_default();
        let checkpoints = &mut self.checkpoints.channels;
        let mut found =
            channels::read(client, &standin.channels, checkpoints, since, &owner).await?;
        polled.questions.append(&mut found.questions);
        polled.in_channels = found;
        polled.questions.sort_by_key(|asked| asked.at);
        Ok(polled)
    }

    /// The chat `chat` of the chat list, if its preview is newer than its checkpoint.
    fn candidate(&self, chat: &Value) -> Option<(String, Candidate)> {
        let id = chat.get("id")?.as_str()?;
        check_chat_id(id).ok()?;
        let preview = time_of(chat.pointer("/lastMessagePreview/createdDateTime"))?;
        let checkpoint = self.checkpoints.of(id);
        if preview <= checkpoint {
            return None;
        }
        let candidate = Candidate {
            kind: ChatKind::of(chat.get("chatType").and_then(Value::as_str)),
            preview,
            read: time_of(chat.pointer("/viewpoint/lastMessageReadDateTime")),
            checkpoint,
            newest: checkpoint,
            pages: 0,
        };
        Some((id.to_owned(), candidate))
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
pub(super) fn time_of(value: Option<&Value>) -> Option<i64> {
    let text = value?.as_str()?.trim();
    Some(DateTime::parse_from_rfc3339(text).ok()?.timestamp_millis())
}

/// The items of a Microsoft Graph collection.
pub(super) fn values(data: &Value) -> Result<&Vec<Value>, Failure> {
    data.get("value")
        .and_then(Value::as_array)
        .ok_or(Failure::Unreadable)
}

/// The entity `fetch` gave for each of `urls`: by its `entityUrl` when it names one, else in
/// the order asked.
pub(super) fn entities<'a>(answer: &'a Value, urls: &[&str]) -> Option<Vec<&'a Value>> {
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
pub(super) fn str_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str).map(str::trim)
}

/// The `@odata.nextLink` of `data` as a path to fetch, if it is Microsoft Graph's and names
/// the same collection as `requested`.
pub(super) fn next_link(data: &Value, requested: &str) -> Option<String> {
    graph_link(data, "@odata.nextLink", requested)
}

/// The link at `key` of `data` (such as `@odata.nextLink` or `@odata.deltaLink`) as a path,
/// if it is Microsoft Graph's and names the same collection as `requested`.
pub(super) fn graph_link(data: &Value, key: &str, requested: &str) -> Option<String> {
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

/// The message `message`, sent at `at` in the chat `chat` of kind `kind`, as a question to
/// the owner, whose user ID is `owner`, if it is one: a message (not a system event), not
/// deleted, from a user other than the owner (not a bot), @mentioning the owner unless the
/// chat is 1:1, and not another stand-in's reply.
pub(super) fn question(
    message: &Value,
    chat: &str,
    kind: ChatKind,
    owner: &str,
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
    if sender.eq_ignore_ascii_case(owner) {
        return None;
    }
    if kind != ChatKind::OneOnOne && !mentions_owner(message, owner) {
        return None;
    }
    let body = message.get("body")?;
    let content = body.get("content")?.as_str()?;
    let html = str_of(body, "contentType").is_some_and(|t| t.eq_ignore_ascii_case("html"));
    let plain = if html {
        html_text(content)
    } else {
        content.to_owned()
    };
    let plain = plain.trim();
    if plain.is_empty() || stand_in_label(plain).is_some() {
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
        text: plain.to_owned(),
        read: false,
    })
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

/// "1 *one*" or "*n* *many*".
fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// What each line about a poll ends with, as `standin` says: whether it posts its replies.
fn mode(standin: &StandIn) -> &'static str {
    if standin.teams_replies {
        POSTS
    } else {
        DRY_RUN
    }
}

/// What the watcher logs about a poll, if there is anything to say, ending with `mode`:
/// counts only, never a message.
fn report(polled: &Polled, mode: &str) -> Option<String> {
    let mut parts = Vec::new();
    if polled.read > 0 {
        parts.push(format!(
            "skipped {} you have read",
            count(polled.read, "question", "questions")
        ));
    }
    if polled.unreadable > 0 {
        parts.push(format!(
            "Work IQ didn't give the messages of {}",
            count(polled.unreadable, "chat", "chats")
        ));
    }
    if polled.cut > 0 {
        parts.push(format!(
            "read the most pages a poll reads ({MAX_PAGES}), so older new messages in {} were \
             skipped",
            count(polled.cut, "chat", "chats")
        ));
    }
    if polled.waiting > 0 {
        parts.push(format!(
            "{} with new messages wait for the next poll",
            count(polled.waiting, "chat", "chats")
        ));
    }
    if polled.more_chats {
        parts.push(format!(
            "your chat list has more than {MAX_PAGES} pages; the rest isn't read"
        ));
    }
    let channels = &polled.in_channels;
    if channels.unreadable > 0 {
        parts.push(format!(
            "Work IQ didn't give all the messages of {}; they are read again at the next poll",
            count(channels.unreadable, "watched channel", "watched channels")
        ));
    }
    if channels.cut > 0 {
        parts.push(format!(
            "read the most pages a poll reads ({MAX_PAGES}), so replies in {} were skipped",
            count(channels.cut, "watched channel", "watched channels")
        ));
    }
    if channels.waiting > 0 {
        parts.push(format!(
            "{} with more changes wait for the next poll",
            count(channels.waiting, "watched channel", "watched channels")
        ));
    }
    if polled.questions.is_empty() && parts.is_empty() {
        return None;
    }
    let found = match polled.questions.len() - polled.read {
        0 => "found no new questions".to_owned(),
        n => format!("found {}", count(n, "new question", "new questions")),
    };
    let place = if polled.channels {
        "your Teams chats and watched channels"
    } else {
        "your Teams chats"
    };
    parts.insert(0, format!("{found} to you in {place}"));
    Some(format!("stand-in: {} {mode}", parts.join("; ")))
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
mod tests {
    use std::collections::{HashMap, VecDeque};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

    use chrono::FixedOffset;
    use serde_json::json;

    use super::*;
    use crate::factory::release::tests::Fixture;
    use crate::llm::{LlmTask, Provider, Ran, TaskContext};
    use crate::standin::answers::{self, Answer};
    use crate::standin::{Topic, TopicMode};
    use crate::workiq::audit::{Audit, DEFAULT_STANDIN_CALLS_PER_DAY};
    use crate::workiq::changes::ACTION_TOOL as ACTION;
    use crate::workiq::client::{
        FixedToken, Incoming, Outgoing, RequestIds, Sleeper, Transport, WorkIqErrorKind,
    };

    /// Text no file or log may keep: the other messages, previews, chat names, the automatic
    /// replies and the owner's profile.
    const PRIVATE: &str = "PRIVATE-TEXT";
    /// The questions' texts, which are handed on, and kept only in the stand-in's log.
    const QUESTION: &str = "QUESTION-TEXT";
    const OWNER: &str = "a11ce000-0000-4000-8000-00000000a11c";
    const ADELE: &str = "ade1e000-0000-4000-8000-00000000ade1";
    const MEGAN: &str = "3e6a0000-0000-4000-8000-000000003e6a";
    const BOB: &str = "b0b00000-0000-4000-8000-00000000b0b0";
    const TENANT: &str = "c0de0000-0000-4000-8000-00000000c0de";
    const ONE: &str = "19:adele_alice@unq.gbl.spaces";
    const GROUP: &str = "19:release@thread.v2";
    const MEETING: &str = "19:meeting_standup@thread.v2";
    const QUIET: &str = "19:quiet@thread.v2";
    const SEEN: &str = "19:megan_alice@unq.gbl.spaces";

    /// "2026-12-15 09:00" or "2026-12-15 09:00:59", in UTC, in seconds since the Unix epoch.
    fn utc(time: &str) -> i64 {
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
    fn ms(time: &str) -> i64 {
        utc(time) * 1000
    }

    /// [`utc`] as Microsoft Graph gives times.
    fn iso(time: &str) -> String {
        let time = DateTime::from_timestamp(utc(time), 0).unwrap();
        time.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
    }

    /// The owner's time zone in these tests: UTC+1.
    fn plus_one() -> FixedOffset {
        FixedOffset::east_opt(3_600).unwrap()
    }

    fn ok(data: Value) -> Value {
        json!({ "statusCode": 200, "data": data })
    }

    /// A page of a Microsoft Graph collection, with a link to the next one if `next`.
    fn list(items: Vec<Value>, next: Option<&str>) -> Value {
        let mut data = json!({ "value": items });
        if let Some(next) = next {
            data["@odata.nextLink"] = json!(next);
        }
        ok(data)
    }

    fn user(id: &str, name: &str) -> Value {
        json!({ "application": null, "device": null, "user": {
            "id": id,
            "displayName": name,
            "userIdentityType": "aadUser",
            "tenantId": TENANT,
        }})
    }

    fn adele() -> Value {
        user(ADELE, "Adele Vance")
    }

    fn megan() -> Value {
        user(MEGAN, "Megan Bowen")
    }

    /// A chat of the chat list, with its last message's preview at `preview`, read by the
    /// owner until `read`.
    fn chat(id: &str, kind: &str, preview: &str, read: Option<&str>) -> Value {
        json!({
            "id": id,
            "topic": format!("{PRIVATE} chat name"),
            "chatType": kind,
            "viewpoint": { "isHidden": false, "lastMessageReadDateTime": read.map(iso) },
            "lastMessagePreview": {
                "id": "preview",
                "createdDateTime": iso(preview),
                "messageType": "message",
                "body": { "contentType": "text", "content": format!("{PRIVATE} preview") },
                "from": adele(),
            },
        })
    }

    /// A message from `from` at `at`, in HTML, @mentioning `mentions`.
    fn message(id: &str, from: Value, at: &str, html: &str, mentions: &[&str]) -> Value {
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
    fn next_page(chat: &str, page: usize) -> String {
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
    struct FakeWorkIq {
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

    struct NoWait;

    #[async_trait::async_trait]
    impl Sleeper for NoWait {
        async fn sleep(&self, _: Duration) {}
    }

    struct FakeClock(AtomicI64);

    impl Clock for FakeClock {
        fn now(&self) -> DateTime<Local> {
            let now = self.0.load(Ordering::SeqCst);
            DateTime::from_timestamp(now, 0)
                .unwrap()
                .with_timezone(&Local)
        }
    }

    /// Alice's model: it routes every question to the topic payments-release and answers it
    /// from that topic, with a source, counting the times it is asked.
    #[derive(Default)]
    struct Model(AtomicUsize);

    #[async_trait::async_trait]
    impl Executor for Model {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, task: &LlmTask, _: &TaskContext) -> Result<Ran> {
            self.0.fetch_add(1, Ordering::SeqCst);
            let output = if task.prompt.contains("You route a question") {
                json!({ "topic": "payments-release" })
            } else {
                json!({
                    "answer": "The payments release ships on 4 June.",
                    "sources": [{ "title": "What the team knows", "section": "payments-release" }],
                    "covered": true,
                })
            };
            Ok(Ran::new(format!("```json\n{output}\n```"), None))
        }
    }

    /// The agent's [`Decider`], recording the questions each poll hands it, and failing
    /// after deciding on the first `fails_after` of them, while that is set. With `back`, the
    /// owner comes back while the stand-in decides.
    struct Recorder {
        decider: Decider,
        found: Mutex<Vec<Vec<Asked>>>,
        fails_after: Mutex<Option<usize>>,
        back: Mutex<bool>,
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
    struct Alice<Tz: TimeZone> {
        _root: tempfile::TempDir,
        profile: Profile,
        work_iq: Arc<FakeWorkIq>,
        clock: Arc<FakeClock>,
        tz: Tz,
        budget: u32,
        lines: Arc<Mutex<Vec<String>>>,
        decisions: Arc<Mutex<Vec<String>>>,
        model: Arc<Model>,
        recorder: Arc<Recorder>,
        watcher: Watcher<Tz>,
        /// Her stand-in agent, once she has one.
        agent: Option<Fixture>,
    }

    impl Alice<FixedOffset> {
        fn new() -> Self {
            Self::with(plus_one(), DEFAULT_STANDIN_CALLS_PER_DAY)
        }
    }

    impl<Tz: TimeZone> Alice<Tz> {
        /// Alice in the time zone `tz`, with a stand-in budget of `budget` calls a day.
        fn with(tz: Tz, budget: u32) -> Self {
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
            let work_iq = Arc::new(FakeWorkIq {
                pages: Mutex::new(HashMap::new()),
                error: Mutex::new(None),
                batches: Mutex::new(Vec::new()),
                functions: Mutex::new(Vec::new()),
                posts: Mutex::new(Vec::new()),
                post_answers: Mutex::new(VecDeque::new()),
            });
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
        fn restart(&mut self) {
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

        fn set(&self, enabled: bool, away: Away) {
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

        fn serve(&self, url: &str, entity: Value) {
            let mut pages = self.work_iq.pages.lock().unwrap();
            pages.insert(url.to_owned(), entity);
        }

        fn external_audience(&self, audience: Option<&str>) {
            let mut settings = served(away::MAILBOX_SETTINGS).unwrap();
            if let Some(audience) = audience {
                settings["data"]["automaticRepliesSetting"]["externalAudience"] = json!(audience);
            }
            self.serve(away::MAILBOX_SETTINGS, settings);
        }

        /// Gives Alice a stand-in agent, released after passing the stand-in's evals, and
        /// turns her Teams replies on (`on`) or leaves them off.
        fn with_agent(&mut self, on: bool) {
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

        fn change(&self, change: impl FnOnce(&mut StandIn) -> Result<()>) -> StandIn {
            StandIn::update(&self.profile.standin_path(), change).unwrap()
        }

        /// What each `do_action` call so far was given.
        fn posts(&self) -> Vec<Value> {
            self.work_iq.posts.lock().unwrap().clone()
        }

        /// Work IQ answers the next `do_action` call with `answer`.
        fn answers_post(&self, answer: Result<Value, WorkIqError>) {
            self.work_iq.post_answers.lock().unwrap().push_back(answer);
        }

        fn fails(&self, error: Option<WorkIqError>) {
            *self.work_iq.error.lock().unwrap() = error;
        }

        /// The watcher's tick at `time` (see [`utc`]).
        async fn at(&mut self, time: &str) {
            self.at_unix(utc(time)).await;
        }

        async fn at_unix(&mut self, now: i64) {
            self.clock.0.store(now, Ordering::SeqCst);
            self.watcher.tick().await;
        }

        /// The URLs of each fetch so far.
        fn batches(&self) -> Vec<Vec<String>> {
            self.work_iq.batches.lock().unwrap().clone()
        }

        fn fetches(&self) -> usize {
            self.work_iq.batches.lock().unwrap().len()
        }

        /// The URL of each `call_function` so far.
        fn functions(&self) -> Vec<String> {
            self.work_iq.functions.lock().unwrap().clone()
        }

        /// The lines logged since the last call.
        fn logged(&self) -> Vec<String> {
            std::mem::take(&mut *self.lines.lock().unwrap())
        }

        /// The questions handed on since the last call, a list for each poll.
        fn found(&self) -> Vec<Vec<Asked>> {
            std::mem::take(&mut *self.recorder.found.lock().unwrap())
        }

        /// The lines the decider logged since the last call.
        fn decided(&self) -> Vec<String> {
            std::mem::take(&mut *self.decisions.lock().unwrap())
        }

        /// How many times the model was asked.
        fn asked(&self) -> usize {
            self.model.0.load(Ordering::SeqCst)
        }

        /// The stand-in's log, oldest question first.
        fn entries(&self) -> Vec<Entry> {
            log::entries(&self.profile, 0, u64::MAX, None).unwrap()
        }

        /// What the checkpoint file keeps, if there is one.
        fn kept(&self) -> Option<Value> {
            let text = std::fs::read_to_string(path(&self.profile)).ok()?;
            Some(serde_json::from_str(&text).unwrap())
        }

        fn audit(&self) -> String {
            let audit = self.profile.dir.join(crate::workiq::audit::FILE);
            std::fs::read_to_string(audit).unwrap_or_default()
        }
    }

    /// Alice's chats at 09:02, after she went away at 09:00: a 1:1 chat with Adele, a group
    /// chat, a meeting chat, a chat with nothing new and a 1:1 chat she has read.
    fn busy<Tz: TimeZone>(alice: &Alice<Tz>) {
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
        // It reached the checkpoint: the next page isn't read (it would be a 404).
        alice.serve(&messages(ONE), list(one, Some(&next_page(ONE, 2))));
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
        alice.serve(&messages(GROUP), list(group, None));
        let mut deck = message("meeting-2", megan(), "2026-12-15 09:01:55", "", &[OWNER]);
        deck["body"] = json!({
            "contentType": "text",
            "content": format!(" {QUESTION} Can you share the deck? "),
        });
        let meeting = vec![
            deck,
            message("meeting-1", adele(), "2026-12-15 09:01:15", &private, &[]),
        ];
        alice.serve(&messages(MEETING), list(meeting, None));
    }

    const AWAY: &str = "stand-in: you are away, so the agent polls your Teams chats for \
                        questions to you sent since Tue 2026-12-15 10:00: every 2 minutes in \
                        your working hours and every 15 minutes outside them (a dry run: \
                        nothing is posted)";

    #[tokio::test]
    async fn the_watcher_finds_exactly_the_questions_to_the_owner_and_skips_what_they_read() {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;

        // The owner, her working hours and the chat list in one fetch; then the messages of
        // the chats with new messages she hasn't read, in one batched fetch.
        assert_eq!(
            alice.batches(),
            [
                vec![ME, away::MAILBOX_SETTINGS, CHATS],
                vec![CHATS],
                vec![
                    "/chats/19:adele_alice@unq.gbl.spaces/messages",
                    "/chats/19:release@thread.v2/messages",
                    "/chats/19:meeting_standup@thread.v2/messages",
                ],
            ]
        );
        let found = alice.found();
        assert_eq!(found.len(), 1);
        let ids: Vec<&str> = found[0].iter().map(|asked| asked.id.as_str()).collect();
        assert_eq!(ids, ["one-1", "one-2", "group-1", "meeting-2"]);
        let read: Vec<bool> = found[0].iter().map(|asked| asked.read).collect();
        assert_eq!(read, [true, false, false, false]);
        let sender = Sender {
            id: MEGAN.to_owned(),
            name: Some("Megan Bowen".to_owned()),
            tenant: Some(TENANT.to_owned()),
            identity_type: Some("aadUser".to_owned()),
        };
        assert_eq!(
            found[0][2],
            Asked {
                chat: GROUP.to_owned(),
                thread: None,
                kind: ChatKind::Group,
                id: "group-1".to_owned(),
                at: ms("2026-12-15 09:01:05"),
                sender,
                text: "Hi Alice Smith, QUESTION-TEXT is the build green?".to_owned(),
                read: false,
            }
        );
        let one = &found[0][1];
        assert_eq!((one.chat.as_str(), one.kind), (ONE, ChatKind::OneOnOne));
        assert_eq!(one.sender.id, ADELE);
        assert_eq!(
            one.text,
            "QUESTION-TEXT When does the payments release ship?"
        );
        let deck = &found[0][3];
        assert_eq!(
            (deck.kind, deck.sender.id.as_str()),
            (ChatKind::Meeting, MEGAN)
        );
        assert_eq!(deck.text, "QUESTION-TEXT Can you share the deck?");
        assert_eq!(
            alice.logged(),
            [
                AWAY,
                "stand-in: found 3 new questions to you in your Teams chats; skipped 1 question \
                 you have read (a dry run: nothing is posted)",
            ]
        );
    }

    #[tokio::test]
    async fn it_keeps_only_ids_and_times_and_never_a_message() {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;
        assert_eq!(alice.found().concat().len(), 4);
        let chats = BTreeMap::from([
            (ONE, ms("2026-12-15 09:01:40")),
            (GROUP, ms("2026-12-15 09:01:50")),
            (MEETING, ms("2026-12-15 09:01:55")),
            (SEEN, ms("2026-12-15 09:01")),
        ]);
        let since = ms("2026-12-15 09:00");
        assert_eq!(
            alice.kept(),
            Some(json!({ "since": since, "chats": chats }))
        );

        // Nothing new: only the chat list is read, and nothing is found again.
        alice.at("2026-12-15 09:04").await;
        assert_eq!(alice.batches().last().unwrap(), &[CHATS]);
        assert!(alice.found().is_empty());

        // A new message is found once.
        let read = Some("2026-12-15 09:00:30");
        let one = chat(ONE, "oneOnOne", "2026-12-15 09:05", read);
        alice.serve(CHATS, list(vec![one], None));
        let again = format!("<p>{QUESTION} Any news?</p>");
        let ask = format!("<p>{QUESTION} When does the payments release ship?</p>");
        let messages_now = vec![
            message("one-7", adele(), "2026-12-15 09:05", &again, &[]),
            message("one-2", adele(), "2026-12-15 09:01", &ask, &[]),
        ];
        alice.serve(&messages(ONE), list(messages_now, None));
        alice.at("2026-12-15 09:06").await;
        let found = alice.found().concat();
        let ids: Vec<&str> = found.iter().map(|asked| asked.id.as_str()).collect();
        assert_eq!(ids, ["one-7"]);
        alice.at("2026-12-15 09:08").await;
        assert!(alice.found().is_empty());
        let chats = BTreeMap::from([
            (ONE, ms("2026-12-15 09:05")),
            (GROUP, ms("2026-12-15 09:01:50")),
            (MEETING, ms("2026-12-15 09:01:55")),
            (SEEN, ms("2026-12-15 09:01")),
        ]);
        assert_eq!(
            alice.kept(),
            Some(json!({ "since": since, "chats": chats }))
        );

        let kept = std::fs::read_to_string(path(&alice.profile)).unwrap();
        let logged = alice.logged().join("\n");
        assert!(logged.contains("found 1 new question to you"), "{logged}");
        let decided = alice.decided().join("\n");
        assert!(decided.contains("decided on a question"), "{decided}");
        let audit = alice.audit();
        assert!(audit.contains("stand-in"), "{audit}");
        let agent_audit = std::fs::read_to_string(alice.profile.audit_path()).unwrap();
        for text in [&kept, &logged, &decided, &audit, &agent_audit] {
            for marker in [
                PRIVATE,
                QUESTION,
                "payments",
                "Adele",
                "Megan",
                "Alice Smith",
            ] {
                assert!(!text.contains(marker), "{marker:?} in {text}");
            }
        }
    }

    #[tokio::test]
    async fn it_polls_every_2_minutes_in_working_hours_and_every_15_outside_only_while_away() {
        let mut alice = Alice::new();
        alice.set(true, Away::Off);
        alice.at("2026-12-15 09:00").await;
        alice.set(false, Away::On);
        alice.at("2026-12-15 09:01").await;
        assert_eq!(alice.fetches(), 0);
        assert_eq!(alice.kept(), None);

        // Tuesday 10:00 in UTC+1, within her working hours (Monday to Friday, 8 to 17).
        alice.set(true, Away::On);
        alice.at("2026-12-15 09:00").await;
        assert_eq!(alice.fetches(), 1);
        alice.at("2026-12-15 09:01:59").await;
        assert_eq!(alice.fetches(), 1);
        alice.at("2026-12-15 09:02").await;
        assert_eq!(alice.fetches(), 2);

        // 17:00 in UTC+1: outside them.
        alice.at("2026-12-15 16:00").await;
        assert_eq!(alice.fetches(), 3);
        alice.at("2026-12-15 16:14:59").await;
        assert_eq!(alice.fetches(), 3);
        alice.at("2026-12-15 16:15").await;
        assert_eq!(alice.fetches(), 4);

        // Saturday, then Monday 08:00 in UTC+1. The working hours are read again each day.
        alice.at("2026-12-19 10:00").await;
        alice.at("2026-12-19 10:14").await;
        assert_eq!(alice.fetches(), 5);
        alice.at("2026-12-19 10:15").await;
        assert_eq!(alice.fetches(), 6);
        alice.at("2026-12-21 07:00").await;
        alice.at("2026-12-21 07:02").await;
        assert_eq!(alice.fetches(), 8);
        let batches = alice.batches();
        assert_eq!(batches[4], [away::MAILBOX_SETTINGS, CHATS]);
        assert_eq!(batches[5], [CHATS]);

        // Back: no more polls.
        alice.set(true, Away::Off);
        alice.at("2026-12-21 07:30").await;
        assert_eq!(alice.fetches(), 8);

        // Recorded in the audit file, on the stand-in's own budget.
        let audit = alice.profile.dir.join(crate::workiq::audit::FILE);
        let entries = crate::workiq::audit::read(&audit).unwrap();
        assert_eq!(entries.len(), 8);
        for entry in &entries {
            let call = (entry.tool.as_str(), entry.purpose.as_str());
            assert_eq!(
                (call, entry.outcome.as_str()),
                (("fetch", "stand-in"), "ok")
            );
        }
        let audit = Audit::for_profile(&alice.profile).with_clock(alice.clock.clone());
        assert_eq!(audit.usage(None).today, 0);
    }

    #[tokio::test]
    async fn it_reads_at_most_5_pages_a_poll() {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        let two = "19:adele_bob@unq.gbl.spaces";
        let rest = "/me/chats?$expand=lastMessagePreview&$skiptoken=2";
        let first = vec![chat(ONE, "oneOnOne", "2026-12-15 09:01:50", None)];
        let next = format!("https://graph.microsoft.com/v1.0{rest}");
        alice.serve(CHATS, list(first, Some(&next)));
        let second = vec![chat(two, "oneOnOne", "2026-12-15 09:01:50", None)];
        alice.serve(rest, list(second, None));
        // Each page of the 1:1 chat with Adele has one new question, and a next page.
        for page in 1..=6 {
            let url = match page {
                1 => messages(ONE),
                _ => format!("/chats/{ONE}/messages?$skiptoken={page}"),
            };
            let at = format!("2026-12-15 09:01:{}", 50 - page);
            let text = format!("<p>{QUESTION} {page}</p>");
            let asked = message(&format!("one-{page}"), adele(), &at, &text, &[]);
            alice.serve(&url, list(vec![asked], Some(&next_page(ONE, page + 1))));
        }
        // A link to another chat's messages isn't followed.
        let text = format!("<p>{QUESTION} two</p>");
        let asked = message("two-1", adele(), "2026-12-15 09:01:40", &text, &[]);
        let elsewhere = next_page("19:other@thread.v2", 2);
        alice.serve(&messages(two), list(vec![asked], Some(&elsewhere)));

        alice.at("2026-12-15 09:02").await;
        let batches = alice.batches();
        assert_eq!(batches.len(), 6);
        assert_eq!(batches[1], [CHATS]);
        assert_eq!(batches[2], [messages(ONE), rest.to_owned()]);
        let page = |n: usize| format!("/chats/{ONE}/messages?$skiptoken={n}");
        assert_eq!(batches[3], [page(2), messages(two)]);
        assert_eq!(batches[4], [page(3)]);
        assert_eq!(batches[5], [page(4)]);
        let found = alice.found().concat();
        let ids: Vec<&str> = found.iter().map(|asked| asked.id.as_str()).collect();
        assert_eq!(ids, ["two-1", "one-4", "one-3", "one-2", "one-1"]);
        assert_eq!(
            alice.logged(),
            [
                AWAY,
                "stand-in: found 5 new questions to you in your Teams chats; read the most \
                 pages a poll reads (5), so older new messages in 1 chat were skipped (a dry \
                 run: nothing is posted)",
            ]
        );
        let chats = BTreeMap::from([
            (ONE, ms("2026-12-15 09:01:50")),
            (two, ms("2026-12-15 09:01:50")),
        ]);
        let since = ms("2026-12-15 09:00");
        assert_eq!(
            alice.kept(),
            Some(json!({ "since": since, "chats": chats }))
        );
    }

    /// Work IQ throttling calls for 5 minutes, quoting `text`.
    fn throttled(text: &str) -> WorkIqError {
        WorkIqError::new(
            WorkIqErrorKind::Http(429),
            Class::Throttled(Some(Duration::from_secs(300))),
            format!("the server answered 429 Too Many Requests: {text}"),
            RequestIds::default(),
        )
    }

    /// Work IQ refusing the call by policy, quoting `text`.
    fn refused(text: &str) -> WorkIqError {
        WorkIqError::new(
            WorkIqErrorKind::Http(403),
            Class::DeniedByPolicy,
            format!("the server answered 403 Forbidden: {text}"),
            RequestIds::default(),
        )
    }

    #[tokio::test]
    async fn it_backs_off_on_errors_and_http_429_and_logs_the_skipped_poll() {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        assert_eq!(alice.fetches(), 1);

        // HTTP 429 asking for 5 minutes: more than the 4 minutes of backing off.
        alice.fails(Some(throttled(PRIVATE)));
        alice.at("2026-12-15 09:02").await;
        assert_eq!(alice.fetches(), 2);
        alice.at("2026-12-15 09:06").await;
        assert_eq!(alice.fetches(), 2);

        // Refused: 8 minutes.
        alice.fails(Some(refused(PRIVATE)));
        alice.at("2026-12-15 09:07").await;
        assert_eq!(alice.fetches(), 3);
        alice.at("2026-12-15 09:14").await;
        assert_eq!(alice.fetches(), 3);

        // Microsoft Graph's 429 for the chat list: 16 minutes.
        alice.fails(None);
        let slow_down = json!({ "statusCode": 429, "data": { "error": { "message": PRIVATE } } });
        alice.serve(CHATS, slow_down);
        alice.at("2026-12-15 09:15").await;
        assert_eq!(alice.fetches(), 4);
        alice.at("2026-12-15 09:30").await;
        assert_eq!(alice.fetches(), 4);

        // A poll that succeeds goes back to every 2 minutes.
        alice.serve(CHATS, list(Vec::new(), None));
        alice.at("2026-12-15 09:31").await;
        assert_eq!(alice.fetches(), 5);
        alice.at("2026-12-15 09:32:59").await;
        assert_eq!(alice.fetches(), 5);
        alice.at("2026-12-15 09:33").await;
        assert_eq!(alice.fetches(), 6);

        assert_eq!(
            alice.logged(),
            [
                AWAY,
                "stand-in: skipped polling your Teams chats: Work IQ is throttling calls; the \
                 next poll is at Tue 2026-12-15 10:07",
                "stand-in: skipped polling your Teams chats: a policy denies the call; the next \
                 poll is at Tue 2026-12-15 10:15",
                "stand-in: skipped polling your Teams chats: Work IQ is throttling calls; the \
                 next poll is at Tue 2026-12-15 10:31",
            ]
        );
    }

    #[tokio::test]
    async fn polling_pauses_until_midnight_when_its_budget_is_spent() {
        // The audit counts the budget by the machine's day, so this runs in its time zone.
        let local = |time: &str| {
            let time = NaiveDateTime::parse_from_str(time, "%Y-%m-%d %H:%M").unwrap();
            Local
                .from_local_datetime(&time)
                .earliest()
                .unwrap()
                .timestamp()
        };
        let mut alice = Alice::with(Local, 3);
        alice.at_unix(local("2026-12-15 10:00")).await;
        alice.at_unix(local("2026-12-15 10:02")).await;
        alice.at_unix(local("2026-12-15 10:04")).await;
        assert_eq!(alice.fetches(), 3);
        alice.at_unix(local("2026-12-15 10:06")).await;
        alice.at_unix(local("2026-12-15 10:08")).await;
        alice.at_unix(local("2026-12-15 23:59")).await;
        assert_eq!(alice.fetches(), 3);
        let logged = alice.logged();
        assert_eq!(
            logged.last().unwrap(),
            "stand-in: polling your Teams chats pauses until Wed 2026-12-16 00:00: the \
             stand-in's daily Work IQ budget is used up"
        );
        assert_eq!(logged.len(), 2);

        alice.at_unix(local("2026-12-16 00:00")).await;
        assert_eq!(alice.fetches(), 4);
        let audit = alice.profile.dir.join(crate::workiq::audit::FILE);
        let outcomes: Vec<String> = crate::workiq::audit::read(&audit)
            .unwrap()
            .into_iter()
            .map(|entry| entry.outcome)
            .collect();
        assert_eq!(outcomes, ["ok", "ok", "ok", "refused", "ok"]);
    }

    #[tokio::test]
    async fn turning_the_stand_in_off_deletes_its_checkpoints() {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;
        // One initial fetch, then separate fetches for the chat list and new messages.
        assert_eq!(alice.fetches(), 3);
        assert_eq!(alice.found().concat().len(), 4);
        let file = path(&alice.profile);
        assert!(file.exists());

        let standin_path = alice.profile.standin_path();
        let turn = |enabled: bool| {
            StandIn::update(&standin_path, |standin| {
                standin.enabled = enabled;
                Ok(())
            })
            .unwrap();
        };
        turn(false);
        assert!(!file.exists());
        alice.at("2026-12-15 09:04").await;
        assert_eq!(alice.fetches(), 3);
        // Checkpoints left behind while it is off are deleted too.
        let left = Checkpoints {
            since: Some(1),
            chats: BTreeMap::from([(ONE.to_owned(), 2)]),
            ..Checkpoints::default()
        };
        left.save(&file).unwrap();
        alice.at("2026-12-15 09:05").await;
        assert!(!file.exists());
        assert_eq!(alice.fetches(), 3);

        // On again, it starts over from then, so nothing before is found again.
        turn(true);
        alice.at("2026-12-15 09:06").await;
        assert_eq!(alice.fetches(), 4);
        assert!(alice.found().is_empty());
        let since = ms("2026-12-15 09:06");
        assert_eq!(alice.kept(), Some(json!({ "since": since })));

        // Back: they are deleted too.
        StandIn::update(&standin_path, |standin| {
            standin.away = Away::Off;
            Ok(())
        })
        .unwrap();
        alice.at("2026-12-15 09:08").await;
        assert_eq!(alice.kept(), None);
        assert_eq!(alice.fetches(), 4);
        let deleted = "so your Teams chats aren't polled; their checkpoints are deleted";
        assert_eq!(
            alice.logged(),
            [
                AWAY.to_owned(),
                "stand-in: found 3 new questions to you in your Teams chats; skipped 1 question \
                 you have read (a dry run: nothing is posted)"
                    .to_owned(),
                format!("stand-in: the stand-in is off, {deleted}"),
                AWAY.replace("10:00", "10:06"),
                format!("stand-in: you are back, {deleted}"),
            ]
        );
    }

    /// Each question in the stand-in's log `entries`: its ID, the decision, the rule, and
    /// whether it is a reply the dry run didn't post.
    fn decisions(entries: &[Entry]) -> Vec<(&str, Decision, u8, bool)> {
        entries
            .iter()
            .map(|entry| {
                let id = entry.question_id.as_deref().unwrap_or_default();
                let dry_run = entry.posting == Some(Posting::DryRun);
                (id, entry.decision, entry.rule, dry_run)
            })
            .collect()
    }

    fn guest_asks<Tz: TimeZone>(alice: &Alice<Tz>, id: &str, at: &str) {
        let guest_chat = "19:guest_alice@unq.gbl.spaces";
        let guest_chats = vec![chat(guest_chat, "oneOnOne", at, None)];
        alice.serve(CHATS, list(guest_chats, None));
        let mut guest = user("9e570000-0000-4000-8000-000000009e57", "Guest");
        guest["user"]["tenantId"] = json!("f00d0000-0000-4000-8000-00000000f00d");
        let text = format!("<p>{QUESTION} Can you send me the contract?</p>");
        let asked = message(id, guest, at, &text, &[]);
        alice.serve(&messages(guest_chat), list(vec![asked], None));
    }

    #[tokio::test]
    async fn each_question_is_decided_as_a_dry_run_that_would_reply_and_posts_nothing() {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;

        // The question she read is skipped before the rules. The model routes the others to
        // payments-release and answers them: replies the dry run doesn't post.
        let entries = alice.entries();
        assert_eq!(
            decisions(&entries),
            [
                ("one-1", Decision::Skip, 0, false),
                ("one-2", Decision::Answer, 8, true),
                ("group-1", Decision::Answer, 8, true),
                ("meeting-2", Decision::Answer, 8, true),
            ]
        );
        assert_eq!(alice.asked(), 6);
        let read = &entries[0];
        assert_eq!((read.reason.as_str(), read.reply.as_ref()), (READ, None));
        let answered = &entries[1];
        let asker = log::Who {
            id: ADELE.to_owned(),
            name: "Adele Vance".to_owned(),
        };
        assert_eq!((&answered.asker, answered.chat.as_str()), (&asker, ONE));
        assert_eq!(answered.at, utc("2026-12-15 09:01") as u64);
        assert_eq!(
            answered.question,
            "QUESTION-TEXT When does the payments release ship?"
        );
        assert_eq!(answered.topic.as_deref(), Some("payments-release"));
        let reply = answered.reply.as_deref().unwrap();
        assert!(reply.starts_with("Alice Smith's stand-in (AI)"), "{reply}");
        assert!(reply.contains("4 June"), "{reply}");
        let shown = answered.describe();
        assert!(
            shown.contains("posting   dry run: would reply, nothing was posted"),
            "{shown}"
        );

        // A guest from another tenant gets the take-a-message reply from the rules alone.
        guest_asks(&alice, "guest-1", "2026-12-15 09:03");
        alice.at("2026-12-15 09:04").await;
        let entries = alice.entries();
        let taken = ("guest-1", Decision::TakeMessage, 6, true);
        assert_eq!(decisions(&entries)[4], taken);
        assert_eq!(alice.asked(), 6);
        let now = utc("2026-12-15 09:04") as u64;
        let queue = log::queue(&alice.profile, now).unwrap();
        let queued: Vec<&str> = queue.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(queued, [entries[4].id.as_str()]);

        // The agent's log says what was decided, never the question, the asker or why.
        let decided = |n: usize, what: &str| {
            format!(
                "stand-in: decided on a question to you in a Teams chat: {what} (log entry {})",
                entries[n].id
            )
        };
        let would = "dry run: would reply, nothing was posted";
        assert_eq!(
            alice.decided(),
            [
                decided(0, "skip (rule 0); no reply"),
                decided(1, &format!("answer (rule 8); {would}")),
                decided(2, &format!("answer (rule 8); {would}")),
                decided(3, &format!("answer (rule 8); {would}")),
                decided(4, &format!("take-message (rule 6); {would}")),
            ]
        );

        // Nothing is posted: every Work IQ call was a fetch, which only reads.
        let audit = alice.profile.dir.join(crate::workiq::audit::FILE);
        let calls = crate::workiq::audit::read(&audit).unwrap();
        assert!(!calls.is_empty());
        assert!(calls.iter().all(|call| call.tool == "fetch"));
    }

    /// The IDs of the questions in the stand-in's log `entries`.
    fn question_ids(entries: &[Entry]) -> Vec<String> {
        let id = |entry: &Entry| entry.question_id.clone().unwrap_or_default();
        entries.iter().map(id).collect()
    }

    #[tokio::test]
    async fn each_question_is_decided_once_across_polls_and_restarts() {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        busy(&alice);

        // The agent stops after deciding on two questions, before saving the checkpoints.
        *alice.recorder.fails_after.lock().unwrap() = Some(2);
        alice.at("2026-12-15 09:02").await;
        assert_eq!(question_ids(&alice.entries()), ["one-1", "one-2"]);
        assert_eq!(alice.asked(), 2);
        assert_eq!(alice.decided().len(), 2);
        let since = ms("2026-12-15 09:00");
        assert_eq!(alice.kept(), Some(json!({ "since": since })));
        assert_eq!(
            alice.logged().last().unwrap(),
            "stand-in: the agent stopped; the new messages in your Teams chats are read again \
             at the next poll"
        );
        assert_eq!(alice.found().concat().len(), 4);

        // Started again, it reads the same questions, but decides only on the two it hadn't.
        *alice.recorder.fails_after.lock().unwrap() = None;
        alice.restart();
        alice.at("2026-12-15 09:04").await;
        assert_eq!(alice.found().concat().len(), 4);
        let all = ["one-1", "one-2", "group-1", "meeting-2"];
        assert_eq!(question_ids(&alice.entries()), all);
        assert_eq!(alice.asked(), 6);
        assert_eq!(alice.decided().len(), 2);
        assert!(alice.kept().unwrap()["chats"].get(ONE).is_some());

        // Later polls, and another restart, decide on none of them again.
        alice.at("2026-12-15 09:06").await;
        alice.restart();
        alice.at("2026-12-15 09:08").await;
        assert!(alice.found().is_empty());
        assert_eq!(question_ids(&alice.entries()), all);
        assert_eq!(alice.asked(), 6);
        assert!(alice.decided().is_empty());
    }

    /// The posting of each question in the stand-in's log `entries`: its ID and posting.
    fn postings(entries: &[Entry]) -> Vec<(String, Option<Posting>)> {
        let id = |entry: &Entry| entry.question_id.clone().unwrap_or_default();
        entries
            .iter()
            .map(|entry| (id(entry), entry.posting.clone()))
            .collect()
    }

    /// A new question from Adele in the 1:1 chat at `at`, after the busy chats (see [`busy`]).
    fn adele_asks_again<Tz: TimeZone>(alice: &Alice<Tz>, id: &str, at: &str) {
        let chats = vec![chat(ONE, "oneOnOne", at, None)];
        alice.serve(CHATS, list(chats, None));
        let text = format!("<p>{QUESTION} And the release after that?</p>");
        let asked = message(id, adele(), at, &text, &[]);
        alice.serve(&messages(ONE), list(vec![asked], None));
    }

    /// The Work IQ tools called so far, in the order of the audit file.
    fn tools(alice: &Alice<FixedOffset>) -> Vec<String> {
        let audit = alice.profile.dir.join(crate::workiq::audit::FILE);
        let calls = crate::workiq::audit::read(&audit).unwrap();
        calls.into_iter().map(|call| call.tool).collect()
    }

    #[tokio::test]
    async fn replies_are_posted_quoting_the_question_with_the_label_once_within_the_limits() {
        let mut alice = Alice::new();
        alice.with_agent(true);
        alice.change(|standin| {
            standin.limits.replies_per_asker_per_day = Some(1);
            Ok(())
        });
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;

        // Adele's question and Megan's first get their replies, each posted once in its own
        // chat, quoting the question, labeled, in plain text. Megan's second reaches her
        // daily limit of one reply.
        let posts = alice.posts();
        assert_eq!(posts.len(), 2);
        for (post, (chat, question)) in posts.iter().zip([(ONE, "one-2"), (GROUP, "group-1")]) {
            let url = format!("/chats/{chat}/messages/replyWithQuote");
            assert_eq!(post["actionUrl"], json!(url));
            let body = &post["jsonBody"];
            assert_eq!(body["messageIds"], json!([question]));
            let reply = &body["replyMessage"]["body"];
            assert_eq!(reply["contentType"], "text");
            let text = reply["content"].as_str().unwrap();
            assert!(text.starts_with("Alice Smith's stand-in (AI)"), "{text}");
            assert!(text.contains("4 June"), "{text}");
            assert!(!text.contains(QUESTION), "{text}");
        }
        let entries = alice.entries();
        let posted = |n: usize| Posting::Posted {
            at: utc("2026-12-15 09:02") as u64,
            id: format!("reply-{n}"),
        };
        assert_eq!(
            postings(&entries),
            [
                ("one-1".to_owned(), None),
                ("one-2".to_owned(), Some(posted(1))),
                ("group-1".to_owned(), Some(posted(2))),
                ("meeting-2".to_owned(), None),
            ]
        );
        let content = posts[0]["jsonBody"]["replyMessage"]["body"]["content"].as_str();
        assert_eq!(entries[1].reply.as_deref(), content);
        let limited = &entries[3];
        assert_eq!((limited.decision, limited.rule), (Decision::Skip, 4));
        assert!(
            limited.reason.contains("the daily limit is 1"),
            "{}",
            limited.reason
        );

        // The agent's log says what was decided and posted, never the question or the reply.
        let decided = |n: usize, what: &str| {
            format!(
                "stand-in: decided on a question to you in a Teams chat: {what} (log entry {})",
                entries[n].id
            )
        };
        let at = "2026-12-15 09:02 UTC";
        assert_eq!(
            alice.decided(),
            [
                decided(0, "skip (rule 0); no reply"),
                decided(
                    1,
                    &format!("answer (rule 8); posted {at} (message reply-1)")
                ),
                decided(
                    2,
                    &format!("answer (rule 8); posted {at} (message reply-2)")
                ),
                decided(3, "skip (rule 4); no reply"),
            ]
        );
        let logged = alice.logged();
        assert!(logged[0].ends_with(POSTS), "{}", logged[0]);
        assert!(logged[1].ends_with(POSTS), "{}", logged[1]);

        // After a restart, the limits still count the replies in the log: Adele's chat is in
        // its cooldown, and Megan has had her reply for the day.
        alice.restart();
        adele_asks_again(&alice, "one-7", "2026-12-15 09:05");
        alice.at("2026-12-15 09:06").await;
        let group = vec![chat(GROUP, "group", "2026-12-15 09:30", None)];
        alice.serve(CHATS, list(group, None));
        let text = format!("<p><at id=\"0\">Alice</at> {QUESTION} and the build?</p>");
        let again = message("group-4", megan(), "2026-12-15 09:30", &text, &[OWNER]);
        alice.serve(&messages(GROUP), list(vec![again], None));
        alice.restart();
        alice.at("2026-12-15 09:32").await;
        let entries = alice.entries();
        let later: Vec<(&str, Decision, u8)> = entries[4..]
            .iter()
            .map(|entry| {
                let id = entry.question_id.as_deref().unwrap_or_default();
                (id, entry.decision, entry.rule)
            })
            .collect();
        assert_eq!(
            later,
            [("one-7", Decision::Skip, 4), ("group-4", Decision::Skip, 4)]
        );
        assert!(
            entries[4].reason.contains("cooldown"),
            "{}",
            entries[4].reason
        );
        assert!(
            entries[5].reason.contains("the daily limit is 1"),
            "{}",
            entries[5].reason
        );

        // Nothing is posted again: one reply per question, across polls and restarts.
        alice.at("2026-12-15 09:34").await;
        alice.restart();
        alice.at("2026-12-15 09:36").await;
        assert_eq!(alice.posts().len(), 2);
        assert_eq!(alice.entries().len(), 6);
        let tools = tools(&alice);
        assert_eq!(tools.iter().filter(|tool| *tool == ACTION).count(), 2);

        // The audit file and the agent's log never keep the questions or the replies.
        let audit = alice.audit();
        let lines = [alice.logged(), alice.decided()].concat();
        for text in [QUESTION, "4 June"] {
            assert!(!audit.contains(text), "{audit}");
            assert!(lines.iter().all(|line| !line.contains(text)), "{lines:?}");
        }
    }

    #[tokio::test]
    async fn external_teams_replies_require_outlook_permission_and_a_known_tenant() {
        let start = utc("2026-12-15 09:00");
        let end = utc("2026-12-16 17:00");
        let now = utc("2026-12-15 09:02");
        for (audience, known_tenant, allowed) in [
            (Some("none"), true, false),
            (Some("contactsOnly"), true, false),
            (None, true, false),
            (Some("all"), true, true),
            (Some("all"), false, false),
        ] {
            let mut alice = Alice::new();
            alice.set(true, Away::Auto);
            away::State {
                read: Some(away::LastRead {
                    at: start,
                    replies: Replies::Scheduled { start, end },
                }),
                ..away::State::default()
            }
            .save(&away::path(&alice.profile))
            .unwrap();
            alice.with_agent(true);
            if !known_tenant {
                alice
                    .profile
                    .config
                    .workiq
                    .as_mut()
                    .unwrap()
                    .tenant_id
                    .clear();
                alice.profile.save().unwrap();
            }
            alice.external_audience(audience);
            guest_asks(&alice, "guest-1", "2026-12-15 09:01");
            alice.at_unix(now).await;

            let entries = alice.entries();
            assert_eq!(
                decisions(&entries),
                [("guest-1", Decision::TakeMessage, 6, false)]
            );
            assert_eq!(alice.asked(), 0);
            let entry = &entries[0];
            let reply = entry.reply.as_deref().unwrap();
            assert!(reply.contains("out until Dec 16"), "{reply}");
            let posts = alice.posts();
            assert_eq!(
                posts.len(),
                usize::from(allowed),
                "{audience:?}, {known_tenant}"
            );
            if allowed {
                assert!(matches!(entry.posting, Some(Posting::Posted { .. })));
                let content = &posts[0]["jsonBody"]["replyMessage"]["body"]["content"];
                assert_eq!(content.as_str(), Some(reply));
            } else {
                let Some(Posting::Failed { error, .. }) = &entry.posting else {
                    panic!("expected a held reply, got {:?}", entry.posting);
                };
                let reason = if known_tenant {
                    "Outlook automatic replies"
                } else {
                    "Teams organization isn't known"
                };
                assert!(
                    error.starts_with("not posted: ") && error.contains(reason),
                    "{error}"
                );
                let queue = log::queue(&alice.profile, now as u64).unwrap();
                assert_eq!(question_ids(&queue), ["guest-1"]);
            }
        }
    }

    #[tokio::test]
    async fn external_teams_replies_use_the_refreshed_outlook_setting() {
        let mut alice = Alice::new();
        alice.with_agent(true);
        alice.external_audience(Some("none"));
        alice.at("2026-12-15 09:00").await;

        for (audience, id, sent, polled, posts) in [
            ("none", "guest-1", "09:01", "09:02", 0),
            ("all", "guest-2", "09:14", "09:15", 1),
            ("none", "guest-3", "09:29", "09:30", 1),
        ] {
            alice.external_audience(Some(audience));
            guest_asks(&alice, id, &format!("2026-12-15 {sent}"));
            alice.at(&format!("2026-12-15 {polled}")).await;
            assert_eq!(alice.posts().len(), posts, "{id}, {audience}");
        }
        let entries = alice.entries();
        assert_eq!(question_ids(&entries), ["guest-1", "guest-2", "guest-3"]);
        assert!(matches!(entries[0].posting, Some(Posting::Failed { .. })));
        assert!(matches!(entries[1].posting, Some(Posting::Posted { .. })));
        assert!(matches!(entries[2].posting, Some(Posting::Failed { .. })));
    }

    #[tokio::test]
    async fn nothing_is_posted_while_replies_are_off_or_once_the_owner_is_back() {
        let mut alice = Alice::new();
        // With an agent release that could post, but Teams replies off: a dry run.
        alice.with_agent(false);
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;
        assert!(alice.posts().is_empty());
        let entries = alice.entries();
        let dry_runs = entries
            .iter()
            .filter(|e| e.posting == Some(Posting::DryRun));
        assert_eq!(dry_runs.count(), 3);
        assert!(alice.logged().iter().all(|line| line.ends_with(DRY_RUN)));

        // On, but the owner comes back while the stand-in decides: the reply isn't posted,
        // and waits in the queue.
        alice.change(|standin| standin.set_teams_replies(&alice.profile, true));
        *alice.recorder.back.lock().unwrap() = true;
        adele_asks_again(&alice, "one-7", "2026-12-15 09:20");
        alice.at("2026-12-15 09:21").await;
        assert!(alice.posts().is_empty());
        let entries = alice.entries();
        let held = &entries[4];
        assert_eq!(held.question_id.as_deref(), Some("one-7"));
        assert_eq!(held.decision, Decision::Answer);
        assert!(held.reply.is_some());
        let at = utc("2026-12-15 09:21") as u64;
        let not_posted = Posting::Failed {
            at,
            error: "not posted: you were back before the reply was posted".to_owned(),
        };
        assert_eq!(held.posting, Some(not_posted));
        let queue = log::queue(&alice.profile, at).unwrap();
        let queued: Vec<&str> = queue.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(queued, [held.id.as_str()]);
        let decided = alice.decided();
        assert!(
            decided.last().unwrap().ends_with(&format!(
                "answer (rule 8); failed 2026-12-15 09:21 UTC: not posted: you were back before \
                 the reply was posted; it waits in your queue (log entry {})",
                held.id
            )),
            "{decided:?}"
        );

        // Back, the watcher polls nothing more, and nothing is ever posted.
        *alice.recorder.back.lock().unwrap() = false;
        let fetches = alice.fetches();
        alice.at("2026-12-15 09:30").await;
        assert_eq!(alice.fetches(), fetches);
        assert!(alice.posts().is_empty());
        assert!(tools(&alice).iter().all(|tool| tool == "fetch"));
    }

    #[tokio::test]
    async fn a_failed_post_is_logged_and_queued_and_never_retried() {
        let mut alice = Alice::new();
        alice.with_agent(true);
        let failed = json!({ "results": [
            { "statusCode": 500, "data": { "error": { "message": PRIVATE } } },
        ]});
        alice.answers_post(Ok(failed));
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;

        // Adele's reply fails; the others are posted.
        assert_eq!(alice.posts().len(), 3);
        let entries = alice.entries();
        let at = utc("2026-12-15 09:02") as u64;
        let error = "Work IQ answered 500, so the reply may or may not have been posted; it \
                     isn't retried";
        let failure = Posting::Failed {
            at,
            error: error.to_owned(),
        };
        assert_eq!(entries[1].posting, Some(failure));
        assert!(matches!(entries[2].posting, Some(Posting::Posted { .. })));
        assert!(matches!(entries[3].posting, Some(Posting::Posted { .. })));
        let decided = alice.decided();
        let expected = format!(
            "stand-in: decided on a question to you in a Teams chat: answer (rule 8); failed \
             2026-12-15 09:02 UTC: {error}; it waits in your queue (log entry {})",
            entries[1].id
        );
        assert_eq!(decided[1], expected);
        assert!(decided.iter().all(|line| !line.contains(PRIVATE)));
        assert!(
            !std::fs::read_to_string(alice.profile.standin_log_path())
                .unwrap()
                .contains(PRIVATE)
        );

        // It waits in the queue until Alice marks it done.
        let queue = log::queue(&alice.profile, at).unwrap();
        let queued: Vec<&str> = queue.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(queued, [entries[1].id.as_str()]);

        // It is never retried, across polls and restarts; Teams replies stay on.
        alice.at("2026-12-15 09:04").await;
        alice.restart();
        alice.at("2026-12-15 09:06").await;
        assert_eq!(alice.posts().len(), 3);
        assert!(alice.decided().is_empty());
        assert!(
            StandIn::load(&alice.profile.standin_path())
                .unwrap()
                .teams_replies
        );

        log::mark_done(&alice.profile, &entries[1].id, at + 60).unwrap();
        assert!(log::queue(&alice.profile, at + 60).unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_refused_post_turns_teams_replies_off_and_show_says_what_to_allow() {
        let mut alice = Alice::new();
        alice.with_agent(true);
        alice.answers_post(Err(refused(PRIVATE)));
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;

        // The first reply is refused: replies are off, and the others are a dry run.
        assert_eq!(alice.posts().len(), 1);
        let entries = alice.entries();
        let at = utc("2026-12-15 09:02");
        let refusal = Posting::Failed {
            at: at as u64,
            error: "a policy denies the call; it isn't retried".to_owned(),
        };
        assert_eq!(entries[1].posting, Some(refusal));
        assert_eq!(entries[2].posting, Some(Posting::DryRun));
        assert_eq!(entries[3].posting, Some(Posting::DryRun));
        let standin = StandIn::load(&alice.profile.standin_path()).unwrap();
        assert!(!standin.teams_replies);
        assert_eq!(standin.teams_replies_refused, Some(at));
        let shown = standin.describe_teams_replies(&alice.profile);
        assert!(shown.contains("refused a reply"), "{shown}");
        assert!(shown.contains("(HTTP 403)"), "{shown}");
        assert!(shown.contains("do_action and create_entity"), "{shown}");
        assert!(
            shown.ends_with("proofkin standin teams replies on --profile alice"),
            "{shown}"
        );
        let shown = standin.describe(&alice.profile);
        let row = format!(
            "\n  {:<11} off: the tenant's Work IQ refused a reply",
            "teams"
        );
        assert!(shown.contains(&row), "{shown}");
        let decided = alice.decided();
        assert!(
            decided[1].starts_with(
                "stand-in: the tenant's Work IQ refused a reply (HTTP 403), so Teams replies \
                 are off"
            ),
            "{decided:?}"
        );
        assert!(decided.iter().all(|line| !line.contains(PRIVATE)));

        // The next poll is a dry run; turning replies on again forgets the refusal.
        adele_asks_again(&alice, "one-7", "2026-12-15 09:20");
        alice.at("2026-12-15 09:21").await;
        assert_eq!(alice.posts().len(), 1);
        assert!(alice.logged().last().unwrap().ends_with(DRY_RUN));
        let standin = alice.change(|standin| standin.set_teams_replies(&alice.profile, true));
        assert_eq!(standin.teams_replies_refused, None);
    }

    /// The watcher records each poll, even one whose decisions fail, with when the next is due
    /// and whether the agent runs as the sign-in service; a poll that comes over 5 minutes late,
    /// after a restart, or a stop then, records when the agent wasn't running, and the agent's
    /// log says nothing of it. Stopping in time records no gap, and the times stay when the
    /// stand-in is turned off. The file keeps only times.
    #[tokio::test]
    async fn it_records_each_poll_and_when_the_agent_was_not_running() {
        let mut alice = Alice::new();
        let read = |alice: &Alice<FixedOffset>| Polls::load(&polls::path(&alice.profile)).unwrap();
        alice.at("2026-12-15 09:00").await;
        alice.at("2026-12-15 09:02").await;
        // Four minutes late: no gap.
        alice.at("2026-12-15 09:08").await;
        let times = read(&alice);
        assert_eq!(times.last, Some(utc("2026-12-15 09:08")));
        assert_eq!(times.due, Some(utc("2026-12-15 09:10")));
        assert!(!times.service);
        assert!(times.gaps.is_empty());
        assert_eq!(alice.logged(), [AWAY]);

        // The machine sleeps; the agent starts again as the sign-in service at 12:00.
        alice.restart();
        alice.watcher.service = true;
        alice.at("2026-12-15 12:00").await;
        let asleep = polls::Gap {
            from: utc("2026-12-15 09:10"),
            to: utc("2026-12-15 12:00"),
        };
        let times = read(&alice);
        assert_eq!(times.last, Some(utc("2026-12-15 12:00")));
        assert!(times.service);
        assert_eq!(times.gaps, [asleep]);
        assert_eq!(alice.logged(), [AWAY]);

        // A poll whose decisions fail is recorded too.
        busy(&alice);
        *alice.recorder.fails_after.lock().unwrap() = Some(0);
        alice.at("2026-12-15 12:02").await;
        assert_eq!(read(&alice).last, Some(utc("2026-12-15 12:02")));
        *alice.recorder.fails_after.lock().unwrap() = None;

        // Back in time: no gap, and nothing is due.
        alice.set(true, Away::Off);
        alice.at("2026-12-15 12:05").await;
        let times = read(&alice);
        assert_eq!(
            (times.last, times.due),
            (Some(utc("2026-12-15 12:02")), None)
        );
        assert_eq!(times.gaps, [asleep]);

        // Away again; the agent stops at 12:30, and starts again after the stand-in was
        // turned off: it wasn't running from when the next poll was due.
        alice.set(true, Away::On);
        alice.at("2026-12-15 12:30").await;
        alice.restart();
        alice.set(false, Away::On);
        alice.at("2026-12-15 15:00").await;
        alice.at("2026-12-15 15:30").await;
        let off = polls::Gap {
            from: utc("2026-12-15 12:32"),
            to: utc("2026-12-15 15:00"),
        };
        let times = read(&alice);
        assert_eq!((times.due, times.gaps), (None, vec![asleep, off]));
        let kept = std::fs::read_to_string(polls::path(&alice.profile)).unwrap();
        let kept: Value = serde_json::from_str(&kept).unwrap();
        let mut fields: Vec<&String> = kept.as_object().unwrap().keys().collect();
        fields.sort();
        assert_eq!(fields, ["gaps", "last", "service"]);
        let logged = alice.logged().join("\n");
        assert!(
            !logged.contains("12:32") && !logged.contains("13:32"),
            "{logged}"
        );
    }

    const TEAM: &str = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
    const RELEASES: &str = "19:releases0a1b2c@thread.tacv2";
    /// A channel of the same team that Alice doesn't watch.
    const RANDOM: &str = "19:random9f8e7d@thread.tacv2";

    /// Alice watches the channel Releases of the team Payments, looked up, and the channel
    /// General of the team Platform, written by hand without its IDs.
    fn watch<Tz: TimeZone>(alice: &Alice<Tz>) {
        alice.change(|standin| {
            standin.channels = vec![
                channels::Channel {
                    team: "Payments".to_owned(),
                    team_id: Some(TEAM.to_owned()),
                    channel: "Releases".to_owned(),
                    channel_id: Some(RELEASES.to_owned()),
                    ..channels::Channel::default()
                },
                channels::Channel {
                    team: "Platform".to_owned(),
                    channel: "General".to_owned(),
                    ..channels::Channel::default()
                },
            ];
            Ok(())
        });
    }

    /// The first delta call on Releases: its changes after `since` (see [`utc`]).
    fn first_delta(since: &str) -> String {
        channels::first_delta(TEAM, RELEASES, ms(since))
    }

    /// Microsoft Graph's delta link `token` on the channel `channel`, as Graph gives it.
    fn delta_link(channel: &str, token: &str) -> String {
        format!(
            "https://graph.microsoft.com/v1.0/teams/{TEAM}/channels/{channel}/messages/delta?\
             $deltatoken={token}"
        )
    }

    /// The delta link `token` on Releases, as Proofkin calls and keeps it.
    fn delta_path(token: &str) -> String {
        format!("{}?$deltatoken={token}", channels::delta(TEAM, RELEASES))
    }

    /// A page of changes to Releases, ending with the delta link `token`.
    fn changes(items: Vec<Value>, token: &str) -> Value {
        ok(json!({ "value": items, "@odata.deltaLink": delta_link(RELEASES, token) }))
    }

    /// The replies to the message `root` of Releases.
    fn thread(root: &str) -> String {
        channels::replies(TEAM, RELEASES, root)
    }

    /// A thread's first message from `from`, sent at `at` and last changed at `changed`, in
    /// HTML, @mentioning `mentions`.
    fn root(
        id: &str,
        from: Value,
        at: &str,
        changed: &str,
        html: &str,
        mentions: &[&str],
    ) -> Value {
        let mut root = message(id, from, at, html, mentions);
        root["lastModifiedDateTime"] = json!(iso(changed));
        root
    }

    /// The channel checkpoint of Releases kept: the link and the time.
    fn channel_kept<Tz: TimeZone>(alice: &Alice<Tz>) -> Value {
        alice.kept().unwrap()["channels"][RELEASES].clone()
    }

    #[tokio::test]
    async fn mentions_in_a_watched_channel_are_answered_in_their_threads_once() {
        let mut alice = Alice::new();
        alice.with_agent(true);
        watch(&alice);
        alice.serve(&first_delta("2026-12-15 09:00"), changes(Vec::new(), "t1"));
        alice.at("2026-12-15 09:00").await;

        // The first call reads the changes since she went away, and keeps the delta link.
        assert_eq!(alice.functions(), [first_delta("2026-12-15 09:00")]);
        let since = ms("2026-12-15 09:00");
        assert_eq!(
            channel_kept(&alice),
            json!({ "link": delta_path("t1"), "at": since })
        );
        assert_eq!(
            alice.logged(),
            [
                "stand-in: you are away, so the agent polls your Teams chats and the watched \
                 channel for questions to you sent since Tue 2026-12-15 10:00: every 2 minutes \
                 in your working hours and every 15 minutes outside them (Teams replies are on: \
                 it posts its replies)"
            ]
        );

        // Megan @mentions Alice in a new thread; Adele in a reply to an older one.
        let private = format!("<p>{PRIVATE}</p>");
        let ask = format!("<p><at id=\"0\">Alice Smith</at> {QUESTION} Is it on track?</p>");
        let again = format!("<p><at id=\"0\">Alice</at> {QUESTION} And the rollback plan?</p>");
        let roots = vec![
            root(
                "1001",
                megan(),
                "2026-12-15 09:01",
                "2026-12-15 09:01",
                &ask,
                &[OWNER],
            ),
            root(
                "1002",
                adele(),
                "2026-12-15 08:30",
                "2026-12-15 09:01:30",
                &private,
                &[OWNER],
            ),
            root(
                "1003",
                adele(),
                "2026-12-15 09:01:10",
                "2026-12-15 09:01:10",
                &private,
                &[],
            ),
        ];
        alice.serve(&delta_path("t1"), changes(roots, "t2"));
        alice.serve(&thread("1001"), list(Vec::new(), None));
        alice.serve(&thread("1003"), list(Vec::new(), None));
        let replies = |newest: Vec<Value>| {
            let older = vec![
                message("2002", megan(), "2026-12-15 09:01:30", &private, &[]),
                message("2001", adele(), "2026-12-15 09:01:20", &again, &[OWNER]),
                message("2000", adele(), "2026-12-15 08:40", &private, &[OWNER]),
            ];
            list([newest, older].concat(), None)
        };
        alice.serve(&thread("1002"), replies(Vec::new()));
        alice.at("2026-12-15 09:02").await;

        // The threads' replies are fetched in one batch, for each thread the delta gave.
        assert_eq!(
            alice.functions(),
            [first_delta("2026-12-15 09:00"), delta_path("t1")]
        );
        let batch = vec![thread("1001"), thread("1002"), thread("1003")];
        assert!(alice.batches().contains(&batch), "{:?}", alice.batches());
        let found = alice.found().concat();
        let questions: Vec<(&str, &str, Option<&str>, ChatKind, bool)> = found
            .iter()
            .map(|asked| {
                let root = asked.thread.as_ref().map(|t| t.root.as_str());
                (
                    asked.id.as_str(),
                    asked.chat.as_str(),
                    root,
                    asked.kind,
                    asked.read,
                )
            })
            .collect();
        assert_eq!(
            questions,
            [
                ("1001", RELEASES, Some("1001"), ChatKind::Channel, false),
                ("2001", RELEASES, Some("1002"), ChatKind::Channel, false),
            ]
        );
        assert!(
            found
                .iter()
                .all(|asked| asked.thread.as_ref().unwrap().team == TEAM)
        );
        assert_eq!(found[0].sender.id, MEGAN);
        assert_eq!(found[0].text, "Alice Smith QUESTION-TEXT Is it on track?");

        // Megan's question gets its reply in its thread, labeled, in plain text. Adele's comes
        // in the channel's cooldown, as in a chat.
        let posts = alice.posts();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0]["parentUrl"], json!(thread("1001")));
        let body = &posts[0]["jsonBody"]["body"];
        assert_eq!(body["contentType"], "text");
        let text = body["content"].as_str().unwrap();
        assert!(text.starts_with("Alice Smith's stand-in (AI)"), "{text}");
        assert!(
            text.contains("4 June") && !text.contains(QUESTION),
            "{text}"
        );
        let entries = alice.entries();
        let posted = |n: usize, at: &str| Posting::Posted {
            at: utc(at) as u64,
            id: format!("reply-{n}"),
        };
        assert_eq!(
            postings(&entries),
            [
                ("1001".to_owned(), Some(posted(1, "2026-12-15 09:02"))),
                ("2001".to_owned(), None),
            ]
        );
        assert_eq!(entries[0].chat, RELEASES);
        assert_eq!((entries[1].decision, entries[1].rule), (Decision::Skip, 4));
        assert!(
            entries[1].reason.contains("cooldown"),
            "{}",
            entries[1].reason
        );
        let decided = |n: usize, what: &str| {
            format!(
                "stand-in: decided on a question to you in a watched Teams channel: {what} (log \
                 entry {})",
                entries[n].id
            )
        };
        assert_eq!(
            alice.decided(),
            [
                decided(
                    0,
                    "answer (rule 8); posted 2026-12-15 09:02 UTC (message reply-1)"
                ),
                decided(1, "skip (rule 4); no reply"),
            ]
        );
        assert_eq!(
            channel_kept(&alice),
            json!({ "link": delta_path("t2"), "at": ms("2026-12-15 09:01:30") })
        );

        // After the cooldown, Adele asks again in the same thread: the reply goes there.
        let roots = vec![root(
            "1002",
            adele(),
            "2026-12-15 08:30",
            "2026-12-15 09:19",
            &private,
            &[OWNER],
        )];
        alice.serve(&delta_path("t2"), changes(roots.clone(), "t3"));
        let newest = message("2003", adele(), "2026-12-15 09:19", &again, &[OWNER]);
        alice.serve(&thread("1002"), replies(vec![newest]));
        alice.at("2026-12-15 09:20").await;
        let ids: Vec<String> = alice.found().concat().into_iter().map(|a| a.id).collect();
        assert_eq!(ids, ["2003"]);
        let posts = alice.posts();
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[1]["parentUrl"], json!(thread("1002")));
        assert_eq!(
            postings(&alice.entries())[2],
            ("2003".to_owned(), Some(posted(2, "2026-12-15 09:20")))
        );

        // The same thread changes again, and the agent restarts: nothing is answered twice.
        alice.serve(&delta_path("t3"), changes(roots.clone(), "t4"));
        alice.restart();
        alice.at("2026-12-15 09:22").await;
        alice.serve(&delta_path("t4"), changes(roots, "t5"));
        alice.restart();
        alice.at("2026-12-15 09:24").await;
        assert_eq!(alice.functions().last(), Some(&delta_path("t4")));
        assert!(alice.found().concat().is_empty());
        assert_eq!(alice.posts().len(), 2);
        assert_eq!(alice.entries().len(), 3);
        let tools = tools(&alice);
        assert_eq!(tools.iter().filter(|t| *t == "create_entity").count(), 2);
        assert!(!tools.iter().any(|t| t == ACTION));

        // Neither the checkpoints, the audit file nor the agent's log keep a message.
        let kept = alice.kept().unwrap().to_string();
        let audit = alice.audit();
        let lines = [alice.logged(), alice.decided()].concat().join("\n");
        for text in [QUESTION, PRIVATE, "4 June"] {
            assert!(!kept.contains(text), "{kept}");
            assert!(!lines.contains(text), "{lines}");
        }
        for text in [QUESTION, "4 June"] {
            assert!(!audit.contains(text), "{audit}");
        }
    }

    /// A guest's question in a watched channel, taken while Alice is away, keeps its thread in
    /// the log; her answer from the queue is posted in that thread with `create_entity`, in
    /// her own words without the stand-in's label, on the profile's budget, once, and never as
    /// a `do_action` to a chat.
    #[tokio::test]
    async fn a_channel_question_taken_while_away_is_answered_from_the_queue_in_its_thread() {
        let mut alice = Alice::new();
        watch(&alice);
        let mut guest = user("9e570000-0000-4000-8000-000000009e57", "Guest");
        guest["user"]["tenantId"] = json!("f00d0000-0000-4000-8000-00000000f00d");
        let ask = format!("<p><at id=\"0\">Alice</at> {QUESTION} Can you send the contract?</p>");
        let asked = root(
            "1001",
            guest,
            "2026-12-15 09:00:30",
            "2026-12-15 09:00:30",
            &ask,
            &[OWNER],
        );
        let delta = ok(json!({ "value": [asked] }));
        alice.serve(&first_delta("2026-12-15 09:00"), delta);
        alice.serve(&thread("1001"), list(Vec::new(), None));
        alice.at("2026-12-15 09:00").await;

        let entries = alice.entries();
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.decision, Decision::TakeMessage, "{:?}", entry.reasons);
        assert_eq!(entry.chat, RELEASES);
        assert_eq!(entry.team_id.as_deref(), Some(TEAM));
        assert_eq!(entry.root_id.as_deref(), Some("1001"));
        assert!(alice.posts().is_empty(), "a dry run posts nothing");
        let now = utc("2026-12-15 09:30") as u64;
        let queue = log::queue(&alice.profile, now).unwrap();
        assert_eq!(queue.len(), 1);
        let shown = log::describe_queue("alice", &queue);
        let goes = format!(
            "  send      posts your answer in their question's thread in the Teams channel \
             {RELEASES} (team {TEAM}, first message 1001)\n"
        );
        assert!(shown.contains(&goes), "{shown}");

        let connect = || {
            let audit = Audit::for_profile(&alice.profile).with_clock(alice.clock.clone());
            let tokens = Arc::new(FixedToken("token".to_owned()));
            let client = Client::with_transport(alice.work_iq.clone(), tokens)
                .with_audit(Arc::new(audit))
                .with_sleeper(Arc::new(NoWait));
            Ok::<_, anyhow::Error>(client)
        };
        let words = "Yes: I'll send it on Monday.";
        let sending = Answer {
            text: words.to_owned(),
            send: true,
            save_to: None,
        };
        let replied = answers::answer(&alice.profile, &entry.id, &sending, connect, now)
            .await
            .unwrap();

        let posts = alice.posts();
        assert_eq!(
            posts,
            [json!({
                "parentUrl": thread("1001"),
                "jsonBody": { "body": { "contentType": "text", "content": words } },
            })]
        );
        let tools = tools(&alice);
        assert_eq!(tools.iter().filter(|t| *t == "create_entity").count(), 1);
        assert!(!tools.iter().any(|t| t == ACTION), "{tools:?}");
        let audit = alice.profile.dir.join(crate::workiq::audit::FILE);
        let calls = crate::workiq::audit::read(&audit).unwrap();
        let posted = calls.last().unwrap();
        assert_eq!(
            (posted.tool.as_str(), posted.purpose.as_str()),
            ("create_entity", "command")
        );
        let sent = Posting::Posted {
            at: now,
            id: "reply-1".to_owned(),
        };
        assert_eq!(replied.answers[0].sent, Some(sent));
        assert_eq!(replied.done, Some(now));
        assert!(log::queue(&alice.profile, now).unwrap().is_empty());
        assert!(answers::describe_answered(&replied).starts_with(&format!(
            "Sent your answer to Guest in their question's thread in the Teams channel \
             {RELEASES} (team {TEAM}, first message 1001) (message reply-1).\n"
        )));

        // It was sent once: answering again is refused, and nothing more is posted.
        let again = answers::answer(&alice.profile, &entry.id, &sending, connect, now);
        assert!(again.await.is_err());
        assert_eq!(alice.posts().len(), 1);
    }

    #[tokio::test]
    async fn unwatched_channels_are_never_read_and_the_dry_run_posts_nothing() {
        let mut alice = Alice::new();
        watch(&alice);
        let ask = format!("<p><at id=\"0\">Alice</at> {QUESTION} Is the release on track?</p>");
        let mention = root(
            "1001",
            megan(),
            "2026-12-15 09:00:30",
            "2026-12-15 09:00:30",
            &ask,
            &[OWNER],
        );
        // The delta's next link names another channel: it isn't followed.
        let mut data = json!({ "value": [mention] });
        data["@odata.nextLink"] = json!(delta_link(RANDOM, "next"));
        alice.serve(&first_delta("2026-12-15 09:00"), ok(data));
        alice.serve(&thread("1001"), list(Vec::new(), None));
        let elsewhere = message("9001", megan(), "2026-12-15 09:00", &ask, &[OWNER]);
        let random = format!("/teams/{TEAM}/channels/{RANDOM}/messages/delta?$deltatoken=next");
        alice.serve(&random, ok(json!({ "value": [elsewhere] })));
        alice.at("2026-12-15 09:00").await;

        // Only Releases is read: never the channel Alice doesn't watch, nor General, which
        // wasn't looked up.
        assert_eq!(alice.functions(), [first_delta("2026-12-15 09:00")]);
        let read = alice.batches().concat();
        assert!(read.iter().all(|url| !url.contains(RANDOM)), "{read:?}");
        assert!(read.contains(&thread("1001")), "{read:?}");
        let ids: Vec<String> = alice.found().concat().into_iter().map(|a| a.id).collect();
        assert_eq!(ids, ["1001"]);

        // A dry run: the reply is decided and logged, and nothing is posted.
        let entries = alice.entries();
        assert_eq!(decisions(&entries), [("1001", Decision::Answer, 8, true)]);
        assert_eq!(
            alice.decided(),
            [format!(
                "stand-in: decided on a question to you in a watched Teams channel: answer (rule \
                 8); dry run: would reply, nothing was posted (log entry {})",
                entries[0].id
            )]
        );
        assert!(alice.posts().is_empty());
        let tools = tools(&alice);
        assert!(
            tools.iter().all(|t| t == "fetch" || t == "call_function"),
            "{tools:?}"
        );
        assert_eq!(
            alice.logged().last().unwrap(),
            "stand-in: found 1 new question to you in your Teams chats and watched channels \
             (a dry run: nothing is posted)"
        );

        // Without a delta link, the next poll reads the changes after the newest it read.
        assert_eq!(
            channel_kept(&alice),
            json!({ "at": ms("2026-12-15 09:00:30") })
        );
        alice.at("2026-12-15 09:02").await;
        assert_eq!(
            alice.functions().last(),
            Some(&first_delta("2026-12-15 09:00:30"))
        );

        // Once Alice stops watching it, Releases isn't read, and its checkpoint goes.
        alice.change(|standin| {
            standin.channels.clear();
            Ok(())
        });
        let calls = alice.functions().len();
        alice.at("2026-12-15 09:04").await;
        assert_eq!(alice.functions().len(), calls);
        assert_eq!(alice.kept().unwrap().get("channels"), None);
        assert_eq!(alice.entries().len(), 1);
    }

    #[tokio::test]
    async fn a_channel_work_iq_does_not_give_keeps_its_checkpoint_and_the_chats_go_on() {
        let mut alice = Alice::new();
        watch(&alice);
        // Work IQ doesn't give the channel: the chats are read all the same.
        alice.at("2026-12-15 09:00").await;
        busy(&alice);
        alice.at("2026-12-15 09:02").await;
        assert_eq!(alice.found().concat().len(), 4);
        assert_eq!(
            alice.logged().last().unwrap(),
            "stand-in: found 3 new questions to you in your Teams chats and watched channels; \
             skipped 1 question you have read; Work IQ didn't give all the messages of 1 \
             watched channel; they are read again at the next poll (a dry run: nothing is \
             posted)"
        );
        assert!(alice.kept().unwrap()["chats"].get(ONE).is_some());
        assert_eq!(channel_kept(&alice), json!({ "at": 0 }));
        assert_eq!(alice.functions().len(), 2);

        // Once it does, the first call still reads from when Alice went away.
        alice.serve(&first_delta("2026-12-15 09:00"), changes(Vec::new(), "t1"));
        alice.at("2026-12-15 09:04").await;
        assert_eq!(
            alice.functions().last(),
            Some(&first_delta("2026-12-15 09:00"))
        );
        let since = ms("2026-12-15 09:00");
        assert_eq!(
            channel_kept(&alice),
            json!({ "link": delta_path("t1"), "at": since })
        );

        // When Microsoft Graph no longer takes the delta link (HTTP 410), the next poll
        // starts over from the newest message read.
        let gone = json!({ "statusCode": 410, "data": { "error": { "message": PRIVATE } } });
        alice.serve(&delta_path("t1"), gone);
        alice.at("2026-12-15 09:06").await;
        assert_eq!(channel_kept(&alice), json!({ "at": since }));
        alice.at("2026-12-15 09:08").await;
        assert_eq!(
            alice.functions().last(),
            Some(&first_delta("2026-12-15 09:00"))
        );

        // Throttling on a channel skips the whole poll, keeping every checkpoint.
        let kept = alice.kept();
        alice.serve(&delta_path("t1"), json!({ "statusCode": 429 }));
        alice.logged();
        alice.at("2026-12-15 09:10").await;
        assert_eq!(alice.kept(), kept);
        let logged = alice.logged();
        assert!(
            logged[0].starts_with(
                "stand-in: skipped polling your Teams chats: Work IQ is throttling calls"
            ),
            "{logged:?}"
        );
        let lines = logged.join("\n");
        assert!(!lines.contains(PRIVATE), "{lines}");
    }
}
