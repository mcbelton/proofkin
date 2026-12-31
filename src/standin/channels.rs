//! The Teams channels the stand-in watches for @mentions of the owner: `channels` in
//! `standin.json`, changed with `proofkin standin channel add|remove|list` (see
//! docs/stand-in.md).
//!
//! The owner names a channel by its team's and its own names, as Teams shows them, or by
//! their IDs. `channel add` looks them up through Work IQ ([`resolve`]), on the stand-in's own
//! daily Work IQ budget: the teams the owner is a member of ([`JOINED_TEAMS`]), then that
//! team's channels ([`channels_of`]), following `@odata.nextLink` for at most [`MAX_PAGES`]
//! fetches each. It keeps only each one's ID and name. What Work IQ gives is untrusted data:
//! a name is kept on one line, without control or invisible characters, and cut to
//! [`MAX_NAME_CHARS`]; an item whose ID isn't a Teams ID is left out; and a failure is said in
//! Proofkin's words, never in Work IQ's.
//!
//! While the owner is away, or where they set it to answer always, the chat watcher (see
//! [`super::chats`]) reads each channel that `channel add` looked up, and each channel of a
//! team the owner listed (see [`team_channels`]), where the stand-in listens now (see
//! [`super::listening`]), at each poll, and no other ([`read`]): Work IQ's `call_function`
//! [`delta`], whose first call filters `lastModifiedDateTime gt` the start of the away period,
//! following `@odata.nextLink` for at most [`MAX_PAGES`] calls, and keeping the
//! `@odata.deltaLink` as the channel's [`Checkpoint`]. The delta gives the threads' first
//! messages that changed, a reply included; each one's [`replies`] are fetched in batches.
//! A question is a new message or reply, from someone else, that the stand-in hears there
//! (see [`Listener::hears`]), or the answer its clarifying question awaits in that thread, and
//! its reply goes in its thread ([`reply_in_thread`]). A question in a reply comes with the
//! messages before it in its thread that the poll read, its first message included, as
//! context for the model, held in memory only.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail, ensure};
use chrono::DateTime;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::audience;
use super::away::Failure;
use super::chats::{
    Asked, ChatKind, Listener, MAX_PAGES, Skip, entities, graph_link, next_link, question, said,
    str_of, thread_around, time_of, values,
};
use super::listening::{
    Listen, Mode, OffSubject, PlaceStatus, PlaceTopics, When, answers_shown, is_default,
    listening_now, status_kept, still_removed,
};
use super::log::Awaited;
use super::{Said, StandIn, cut, invisible, one_line};
use crate::profile::Profile;
use crate::workiq::audit::{Audit, CallContext, Purpose};
use crate::workiq::changes::{self, Change};
use crate::workiq::client::Client;
use crate::workiq::document::number;

/// The teams the owner is a member of.
pub const JOINED_TEAMS: &str = "/me/joinedTeams";
/// The longest team or channel name kept, in characters.
pub const MAX_NAME_CHARS: usize = 256;
/// The longest team or channel ID accepted, in characters.
const MAX_ID_CHARS: usize = 200;
/// The most teams whose channels [`find`] looks through for a channel's ID given alone.
const MAX_TEAMS_SEARCHED: usize = 25;
/// What `show` and `channel list` say about when the agent reads the channels.
pub const READ_WHILE_AWAY: &str = "the agent reads those looked up while you are away";
/// The longest delta or next link kept, in characters.
const MAX_LINK_CHARS: usize = 4096;
/// The most threads whose replies one `fetch` asks for, or collections it reads.
pub(super) const MAX_BATCH: usize = 20;
/// Microsoft Graph's `create_entity` tool, which posts a reply in a thread.
const CREATE_TOOL: &str = "create_entity";

/// The channels of the team whose ID is `team_id`.
pub fn channels_of(team_id: &str) -> String {
    format!("/teams/{team_id}/channels")
}

/// The changes to the messages of the channel `channel_id` of the team `team_id`, which Work
/// IQ's `call_function` gives: the threads' first messages, without their replies.
pub fn delta(team_id: &str, channel_id: &str) -> String {
    format!("/teams/{team_id}/channels/{channel_id}/messages/delta")
}

/// The first [`delta`] call of a channel: the changes after `since`, in milliseconds since
/// the Unix epoch.
pub fn first_delta(team_id: &str, channel_id: &str, since: i64) -> String {
    let since = DateTime::from_timestamp_millis(since).unwrap_or_default();
    let since = since.format("%Y-%m-%dT%H:%M:%S%.3fZ");
    format!(
        "{}?$filter=lastModifiedDateTime%20gt%20{since}",
        delta(team_id, channel_id)
    )
}

/// The replies to the message `message_id`, the first of a thread in the channel
/// `channel_id` of the team `team_id`.
pub fn replies(team_id: &str, channel_id: &str, message_id: &str) -> String {
    format!("/teams/{team_id}/channels/{channel_id}/messages/{message_id}/replies")
}

/// A watched channel's checkpoint, with the chats' (see [`super::chats::Checkpoints`]): the
/// link Microsoft Graph gave to read the channel's next changes from, and the time of the
/// newest message or reply read. Never a message.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    /// The `@odata.deltaLink`, or the `@odata.nextLink` while pages wait for the next poll,
    /// as a Microsoft Graph path. Without one, the next poll filters from `at`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// The newest message or reply read, in milliseconds since the Unix epoch.
    #[serde(default)]
    pub at: i64,
}

/// The thread of a watched channel a question was asked in: the team's ID, and the ID of the
/// thread's first message, which the reply answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub team: String,
    pub root: String,
}

/// What reading the watched channels found.
#[derive(Debug, Default)]
pub(super) struct Found {
    /// The questions to the owner, in the order read.
    pub questions: Vec<Asked>,
    /// The channels read, by their teams' IDs and their own.
    pub read: Vec<(String, String)>,
    /// Channels Work IQ didn't give, or didn't give all the threads of.
    pub unreadable: usize,
    /// Channels with changes left after the last page a poll reads: the next poll reads them.
    pub waiting: usize,
    /// Channels with threads left whose replies weren't read: they are skipped.
    pub cut: usize,
}

/// A channel the watcher reads now: its team's ID and its own, the mode the stand-in listens
/// in there, and the oldest time it reads from, in milliseconds since the Unix epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Watched {
    pub team: String,
    pub channel: String,
    pub mode: Mode,
    pub since: i64,
}

/// Reads the channels `watched`, and no other, through `client` on the stand-in's own
/// budget, for the questions to the owner, whose Teams user ID is `owner` and whom `names`
/// name, and the answers the clarifying questions `awaited` await (see [`Listener`]), each
/// since its `since`, from their `checkpoints`, which it advances, dropping those of channels
/// not read now. Each question comes with the messages before and after it in its thread that
/// it read (see [`thread_around`]). A channel Work IQ doesn't give keeps its checkpoint, and doesn't
/// stop the others; throttling, the budget and failures that stop every call skip the whole
/// poll.
pub(super) async fn read(
    client: &Client,
    watched: &[Watched],
    checkpoints: &mut BTreeMap<String, Checkpoint>,
    owner: &str,
    names: &[String],
    awaited: &[Awaited],
) -> Result<Found, Skip> {
    let mut found = Found::default();
    let mut kept = BTreeMap::new();
    let mut seen = HashSet::new();
    for channel in watched {
        let (team, id) = (channel.team.as_str(), channel.channel.as_str());
        if channel.mode == Mode::Off {
            continue;
        }
        if !team_id_ok(team) || !channel_id_ok(id) {
            found.unreadable += 1;
            continue;
        }
        if kept.contains_key(id) {
            continue;
        }
        let old = checkpoints.get(id).cloned().unwrap_or_default();
        let listener = Listener {
            owner,
            names,
            mode: channel.mode,
            awaited,
        };
        let read = one(client, team, id, &old, channel.since, &listener).await?;
        found.unreadable += usize::from(read.unreadable);
        found.waiting += usize::from(read.waiting);
        found.cut += usize::from(read.cut);
        if !read.unreadable {
            found.read.push((team.to_owned(), id.to_owned()));
        }
        for asked in read.questions {
            if seen.insert((asked.chat.clone(), asked.id.clone())) {
                found.questions.push(asked);
            }
        }
        kept.insert(id.to_owned(), read.next);
    }
    *checkpoints = kept;
    Ok(found)
}

/// The IDs of the channels of the team `team`, read through `client` on the stand-in's own
/// budget, following `@odata.nextLink` for at most [`MAX_PAGES`] fetches; none when Work IQ
/// doesn't give them, which stops only this team. Throttling, the budget and failures that
/// stop every call skip the whole poll.
pub(super) async fn team_channels(
    client: &Client,
    team: &str,
) -> Result<Option<Vec<String>>, Skip> {
    let path = channels_of(team);
    let mut url = path.clone();
    let mut ids = Vec::new();
    for _ in 0..MAX_PAGES {
        let context = CallContext::local(Purpose::StandIn);
        let result = match client.fetch_in(&context, &[url.as_str()]).await {
            Ok(result) => result,
            Err(e) => match Stop::of(Skip::of(&e)) {
                Stop::Poll(skip) => return Err(skip),
                Stop::Channel(_) => return Ok(None),
            },
        };
        let (answer, _) = result.answer_with_status();
        let first = entities(&answer, &[url.as_str()]).and_then(|found| found.into_iter().next());
        let Some(entity) = first else {
            return Ok(None);
        };
        match number(entity.get("statusCode")) {
            Some(200) => {}
            Some(429) => return Err(Failure::Throttled.into()),
            Some(status @ 500..) => {
                let status = u16::try_from(status).unwrap_or(u16::MAX);
                return Err(Failure::Status(status).into());
            }
            _ => return Ok(None),
        }
        let data = entity.get("data").unwrap_or(&Value::Null);
        let Ok(items) = values(data) else {
            return Ok(None);
        };
        let page = items
            .iter()
            .filter_map(|item| str_of(item, "id"))
            .filter(|id| channel_id_ok(id))
            .map(str::to_owned);
        ids.extend(page);
        match next_link(data, &path) {
            Some(next) => url = next,
            None => break,
        }
    }
    Ok(Some(ids))
}

/// What reading one channel found.
#[derive(Default)]
struct Read {
    questions: Vec<Asked>,
    /// Its checkpoint after this poll.
    next: Checkpoint,
    unreadable: bool,
    waiting: bool,
    cut: bool,
}

/// Why reading a channel stopped: the whole poll is skipped, or only this channel (or, for
/// who can read it, only this chat or channel: see [`super::audience`]).
pub(super) enum Stop {
    Poll(Skip),
    Channel(Failure),
}

impl Stop {
    /// Whether `skip` stops the poll: what stops every call (sign-in, consent, billing,
    /// throttling, the budget, Work IQ unreachable, HTTP 429 or 5xx), else the channel only.
    pub(super) fn of(skip: Skip) -> Self {
        match skip.why {
            Failure::Policy
            | Failure::Unreadable
            | Failure::UnreadablePresence
            | Failure::Failed => Self::Channel(skip.why),
            Failure::Status(status) if status != 429 && status < 500 => Self::Channel(skip.why),
            _ => Self::Poll(skip),
        }
    }
}

/// Reads the channel `channel` of the team `team` from its checkpoint `old`: the threads the
/// delta gives, then their replies.
async fn one(
    client: &Client,
    team: &str,
    channel: &str,
    old: &Checkpoint,
    since: i64,
    listener: &Listener<'_>,
) -> Result<Read, Skip> {
    let from = old.at.max(since);
    let path = delta(team, channel);
    let mut read = Read {
        next: old.clone(),
        ..Read::default()
    };
    let mut url = old
        .link
        .clone()
        .unwrap_or_else(|| first_delta(team, channel, from));
    let mut roots: Vec<String> = Vec::new();
    // What each thread read says, its first message and its replies, for the thread before
    // each question in it: in memory only, for this poll.
    let mut threads: BTreeMap<String, Vec<(i64, Said)>> = BTreeMap::new();
    let mut newest = from;
    let mut calls = 0;
    let link = loop {
        if calls == MAX_PAGES {
            read.waiting = true;
            break Some(url);
        }
        calls += 1;
        let data = match call(client, &url).await {
            Ok(data) => data,
            Err(Stop::Poll(skip)) => return Err(skip),
            Err(Stop::Channel(why)) => {
                read.unreadable = true;
                // Microsoft Graph no longer takes the delta link: the next poll starts over.
                let gone = matches!(why, Failure::Status(400 | 404 | 410));
                if calls == 1 && gone && old.link.is_some() {
                    read.next.link = None;
                }
                return Ok(read);
            }
        };
        let Ok(messages) = values(&data) else {
            read.unreadable = true;
            return Ok(read);
        };
        for message in messages {
            let Some(root) = str_of(message, "id").filter(|id| message_id_ok(id)) else {
                continue;
            };
            if message.get("deletedDateTime").is_some_and(|v| !v.is_null()) {
                continue;
            }
            if let Some(at) = time_of(message.get("createdDateTime")).filter(|&at| at > from) {
                newest = newest.max(at);
                let heard = question(message, channel, None, ChatKind::Channel, listener, at);
                if let Some(asked) = heard {
                    read.questions.push(in_thread(asked, team, root));
                }
            }
            if !roots.iter().any(|known| known == root) {
                roots.push(root.to_owned());
                if let Some(first) = said(message) {
                    threads.entry(root.to_owned()).or_default().push(first);
                }
            }
        }
        if let Some(next) = link_of(&data, "@odata.nextLink", &path) {
            url = next;
            continue;
        }
        break link_of(&data, "@odata.deltaLink", &path);
    };
    let mut queue: Vec<(String, String)> = roots
        .iter()
        .map(|root| (root.clone(), replies(team, channel, root)))
        .collect();
    let mut fetches = 0;
    let mut failed = false;
    while !queue.is_empty() {
        if fetches == MAX_PAGES {
            read.cut = true;
            break;
        }
        fetches += 1;
        let batch: Vec<(String, String)> = queue.drain(..queue.len().min(MAX_BATCH)).collect();
        let urls: Vec<&str> = batch.iter().map(|(_, url)| url.as_str()).collect();
        let context = CallContext::local(Purpose::StandIn);
        let result = match client.fetch_in(&context, &urls).await {
            Ok(result) => result,
            Err(e) => match Stop::of(Skip::of(&e)) {
                Stop::Poll(skip) => return Err(skip),
                Stop::Channel(_) => {
                    failed = true;
                    continue;
                }
            },
        };
        let (answer, _) = result.answer_with_status();
        let Some(entities) = entities(&answer, &urls) else {
            failed = true;
            continue;
        };
        for ((root, url), entity) in batch.iter().zip(entities) {
            match number(entity.get("statusCode")) {
                Some(200) => {}
                Some(429) => return Err(Failure::Throttled.into()),
                Some(status @ 500..) => {
                    let status = u16::try_from(status).unwrap_or(u16::MAX);
                    return Err(Failure::Status(status).into());
                }
                _ => {
                    failed = true;
                    continue;
                }
            }
            let data = entity.get("data").unwrap_or(&Value::Null);
            let Ok(items) = values(data) else {
                failed = true;
                continue;
            };
            let mut reached = false;
            for reply in items {
                let Some(at) = time_of(reply.get("createdDateTime")) else {
                    continue;
                };
                if let Some(said) = said(reply) {
                    threads.entry(root.clone()).or_default().push(said);
                }
                if at <= from {
                    reached = true;
                    continue;
                }
                newest = newest.max(at);
                let heard = question(reply, channel, Some(root), ChatKind::Channel, listener, at);
                if let Some(asked) = heard {
                    read.questions.push(in_thread(asked, team, root));
                }
            }
            let next = if reached { None } else { next_link(data, url) };
            if let Some(next) = next {
                queue.push((root.clone(), next));
            }
        }
    }
    for asked in &mut read.questions {
        let root = asked.thread.as_ref().map(|thread| thread.root.as_str());
        let messages = root.and_then(|root| threads.get(root));
        let (before, after) =
            messages.map_or_else(Default::default, |messages| thread_around(asked, messages));
        asked.before = before;
        asked.after = after;
    }
    if failed {
        // The same changes are read again at the next poll; the log decides each once.
        read.unreadable = true;
        return Ok(read);
    }
    // While pages wait, the next poll reads them from the same time.
    let at = if read.waiting { old.at } else { newest };
    read.next = Checkpoint { link, at };
    Ok(read)
}

/// `asked`, a question in the thread of the message `root` of a channel of the team `team`.
fn in_thread(asked: Asked, team: &str, root: &str) -> Asked {
    let thread = Thread {
        team: team.to_owned(),
        root: root.to_owned(),
    };
    Asked {
        thread: Some(thread),
        ..asked
    }
}

/// The data Work IQ's `call_function` gave for `url`, or why it gave none.
async fn call(client: &Client, url: &str) -> Result<Value, Stop> {
    let context = CallContext::local(Purpose::StandIn);
    let result = client
        .call_function_in(&context, url)
        .await
        .map_err(|e| Stop::of(Skip::of(&e)))?;
    let (answer, status) = result.answer_with_status();
    let first = answer.pointer("/results/0");
    let status = status.or_else(|| {
        let status = number(first.and_then(|result| result.get("statusCode")))?;
        Some(u16::try_from(status).unwrap_or(u16::MAX))
    });
    if status == Some(429) {
        return Err(Stop::Poll(Failure::Throttled.into()));
    }
    if let Some(status) = status.filter(|&status| status != 200) {
        return Err(Stop::of(Failure::Status(status).into()));
    }
    let data = answer
        .get("data")
        .or_else(|| first.and_then(|result| result.get("data")))
        .unwrap_or(&answer);
    Ok(data.clone())
}

/// The link at `key` of `data` as a path to call, if it is Microsoft Graph's, names the same
/// delta as `path`, and is one word of at most [`MAX_LINK_CHARS`].
fn link_of(data: &Value, key: &str, path: &str) -> Option<String> {
    graph_link(data, key, path).filter(|link| {
        link.len() <= MAX_LINK_CHARS && !link.chars().any(|c| c.is_control() || c.is_whitespace())
    })
}

/// The `create_entity` call that posts `body` (its `contentType` and `content`) in `thread`
/// of the channel `channel`, as a reply to its first message; none when an ID isn't one Teams
/// gives.
pub(super) fn reply_in_thread(channel: &str, thread: &Thread, body: Value) -> Option<Change> {
    thread_ok(channel, thread)
        .then(|| Change {
            tool: CREATE_TOOL.to_owned(),
            path: replies(&thread.team, channel, &thread.root),
            body: Some(json!({ "body": body })),
            if_match: None,
        })
        .filter(|change| changes::check(change).is_ok())
}

/// Whether a reply can be posted in `thread` of the channel `channel`: each ID is one Teams
/// gives.
pub(super) fn thread_ok(channel: &str, thread: &Thread) -> bool {
    team_id_ok(&thread.team) && channel_id_ok(channel) && message_id_ok(&thread.root)
}

/// Whether `id` is a Teams channel's rather than a chat's: a channel's ends with
/// `@thread.tacv2` (or `@thread.skype`, in older teams); a group chat's with `@thread.v2`.
pub(crate) fn is_channel(id: &str) -> bool {
    let id = id.trim().to_ascii_lowercase();
    id.ends_with("@thread.tacv2") || id.ends_with("@thread.skype")
}

/// Whether `id` can be a channel message's ID: letters, digits, dashes and underscores.
fn message_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_CHARS
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// A Teams channel the stand-in watches, as in `standin.json`: its team's name and its own,
/// as Teams showed them when `channel add` looked them up, and their IDs. A channel written
/// by hand may lack the IDs until `channel add` looks it up.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    /// The team's name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub team: String,
    /// The team's ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    /// The channel's name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub channel: String,
    /// The channel's ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    /// How the stand-in listens there; left out (as in a channel added before this setting),
    /// when the owner is mentioned (see [`super::listening`]).
    #[serde(default, skip_serializing_if = "is_default")]
    pub mode: Mode,
    /// When it answers there; left out, while the owner is away.
    #[serde(default, skip_serializing_if = "is_default")]
    pub when: When,
    /// The topics it answers from there; left out, its team's, if its team is listed, else
    /// all of them (see [`StandIn::place_in_channel`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topics: Option<PlaceTopics>,
    /// What it does there with a question none of them covers; left out, the default for its
    /// mode (see [`OffSubject::default_for`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off_subject: Option<OffSubject>,
    /// The owner's brief for the channel; empty, its team's, if its team is listed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub brief: String,
    /// The topics its pick named that left it when they were removed from the stand-in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_topics: Vec<String>,
    /// The score from which an answer there is posted (see [`super::confidence::Applied`]);
    /// none: its team's, if its team is listed, else the topic's, or the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_at: Option<u8>,
    /// The score from which an answer there waits as a draft for the owner, as for
    /// `post_at`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_at: Option<u8>,
    /// The tone the stand-in writes its replies there in (see [`super::writing::Tone`]);
    /// none: its team's, if its team is listed, else the topic's, or professional, unless the
    /// channel has a style note of its own, which keeps professional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<super::writing::Tone>,
    /// The owner's style note for the replies there; empty, its team's, as for `tone`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub style: String,
    /// What the stand-in does there with the reaction it picks for a question that mentions
    /// the owner (see [`super::reactions::Reactions`]); none: its team's, if its team is
    /// listed, else off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reactions: Option<super::reactions::Reactions>,
    /// Whether it practices, is live or is paused there (see [`PlaceStatus`]), whatever its
    /// team's; none, as in a channel watched before statuses came: live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<PlaceStatus>,
    /// The progress of setting up answering there, once the owner opened it (see
    /// [`super::setup`]); the tabs and `channel add` keep it when they save the channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<super::setup::Setup>,
    /// Fields this version doesn't know, kept as they are.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl Channel {
    /// Whether `channel add` looked the channel up: it has both IDs.
    pub fn resolved(&self) -> bool {
        self.team_id.is_some() && self.channel_id.is_some()
    }

    /// How the stand-in listens in the channel.
    pub fn listen(&self) -> Listen {
        Listen {
            mode: self.mode,
            when: self.when,
        }
    }

    /// How the stand-in listens in the channel now: not at all while it is paused there.
    pub fn listening(&self) -> Listen {
        listening_now(self.listen(), self.status)
    }

    /// Whether it practices, is live or is paused in the channel.
    pub fn status(&self) -> PlaceStatus {
        self.status.unwrap_or_default()
    }

    /// How the stand-in listens in the channel, in words, unless it is the default (when the
    /// owner is mentioned, while they are away), then what it answers from there, how it
    /// writes its replies and reacts there, unless those are the defaults too.
    pub(super) fn listen_shown(&self) -> Vec<String> {
        let listen = self.listen();
        let mut shown: Vec<String> = (listen != Listen::default())
            .then(|| listen.describe())
            .into_iter()
            .collect();
        shown.extend(answers_shown(
            self.topics.as_ref(),
            self.off_subject,
            self.mode,
            &self.brief,
            &self.removed_topics,
        ));
        shown.extend(super::listening::writes_shown(
            self.tone,
            &self.style,
            self.reactions,
        ));
        shown
    }

    /// The channel's names, "Team / Channel", as `show` and `channel list` give them.
    pub fn name(&self) -> String {
        format!("{} / {}", clean(&self.team), clean(&self.channel))
    }

    /// The channel as `channel list` gives it for the profile `profile`: its names, then its
    /// IDs, or how to look them up, then how the stand-in listens there and what it answers
    /// from, unless as by default.
    pub fn describe(&self, profile: &str) -> String {
        let text = match (&self.team_id, &self.channel_id) {
            (Some(team), Some(channel)) => format!(
                "{}: team {}, channel {}",
                self.name(),
                clean(team),
                clean(channel)
            ),
            _ => format!(
                "{}: not looked up yet; to look it up: proofkin standin channel add \"{}\" \
                 \"{}\" --profile {profile}",
                self.name(),
                clean(&self.team),
                clean(&self.channel)
            ),
        };
        let shown = self.listen_shown();
        if shown.is_empty() {
            text
        } else {
            format!("{text}; {}", shown.join("; "))
        }
    }

    /// Whether the owner's `team` and `channel`, each a name (whatever its case) or an ID,
    /// name this channel.
    pub(super) fn is(&self, team: &str, channel: &str) -> bool {
        let named = |name: &str, id: &Option<String>, given: &str| {
            same_name(name, given) || id.as_deref().is_some_and(|id| same_id(id, given))
        };
        named(&self.team, &self.team_id, team) && named(&self.channel, &self.channel_id, channel)
    }

    /// Whether `other` is the same channel: the same IDs when both have them, else the same
    /// names.
    pub fn same(&self, other: &Channel) -> bool {
        match (self.ids(), other.ids()) {
            (Some((team, channel)), Some((other_team, other_channel))) => {
                same_id(team, other_team) && same_id(channel, other_channel)
            }
            _ => same_name(&self.team, &other.team) && same_name(&self.channel, &other.channel),
        }
    }

    /// The team's and the channel's IDs, if it has both.
    fn ids(&self) -> Option<(&str, &str)> {
        Some((self.team_id.as_deref()?, self.channel_id.as_deref()?))
    }
}

impl StandIn {
    /// Edits the watched channels under the configuration lock, leaving other settings as
    /// written in an existing file, including omitted defaults.
    pub fn update_channels<T>(
        path: &Path,
        change: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        Self::update_channels_from(path, &crate::settings_history::Origin::automatic(), change)
    }

    /// [`StandIn::update_channels`], recording a change of a channel's brief in the settings
    /// history as made by `origin`.
    pub fn update_channels_from<T>(
        path: &Path,
        origin: &crate::settings_history::Origin,
        change: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        Self::update_keys_from(path, origin, &["channels"], change).map(|(_, result)| result)
    }

    /// Watches `channel`, or replaces the channel with its IDs or its names (whatever their
    /// case), keeping its place, the fields this version doesn't know, how the stand-in
    /// listens there (when the owner is mentioned, if it was off), how it writes its replies
    /// and reacts there, its status, its progress in setting up answering there, and, unless
    /// `channel` gives its own, its topics, what it
    /// does off them and its brief, with which of the topics removed from the stand-in left
    /// it. A channel watched anew starts in practice, unless `channel` gives its status (see
    /// [`PlaceStatus`]). Returns whether it replaced one.
    pub fn add_channel(&mut self, mut channel: Channel) -> bool {
        let same: Vec<usize> = self
            .channels
            .iter()
            .enumerate()
            .filter(|(_, old)| old.same(&channel))
            .map(|(index, _)| index)
            .collect();
        let Some((&first, rest)) = same.split_first() else {
            channel.status = status_kept(channel.status, None);
            self.channels.push(channel);
            return false;
        };
        for &index in rest.iter().rev() {
            self.channels.remove(index);
        }
        let old = &mut self.channels[first];
        let mut other = std::mem::take(&mut old.other);
        other.append(&mut channel.other);
        channel.other = other;
        channel.mode = match old.mode {
            Mode::Off => Mode::Mentioned,
            mode => mode,
        };
        channel.when = old.when;
        channel.topics = channel.topics.take().or_else(|| old.topics.take());
        channel.off_subject = channel.off_subject.or(old.off_subject);
        if channel.brief.is_empty() {
            channel.brief = std::mem::take(&mut old.brief);
        }
        channel.tone = channel.tone.or(old.tone);
        if channel.style.is_empty() {
            channel.style = std::mem::take(&mut old.style);
        }
        channel.reactions = channel.reactions.or(old.reactions);
        channel.status = status_kept(channel.status, Some(old.status));
        channel.setup = channel.setup.take().or_else(|| old.setup.take());
        channel.removed_topics = still_removed(&old.removed_topics, channel.topics.as_ref());
        *old = channel;
        true
    }

    /// Stops watching the channel `channel` of the team `team`, each a name (whatever its
    /// case) or an ID: the removed channel.
    pub fn remove_channel(&mut self, team: &str, channel: &str) -> Result<Channel> {
        let (team, channel) = (team.trim(), channel.trim());
        match self.channels.iter().position(|c| c.is(team, channel)) {
            Some(index) => Ok(self.channels.remove(index)),
            None => bail!(
                "the stand-in watches no channel \"{channel}\" of the team \"{team}\" (see \
                 proofkin standin channel list)"
            ),
        }
    }

    /// The watched channels as `show` gives them.
    pub fn describe_channels(&self) -> String {
        if self.channels.is_empty() {
            return "none".to_owned();
        }
        let names: Vec<String> = self
            .channels
            .iter()
            .map(|channel| {
                let mut notes = Vec::new();
                if !channel.resolved() {
                    notes.push("not looked up yet".to_owned());
                }
                notes.extend(channel.listen_shown());
                if notes.is_empty() {
                    channel.name()
                } else {
                    format!("{} ({})", channel.name(), notes.join("; "))
                }
            })
            .collect();
        format!("{}; {READ_WHILE_AWAY}", names.join(", "))
    }

    /// What `proofkin standin channel list` prints for `profile`: how many channels the
    /// stand-in watches, then each (see [`Channel::describe`]); without any, how to add one.
    pub fn describe_channel_list(&self, profile: &Profile) -> String {
        let name = &profile.name;
        let count = self.channels.len();
        if count == 0 {
            return format!(
                "profile '{name}': the stand-in watches no Teams channels; to add one: proofkin \
                 standin channel add <team> <channel> --profile {name}\n"
            );
        }
        let channels = if count == 1 { "channel" } else { "channels" };
        let mut text = format!(
            "profile '{name}': the stand-in watches {count} Teams {channels} for @mentions of \
             you; {READ_WHILE_AWAY}\n"
        );
        for channel in &self.channels {
            text.push_str(&format!("  {}\n", channel.describe(name)));
        }
        text
    }
}

/// Connects to Work IQ with `profile`, recording the calls in the profile's audit file, where
/// the stand-in's own budget counts them.
pub fn connect(profile: &Profile) -> Result<Client> {
    let audit = Arc::new(Audit::for_profile(profile));
    Ok(crate::workiq::connect(profile)?.with_audit(audit))
}

/// The channel `channel` of the team `team`, each a name (whatever its case) or an ID, looked
/// up through `client` on the stand-in's own daily Work IQ budget: among the teams the owner
/// is a member of, then that team's channels. It keeps only their IDs and names. Refuses a
/// name that two teams or channels have, giving their IDs to choose from, and one it can't
/// find, saying where it looked.
pub async fn resolve(client: &Client, team: &str, channel: &str) -> Result<Channel> {
    let team = given(team, "team")?;
    let channel = given(channel, "channel")?;
    let among = "the teams you are a member of";
    let (teams, more) = list(client, JOINED_TEAMS, among, team_id_ok).await?;
    let found_team = pick(&teams, team, more, "team", among)?;
    let among = format!("the channels of the team \"{}\"", found_team.name);
    let path = channels_of(&found_team.id);
    let (channels, more) = list(client, &path, &among, channel_id_ok).await?;
    let found = pick(&channels, channel, more, "channel", &among)?;
    Ok(Channel {
        team: found_team.name.clone(),
        team_id: Some(found_team.id.clone()),
        channel: found.name.clone(),
        channel_id: Some(found.id.clone()),
        ..Channel::default()
    })
}

/// The channel `text` names, as `<team>/<channel>` (each a name, whatever its case, or an ID)
/// or by its ID alone, looked up through `client` as the owner's own command: among the teams
/// the owner is a member of, then their channels. A name may hold a slash, so `text` is tried
/// split at each. Refuses what it can't find, and what several channels match, giving their
/// IDs to choose from.
pub async fn find(client: &Client, text: &str) -> Result<Channel> {
    let text = text.trim();
    ensure!(
        text.chars().count() <= 2 * MAX_NAME_CHARS + 1 && !text.chars().any(char::is_control),
        "a team's and a channel's names are one line of at most {MAX_NAME_CHARS} characters each"
    );
    let splits: Vec<(&str, &str)> = text
        .match_indices('/')
        .map(|(at, _)| (text[..at].trim(), text[at + 1..].trim()))
        .filter(|(team, channel)| !team.is_empty() && !channel.is_empty())
        .collect();
    let by_id = splits.is_empty();
    ensure!(
        !by_id || (text.contains(':') && channel_id_ok(text)),
        "give the channel as <team>/<channel>, by their names as Teams shows them or their IDs, \
         or by the channel's ID (like 19:...@thread.tacv2)"
    );
    let context = CallContext::command();
    let among = "the teams you are a member of";
    let (teams, more) = list_in(client, &context, JOINED_TEAMS, among, team_id_ok).await?;
    let mut found: Vec<Channel> = Vec::new();
    let mut searched = 0;
    for team in &teams {
        let names: Vec<&str> = if by_id {
            vec![text]
        } else {
            splits
                .iter()
                .filter(|(name, _)| same_id(&team.id, name) || same_name(&team.name, name))
                .map(|(_, channel)| *channel)
                .collect()
        };
        if names.is_empty() {
            continue;
        }
        ensure!(
            searched < MAX_TEAMS_SEARCHED,
            "no channel \"{text}\" in the first {MAX_TEAMS_SEARCHED} of {among}; give it as \
             <team>/<channel>, by their IDs"
        );
        searched += 1;
        let of_team = format!("the channels of the team \"{}\"", team.name);
        let path = channels_of(&team.id);
        let (channels, _) = list_in(client, &context, &path, &of_team, channel_id_ok).await?;
        let named = |channel: &Named| {
            names.iter().any(|name| {
                same_id(&channel.id, name) || (!by_id && same_name(&channel.name, name))
            })
        };
        found.extend(channels.into_iter().filter(named).map(|channel| Channel {
            team: team.name.clone(),
            team_id: Some(team.id.clone()),
            channel: channel.name,
            channel_id: Some(channel.id),
            ..Channel::default()
        }));
        if by_id && !found.is_empty() {
            break;
        }
    }
    match found.as_slice() {
        [one] => Ok(one.clone()),
        [] => {
            let unread = if more {
                format!(" (Proofkin reads only the first {MAX_PAGES} pages of them)")
            } else {
                String::new()
            };
            bail!("no channel \"{text}\" in {among}{unread}")
        }
        several => {
            let id = |id: &Option<String>| id.clone().unwrap_or_default();
            let ids: Vec<String> = several
                .iter()
                .map(|one| format!("{}/{}", id(&one.team_id), id(&one.channel_id)))
                .collect();
            bail!(
                "\"{text}\" names {} channels; give the IDs of the one you mean instead: {}",
                several.len(),
                ids.join(", ")
            )
        }
    }
}

/// The teams `client`'s account is a member of, read as the owner's own command, to choose one
/// from, and whether more were left unread.
pub async fn teams_to_choose(client: &Client) -> Result<(Vec<Named>, bool)> {
    let among = "the teams you are a member of";
    let context = CallContext::command();
    list_in(client, &context, JOINED_TEAMS, among, team_id_ok).await
}

/// [`teams_to_choose`] for the channels of the team whose ID is `team`.
pub async fn channels_to_choose(client: &Client, team: &str) -> Result<(Vec<Named>, bool)> {
    ensure!(team_id_ok(team), "\"{team}\" isn't a Teams team's ID");
    let context = CallContext::command();
    let path = channels_of(team);
    list_in(
        client,
        &context,
        &path,
        "the team's channels",
        channel_id_ok,
    )
    .await
}

/// Refuses the channel whose IDs are `team` and `channel`, in a team `client`'s account is a
/// member of, when that account can't post in it as far as Work IQ says, read as the owner's
/// own command: it or its team is archived, or it is private or shared and the account isn't
/// among its members (a standard channel's are its team's). Whether the tenant's policy and
/// the channel's moderation let a message in shows only once one is posted.
pub(crate) async fn check_member(client: &Client, team: &str, channel: &str) -> Result<()> {
    let context = CallContext::command();
    let path = audience::channel_info(team, channel);
    let unread = |why: String| anyhow!("couldn't check that you may post in it: {why}");
    let info = fetch(client, &context, &path).await.map_err(unread)?;
    let archived = |data: &Value| data.get("isArchived").and_then(Value::as_bool) == Some(true);
    // A team that can't be read isn't held against its channel, which could be.
    let of_team = fetch(client, &context, &format!("/teams/{team}")).await;
    ensure!(
        !archived(&info) && !of_team.is_ok_and(|team| archived(&team)),
        "it is archived, so nobody can post in it: choose another channel, or restore it in Teams"
    );
    let kind = str_of(&info, "membershipType").unwrap_or_default();
    let members = match kind.to_ascii_lowercase().as_str() {
        "standard" => return Ok(()),
        "private" => audience::channel_members(team, channel),
        // Also those who are in it through a team it is shared with, its own among them.
        "shared" => format!("{path}/allMembers"),
        _ => {
            return Err(unread("Work IQ didn't say who its members are".to_owned()));
        }
    };
    let (me, more) = own_entry(client, &context, &members, "the channel's members")
        .await
        .map_err(|why| unread(format!("{why:#}")))?;
    if me.is_some() {
        return Ok(());
    }
    if more {
        return Err(unread("you weren't found among its members".to_owned()));
    }
    bail!("you aren't a member of it: ask one of its owners to add you, or choose another")
}

/// The tenant of `client`'s account, as its entry among the members of the team `team`, which
/// it is in, gives it, read for `context`: for a sign-in that didn't say it. None when Work IQ
/// doesn't give it.
pub(crate) async fn own_tenant(
    client: &Client,
    context: &CallContext,
    team: &str,
) -> Option<String> {
    let members = audience::team_members(team);
    let (me, _) = own_entry(client, context, &members, "the team's members")
        .await
        .ok()?;
    str_of(&me?, "tenantId")
        .filter(|tenant| !tenant.is_empty())
        .map(str::to_owned)
}

/// The entry of `client`'s account among the conversation members at `path` (`what`, in
/// words), read for `context`, and, without one, whether it may be there all the same: some
/// were left unread, or Work IQ didn't say who the account is.
async fn own_entry(
    client: &Client,
    context: &CallContext,
    path: &str,
    what: &str,
) -> Result<(Option<Value>, bool)> {
    let me = fetch(client, context, "/me?$select=id")
        .await
        .map_err(|why| anyhow!(why))?;
    let Some(me) = str_of(&me, "id").filter(|id| !id.is_empty()) else {
        return Ok((None, true));
    };
    let (members, more) = pages_in(client, context, path, what).await?;
    let is_me = |member: &Value| str_of(member, "userId").is_some_and(|id| same_id(id, me));
    Ok((members.into_iter().find(is_me), more))
}

/// What [`add`] did: the channel as the stand-in saved it, whether it replaced one it watched,
/// the channel in words (see [`Channel::describe`]), and why questions there get only
/// take-a-message replies, when they do (see [`super::places::take_messages_only`]).
#[derive(Debug, Clone)]
pub struct Added {
    pub channel: Channel,
    pub replaced: bool,
    pub shown: String,
    pub take_messages_only: Option<String>,
}

/// Watches the channel `channel` of the team `team`, as `proofkin standin channel add` and the
/// web UI's Inbox settings do: looks it up through `client` (see [`resolve`]), checks who can
/// read it (see [`super::places::outsiders`]), and saves it in `profile`'s stand-in with the
/// topics `pick` (none: those it has, or else the stand-in's default), replacing the channel it
/// is (see [`StandIn::add_channel`]). A channel set live before it was looked up goes live only
/// as Go live allows (see [`super::going_live::check_going_live`]).
pub async fn add(
    profile: &Profile,
    client: &Client,
    team: &str,
    channel: &str,
    pick: Option<PlaceTopics>,
) -> Result<Added> {
    let mut found = resolve(client, team, channel).await?;
    let (team_id, channel_id) = (
        found.team_id.clone().unwrap_or_default(),
        found.channel_id.clone().unwrap_or_default(),
    );
    let outside = super::places::outsiders(client, profile, &team_id, &channel_id).await;
    let (replaced, saved) = StandIn::update_channels(&profile.standin_path(), |standin| {
        let before = standin.clone();
        found.topics = standin.check_place_topics(pick)?;
        let replaced = standin.add_channel(found.clone());
        super::going_live::check_going_live(profile, &before, standin)?;
        let saved = standin.channels.iter().find(|saved| saved.same(&found));
        Ok((replaced, saved.unwrap_or(&found).clone()))
    })?;
    Ok(Added {
        shown: saved.describe(&profile.name),
        channel: saved,
        replaced,
        take_messages_only: outside.map(super::places::take_messages_only),
    })
}

/// A team or channel as Work IQ gave it: only its ID and name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Named {
    pub id: String,
    pub name: String,
}

impl Named {
    /// The ID and name of `item`, if its ID passes `id_ok`; without a name, its ID stands for
    /// it.
    fn of(item: &Value, id_ok: fn(&str) -> bool) -> Option<Self> {
        let id = str_of(item, "id").filter(|&id| id_ok(id))?.to_owned();
        let name = clean(str_of(item, "displayName").unwrap_or_default());
        let name = if name.is_empty() { id.clone() } else { name };
        Some(Self { id, name })
    }
}

/// The owner's `text` for a team or channel (`what`), trimmed, if it can name one.
fn given<'a>(text: &'a str, what: &str) -> Result<&'a str> {
    let text = text.trim();
    ensure!(
        !text.is_empty(),
        "give the {what}'s name, as Teams shows it, or its ID"
    );
    ensure!(
        text.chars().count() <= MAX_NAME_CHARS && !text.chars().any(char::is_control),
        "a {what}'s name is one line of at most {MAX_NAME_CHARS} characters"
    );
    Ok(text)
}

/// The items of the collection at `path` (`what`, in words) whose IDs pass `id_ok`, from at
/// most [`MAX_PAGES`] fetches, and whether more pages were left.
pub(super) async fn list(
    client: &Client,
    path: &str,
    what: &str,
    id_ok: fn(&str) -> bool,
) -> Result<(Vec<Named>, bool)> {
    let context = CallContext::local(Purpose::StandIn);
    list_in(client, &context, path, what, id_ok).await
}

/// [`list`], with each fetch made for `context`, whose budget counts it.
async fn list_in(
    client: &Client,
    context: &CallContext,
    path: &str,
    what: &str,
    id_ok: fn(&str) -> bool,
) -> Result<(Vec<Named>, bool)> {
    let (items, more) = pages_in(client, context, path, what).await?;
    let named = items.iter().filter_map(|item| Named::of(item, id_ok));
    Ok((named.collect(), more))
}

/// The items of the collection at `path` (`what`, in words) as Work IQ gave them, untrusted,
/// from at most [`MAX_PAGES`] fetches on the stand-in's own budget, following
/// `@odata.nextLink`, and whether more pages were left. A failure is said in Proofkin's words.
pub(super) async fn pages(client: &Client, path: &str, what: &str) -> Result<(Vec<Value>, bool)> {
    pages_in(client, &CallContext::local(Purpose::StandIn), path, what).await
}

/// [`pages`], with each fetch made for `context`, whose budget counts it.
async fn pages_in(
    client: &Client,
    context: &CallContext,
    path: &str,
    what: &str,
) -> Result<(Vec<Value>, bool)> {
    let mut items = Vec::new();
    let mut url = path.to_owned();
    for _ in 0..MAX_PAGES {
        let data = fetch(client, context, &url)
            .await
            .map_err(|why| anyhow!("couldn't read {what} through Work IQ: {why}"))?;
        let page = values(&data)
            .map_err(|_| anyhow!("couldn't read {what} in Work IQ's answer"))?
            .iter()
            .cloned();
        items.extend(page);
        match next_link(&data, path) {
            Some(next) => url = next,
            None => return Ok((items, false)),
        }
    }
    Ok((items, true))
}

/// The data Work IQ gave for `url`, or why it gave none, in Proofkin's words.
async fn fetch(client: &Client, context: &CallContext, url: &str) -> Result<Value, String> {
    let result = client
        .fetch_in(context, &[url])
        .await
        .map_err(|e| match Failure::of(&e) {
            Failure::Budget if context.purpose != Purpose::StandIn => {
                "the profile's Work IQ budget is used up (see proofkin workiq usage)".to_owned()
            }
            failure => failure.describe(),
        })?;
    let (answer, _) = result.answer_with_status();
    let unreadable = || "Proofkin couldn't read Work IQ's answer".to_owned();
    let entity = entities(&answer, &[url])
        .and_then(|found| found.into_iter().next())
        .ok_or_else(unreadable)?;
    match number(entity.get("statusCode")) {
        Some(200) => Ok(entity.get("data").cloned().unwrap_or_default()),
        Some(status) => {
            let status = u16::try_from(status).unwrap_or(u16::MAX);
            Err(Failure::Status(status).describe())
        }
        None => Err(unreadable()),
    }
}

/// The one of `items` (`what`s among `among`) with the ID `given`, or else the name `given`.
/// `more` says pages of them were left unread.
fn pick<'a>(
    items: &'a [Named],
    given: &str,
    more: bool,
    what: &str,
    among: &str,
) -> Result<&'a Named> {
    if let Some(item) = items.iter().find(|item| same_id(&item.id, given)) {
        return Ok(item);
    }
    let named: Vec<&Named> = items
        .iter()
        .filter(|item| same_name(&item.name, given))
        .collect();
    match named.as_slice() {
        [one] => Ok(one),
        [] => {
            let unread = if more {
                format!(" (Proofkin reads only the first {MAX_PAGES} pages of them)")
            } else {
                String::new()
            };
            bail!("no {what} named \"{given}\" among {among}{unread}")
        }
        several => {
            let ids: Vec<&str> = several.iter().map(|item| item.id.as_str()).collect();
            bail!(
                "{} of {among} are named \"{given}\"; give the ID of the {what} you mean \
                 instead: {}",
                several.len(),
                ids.join(", ")
            )
        }
    }
}

/// Whether `id` can be a team's ID: a GUID's letters, digits and dashes.
pub(crate) fn team_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_CHARS
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Whether `id` can be a channel's ID, like `19:...@thread.tacv2`.
pub(crate) fn channel_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_CHARS
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ":@._-=".contains(c))
}

/// Whether two IDs are the same, ignoring the case of their letters.
pub(super) fn same_id(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// Whether two team or channel names are the same: on one line, compared without case.
pub(super) fn same_name(a: &str, b: &str) -> bool {
    clean(a).to_lowercase() == clean(b).to_lowercase()
}

/// `text` as a name is kept and shown: on one line, without control or invisible characters,
/// cut to [`MAX_NAME_CHARS`].
pub(super) fn clean(text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|&c| !invisible(c))
        .collect();
    cut(&one_line(&text), MAX_NAME_CHARS)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::workiq::client::{
        Class, FixedToken, Incoming, Outgoing, RequestIds, Sleeper, Transport, WorkIqError,
        WorkIqErrorKind,
    };

    /// What Work IQ gives besides the IDs and names: nothing may keep or log it.
    const PRIVATE: &str = "PRIVATE-TEXT the payments team's plans for the March release";
    const PAYMENTS: &str = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
    const PLATFORM: &str = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";
    const RELEASES: &str = "19:releases0a1b2c@thread.tacv2";
    const GENERAL: &str = "19:general3d4e5f@thread.tacv2";

    /// Microsoft Graph's entity for a page: `items` and, if given, the next page's link.
    fn page(items: Value, next: Option<&str>) -> Value {
        let mut data = json!({ "value": items });
        if let Some(next) = next {
            data["@odata.nextLink"] = json!(format!("https://graph.microsoft.com/v1.0{next}"));
        }
        json!({ "statusCode": 200, "data": data })
    }

    /// A team or channel as Microsoft Graph gives it, with more than its ID and name.
    fn item(id: &str, name: &str) -> Value {
        json!({
            "id": id,
            "displayName": name,
            "description": PRIVATE,
            "email": "payments@contoso.com",
            "webUrl": format!("https://teams.microsoft.com/l/{PRIVATE}"),
        })
    }

    /// Work IQ answering each `fetch` of a path with its entity in `pages` (404 for others), or
    /// failing with its error, recording the paths fetched.
    struct FakeWorkIq {
        pages: HashMap<String, Result<Value, WorkIqError>>,
        fetched: Mutex<Vec<String>>,
    }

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
            let result = match message["method"].as_str().unwrap() {
                "initialize" | "notifications/initialized" => json!({}),
                "tools/list" => json!({ "tools": [{ "name": "fetch" }] }),
                "tools/call" => {
                    assert_eq!(message["params"]["name"], "fetch");
                    let urls = message["params"]["arguments"]["entityUrls"]
                        .as_array()
                        .unwrap();
                    assert_eq!(urls.len(), 1);
                    let url = urls[0].as_str().unwrap().to_owned();
                    self.fetched.lock().unwrap().push(url.clone());
                    let missing = json!({ "statusCode": 404, "data": { "error": PRIVATE } });
                    let entity = self.pages.get(&url).cloned().unwrap_or(Ok(missing))?;
                    answered(json!({ "results": [entity] }))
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

    /// Alice's profile, and a client of fake Work IQ giving `pages`, on a stand-in budget of
    /// `budget` calls a day.
    struct Alice {
        _root: tempfile::TempDir,
        profile: Profile,
        work_iq: Arc<FakeWorkIq>,
        client: Client,
    }

    impl Alice {
        fn new(pages: Vec<(String, Result<Value, WorkIqError>)>, budget: u32) -> Self {
            let root = tempfile::tempdir().unwrap();
            let profile = Profile::open_in(root.path(), "alice").unwrap();
            let work_iq = Arc::new(FakeWorkIq {
                pages: pages.into_iter().collect(),
                fetched: Mutex::new(Vec::new()),
            });
            let audit = Audit::for_profile(&profile).with_standin_budget(budget);
            let tokens = Arc::new(FixedToken("token".to_owned()));
            let client = Client::with_transport(work_iq.clone(), tokens)
                .with_audit(Arc::new(audit))
                .with_sleeper(Arc::new(NoWait));
            Self {
                _root: root,
                profile,
                work_iq,
                client,
            }
        }

        fn fetched(&self) -> Vec<String> {
            std::mem::take(&mut *self.work_iq.fetched.lock().unwrap())
        }

        /// The purpose and outcome of each call in the profile's audit file.
        fn audited(&self) -> Vec<(String, String)> {
            let path = self.profile.dir.join(crate::workiq::audit::FILE);
            crate::workiq::audit::read(&path)
                .unwrap()
                .into_iter()
                .map(|entry| (entry.purpose, entry.outcome))
                .collect()
        }

        /// Every file in the profile's folder, as text.
        fn files(&self) -> String {
            let mut text = String::new();
            for entry in std::fs::read_dir(&self.profile.dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_file() {
                    text.push_str(&std::fs::read_to_string(path).unwrap_or_default());
                }
            }
            text
        }
    }

    /// Alice's teams on two pages, Payments and Platform (whose name has an invisible
    /// character and a line break), and the Payments team's channels.
    fn teams_and_channels() -> Vec<(String, Result<Value, WorkIqError>)> {
        let second = "/me/joinedTeams?$skiptoken=page2";
        let platform = "Platform\u{200b}\n  team";
        vec![
            (
                JOINED_TEAMS.to_owned(),
                Ok(page(json!([item(PAYMENTS, "Payments")]), Some(second))),
            ),
            (
                second.to_owned(),
                Ok(page(json!([item(PLATFORM, platform)]), None)),
            ),
            (
                channels_of(PAYMENTS),
                Ok(page(
                    json!([item(GENERAL, "General"), item(RELEASES, "Releases")]),
                    None,
                )),
            ),
            (
                channels_of(PLATFORM),
                Ok(page(json!([item(GENERAL, "General")]), None)),
            ),
        ]
    }

    /// `channel add` finds the team among the owner's teams, on every page, and the channel
    /// among the team's, by their names whatever their case and spacing, and keeps their names
    /// as Teams shows them and their IDs, and nothing else Work IQ gave: neither the profile's
    /// files nor its audit file hold any of it. A team or channel given by its ID is found
    /// too.
    #[tokio::test]
    async fn a_channel_is_resolved_by_its_team_and_channel_names_and_kept_with_their_ids() {
        let alice = Alice::new(teams_and_channels(), 600);

        let found = resolve(&alice.client, "  payments ", "RELEASES")
            .await
            .unwrap();
        let expected = Channel {
            team: "Payments".to_owned(),
            team_id: Some(PAYMENTS.to_owned()),
            channel: "Releases".to_owned(),
            channel_id: Some(RELEASES.to_owned()),
            ..Channel::default()
        };
        assert_eq!(found, expected);
        let fetched = [
            JOINED_TEAMS.to_owned(),
            "/me/joinedTeams?$skiptoken=page2".to_owned(),
            channels_of(PAYMENTS),
        ];
        assert_eq!(alice.fetched(), fetched);

        let platform = resolve(&alice.client, "platform team", GENERAL)
            .await
            .unwrap();
        assert_eq!(platform.team, "Platform team");
        assert_eq!(platform.team_id.as_deref(), Some(PLATFORM));
        assert_eq!(platform.channel, "General");
        let by_ids = resolve(&alice.client, PAYMENTS, RELEASES).await.unwrap();
        assert_eq!(by_ids, expected);

        StandIn::update_channels(&alice.profile.standin_path(), |standin| {
            standin.add_channel(found);
            standin.add_channel(platform);
            Ok(())
        })
        .unwrap();
        let saved = StandIn::load(&alice.profile.standin_path()).unwrap();
        assert_eq!(saved.channels.len(), 2);
        let practicing = Channel {
            status: Some(PlaceStatus::Practice),
            ..expected
        };
        assert_eq!(
            saved.channels[0], practicing,
            "a channel added starts in practice"
        );
        let audited = alice.audited();
        assert_eq!(audited.len(), 9, "{audited:?}");
        let files = alice.files();
        assert!(files.contains(RELEASES), "{files}");
        for kept in ["PRIVATE", "payments@contoso.com", "teams.microsoft.com"] {
            assert!(!files.contains(kept), "{kept} was kept: {files}");
        }
    }

    /// [`add`], which `proofkin standin channel add` and the Inbox settings' Add to the
    /// stand-in share, looks the channel up and saves it in the stand-in, in practice, saying it
    /// added it, with take-a-message replies only while its readers can't be checked; added
    /// again, it replaces the one saved, keeping its status, and says so. A channel it can't
    /// find changes nothing.
    #[tokio::test]
    async fn adding_a_channel_looks_it_up_saves_it_once_and_says_whether_it_replaced_one() {
        let alice = Alice::new(teams_and_channels(), 600);
        let path = alice.profile.standin_path();

        let added = add(&alice.profile, &alice.client, "payments", "releases", None)
            .await
            .unwrap();
        assert!(!added.replaced);
        assert_eq!(added.channel.team_id.as_deref(), Some(PAYMENTS));
        assert_eq!(added.channel.channel_id.as_deref(), Some(RELEASES));
        assert_eq!(added.channel.status, Some(PlaceStatus::Practice));
        assert!(added.shown.contains("Payments"), "{}", added.shown);
        assert!(added.shown.contains("Releases"), "{}", added.shown);
        let why = added.take_messages_only.as_deref().unwrap_or_default();
        assert!(
            why.starts_with("Questions there get only take-a-message replies"),
            "{why}"
        );
        let saved = StandIn::load(&path).unwrap();
        assert_eq!(saved.channels, std::slice::from_ref(&added.channel));

        let again = add(&alice.profile, &alice.client, PAYMENTS, RELEASES, None)
            .await
            .unwrap();
        assert!(again.replaced);
        assert_eq!(again.channel, added.channel);
        assert_eq!(StandIn::load(&path).unwrap().channels.len(), 1);

        let error = add(&alice.profile, &alice.client, "payments", "nowhere", None)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("nowhere"), "{error:#}");
        assert_eq!(StandIn::load(&path).unwrap(), saved);
    }

    /// `channel add` refuses, saying why in Proofkin's words and never Work IQ's: an empty
    /// name; a team the owner isn't a member of; a name two teams have, giving their IDs (and
    /// then the ID picks one); a channel the team doesn't have; an item whose ID isn't a Teams
    /// ID; and a failed read, by its status or by the tenant's policy.
    #[tokio::test]
    async fn a_team_or_channel_it_cannot_find_or_tell_apart_is_refused_saying_why() {
        const OTHER: &str = "0a0b0c0d-1e1f-4a4b-8c8d-9e9f0a0b0c0d";
        let teams = json!([
            item(PAYMENTS, "Payments"),
            item(OTHER, "payments"),
            item("../me", "Sneaky"),
            item(PLATFORM, "Platform"),
        ]);
        let channels = json!([item("../../users", "Releases"), item(GENERAL, "General")]);
        let refused = json!({ "statusCode": 403, "data": { "error": PRIVATE } });
        let alice = Alice::new(
            vec![
                (JOINED_TEAMS.to_owned(), Ok(page(teams, None))),
                (channels_of(PAYMENTS), Ok(page(channels, None))),
                (channels_of(PLATFORM), Ok(refused)),
            ],
            600,
        );
        let error = |result: Result<Channel>| format!("{:#}", result.unwrap_err());

        let empty = error(resolve(&alice.client, " ", "Releases").await);
        assert_eq!(empty, "give the team's name, as Teams shows it, or its ID");
        let empty = error(resolve(&alice.client, "Payments", "").await);
        assert_eq!(
            empty,
            "give the channel's name, as Teams shows it, or its ID"
        );
        assert_eq!(alice.fetched(), Vec::<String>::new());

        let missing = error(resolve(&alice.client, "Marketing", "General").await);
        let among = "among the teams you are a member of";
        assert_eq!(missing, format!("no team named \"Marketing\" {among}"));
        let sneaky = error(resolve(&alice.client, "Sneaky", "General").await);
        assert_eq!(sneaky, format!("no team named \"Sneaky\" {among}"));

        let twice = error(resolve(&alice.client, "PAYMENTS", "General").await);
        assert_eq!(
            twice,
            format!(
                "2 of the teams you are a member of are named \"PAYMENTS\"; give the ID of the \
                 team you mean instead: {PAYMENTS}, {OTHER}"
            )
        );
        let picked = resolve(&alice.client, PAYMENTS, "general").await.unwrap();
        assert_eq!(picked.channel_id.as_deref(), Some(GENERAL));

        let no_channel = error(resolve(&alice.client, PAYMENTS, "Releases").await);
        assert_eq!(
            no_channel,
            "no channel named \"Releases\" among the channels of the team \"Payments\""
        );
        let failed = error(resolve(&alice.client, "Platform", "General").await);
        assert_eq!(
            failed,
            "couldn't read the channels of the team \"Platform\" through Work IQ: Work IQ \
             answered 403"
        );

        let policy = WorkIqError::new(
            WorkIqErrorKind::Http(403),
            Class::DeniedByPolicy,
            format!("the server answered 403 Forbidden: {PRIVATE}"),
            RequestIds::default(),
        );
        let denied = Alice::new(vec![(JOINED_TEAMS.to_owned(), Err(policy))], 600);
        let error = error(resolve(&denied.client, "Payments", "General").await);
        assert_eq!(
            error,
            "couldn't read the teams you are a member of through Work IQ: a policy denies the \
             call"
        );
        for files in [alice.files(), denied.files()] {
            assert!(!files.contains("PRIVATE"), "{files}");
        }
    }

    /// The lookups go through Work IQ as the stand-in's own calls: the audit file records them
    /// with the purpose `stand-in`, and once its daily budget is used up, `channel add` sends
    /// no call and says so.
    #[tokio::test]
    async fn the_lookups_count_toward_the_stand_ins_own_daily_work_iq_budget() {
        let pages = vec![
            (
                JOINED_TEAMS.to_owned(),
                Ok(page(json!([item(PAYMENTS, "Payments")]), None)),
            ),
            (
                channels_of(PAYMENTS),
                Ok(page(json!([item(RELEASES, "Releases")]), None)),
            ),
        ];
        let alice = Alice::new(pages, 3);

        resolve(&alice.client, "Payments", "Releases")
            .await
            .unwrap();
        assert_eq!(alice.fetched().len(), 2);
        let error = resolve(&alice.client, "Payments", "Releases")
            .await
            .unwrap_err();
        assert_eq!(
            format!("{error:#}"),
            "couldn't read the channels of the team \"Payments\" through Work IQ: the \
             stand-in's daily Work IQ budget is used up"
        );
        assert_eq!(alice.fetched().len(), 1, "a call was sent over the budget");
        let stand_in = |outcome: &str| ("stand-in".to_owned(), outcome.to_owned());
        let expected = [
            stand_in("ok"),
            stand_in("ok"),
            stand_in("ok"),
            stand_in("refused"),
        ];
        assert_eq!(alice.audited(), expected);
    }

    /// Adding a channel watches it once: adding it again, by the same IDs or the same names
    /// whatever their case, replaces it, keeping its place and the fields this version doesn't
    /// know. Removing goes by names or IDs, and refuses a channel it doesn't watch. `show`
    /// and `channel list` give the channels, and say which weren't looked up yet and that the
    /// agent reads those looked up while the owner is away.
    #[test]
    fn channels_are_added_once_replaced_removed_and_listed() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "alice").unwrap();
        let resolved = |team: &str, team_id: &str, channel: &str, channel_id: &str| Channel {
            team: team.to_owned(),
            team_id: Some(team_id.to_owned()),
            channel: channel.to_owned(),
            channel_id: Some(channel_id.to_owned()),
            ..Channel::default()
        };
        let mut by_hand: Channel = serde_json::from_value(json!({
            "team": "Payments", "channel": "Releases", "note": "for the March release"
        }))
        .unwrap();
        let mut standin = StandIn::default();
        let empty = "profile 'alice': the stand-in watches no Teams channels; to add one: \
                     proofkin standin channel add <team> <channel> --profile alice\n";
        assert_eq!(standin.describe_channel_list(&profile), empty);
        assert_eq!(standin.describe_channels(), "none");

        assert!(!standin.add_channel(by_hand.clone()));
        let general = resolved("Platform", PLATFORM, "General", GENERAL);
        assert!(!standin.add_channel(general.clone()));
        assert_eq!(
            standin.describe_channels(),
            format!(
                "Payments / Releases (not looked up yet), Platform / General; {READ_WHILE_AWAY}"
            )
        );
        let releases = resolved("payments", PAYMENTS, "releases", RELEASES);
        assert!(standin.add_channel(releases.clone()));
        let renamed = resolved("Payments team", PAYMENTS, "Releases", RELEASES);
        assert!(standin.add_channel(renamed.clone()));
        // Each starts in practice, and keeps it when looked up again.
        let practicing = |channel: Channel| Channel {
            status: Some(PlaceStatus::Practice),
            ..channel
        };
        by_hand = practicing(renamed);
        by_hand
            .other
            .insert("note".into(), json!("for the March release"));
        let general = practicing(general);
        assert_eq!(standin.channels, [by_hand.clone(), general.clone()]);
        assert_eq!(
            standin.describe_channel_list(&profile),
            format!(
                "profile 'alice': the stand-in watches 2 Teams channels for @mentions of you; \
                 {READ_WHILE_AWAY}\n  Payments team / Releases: team {PAYMENTS}, channel \
                 {RELEASES}\n  Platform / General: team {PLATFORM}, channel {GENERAL}\n"
            )
        );

        let error = standin.remove_channel("Payments", "General").unwrap_err();
        assert_eq!(
            error.to_string(),
            "the stand-in watches no channel \"General\" of the team \"Payments\" (see proofkin \
             standin channel list)"
        );
        assert_eq!(
            standin.remove_channel(PLATFORM, " general ").unwrap(),
            general
        );
        assert_eq!(
            standin.remove_channel("payments TEAM", RELEASES).unwrap(),
            by_hand
        );
        assert!(standin.channels.is_empty());

        let unresolved = Channel {
            team: "Payments".into(),
            channel: "Releases".into(),
            ..Channel::default()
        };
        standin.add_channel(unresolved);
        assert_eq!(
            standin.describe_channel_list(&profile),
            format!(
                "profile 'alice': the stand-in watches 1 Teams channel for @mentions of you; \
                 {READ_WHILE_AWAY}\n  Payments / Releases: not looked up yet; to look it up: \
                 proofkin standin channel add \"Payments\" \"Releases\" --profile alice\n"
            )
        );
    }
}
