//! The Inbox's Teams source, through the stand-in's watcher's reads (see
//! [`crate::standin::chats`] and [`crate::standin::channels`]), on the stand-in's daily Work IQ
//! budget: what people in the owner's organization ask them in Teams.
//!
//! - Chats: the owner's chat list, newest first ([`CHATS`]), is one call; when no chat's last
//!   message is newer than its checkpoint, the look ends there. Otherwise the messages of at
//!   most [`MAX_CHATS`] chats with something new are read in one batched `fetch`, and a new
//!   message counts in a 1:1 chat, in a chat the owner listed for the stand-in, or where it
//!   @mentions the owner. Each chat's checkpoint is the newest message read there.
//! - Channels: the channels the owner listed for the stand-in, and those of the repositories
//!   on for the Inbox (see [`crate::inbox::ChannelRef`]), at most [`MAX_CHANNELS`]: each is read
//!   by its delta link, as the watcher reads a channel, one call each; every new message and
//!   reply there counts. The replies of the threads that changed are read in one batched
//!   `fetch`.
//!
//! Only messages from people in the owner's organization count: a user of the owner's tenant
//! (see [`crate::standin::audience::tenant`]), never a bot, a guest from another tenant or the
//! owner, nor another stand-in's reply. The first look starts from then: nothing older is read.
//! A message of the owner's in a chat, or a reply of theirs in a thread, answers what was asked
//! there before it (see [`crate::inbox::Requests::answered`]).
//!
//! A message that @mentions the owner asks them directly, and so does any message in their 1:1
//! chat (see [`Ask`]); other messages in listed chats and channels, and replies, are chatter
//! unless they mention the owner.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Answered, Look, Meter, OnRepo, Stop, call_function, fetch, secs, text_of};
use crate::inbox::{Arrived, Ask, Sender};
use crate::standin::channels::{self, Checkpoint as ChannelCheckpoint};
use crate::standin::chats::{self, ME, graph_link, names, time_of, values};
use crate::standin::listening::Mode;
use crate::standin::{StandIn, stand_in_label};
use crate::workiq::changes::html_text;
use crate::workiq::client::Client;

/// The owner's chats, with their last message's preview, newest first: the first page tells
/// whether anything is new.
pub const CHATS: &str = "/me/chats?$expand=lastMessagePreview&$orderby=lastMessagePreview/\
                         createdDateTime%20desc&$top=50";
/// The most chats whose messages one look reads.
pub const MAX_CHATS: usize = 20;
/// The most channels one look reads.
pub const MAX_CHANNELS: usize = 10;
/// The most threads whose replies one look reads.
const MAX_THREADS: usize = 20;
/// The longest chat, team, channel or message ID used in a path, in characters.
const MAX_ID_CHARS: usize = 200;
/// The longest delta or next link kept, in characters.
const MAX_LINK_CHARS: usize = 4096;
/// Why Teams can't be read without the owner's tenant.
const NO_TENANT: &str = "Proofkin doesn't know your organization's Microsoft 365 tenant, which \
                         tells who is in your organization; sign in to Work IQ again (proofkin \
                         auth login workiq)";
const UNREADABLE: &str = "Proofkin couldn't read your Teams chats in Work IQ's answer";

/// What the Teams source keeps between looks: IDs, times and links only, never a message.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Checkpoint {
    /// The owner's Teams user ID, once read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// When it first looked, in milliseconds since the Unix epoch: nothing older is read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    /// The newest message read in each chat of the chat list's first page, by the chat's ID.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub chats: BTreeMap<String, i64>,
    /// Each channel's delta link and newest message read, by the channel's ID.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub channels: BTreeMap<String, ChannelCheckpoint>,
}

/// The places the owner listed, where every new message from their organization counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Places {
    /// The chats the owner listed for the stand-in, by ID.
    pub chats: BTreeSet<String>,
    /// The channels listed for the stand-in, then those of the repositories on for the Inbox,
    /// each once, by their team's ID and their own.
    pub channels: Vec<(String, String)>,
    /// The names the owner listed chats by, by their IDs in lower case.
    pub chat_names: BTreeMap<String, String>,
    /// Each of [`Places::channels`] in words, as the owner reads it, by its ID in lower case.
    pub channel_names: BTreeMap<String, String>,
}

impl Places {
    /// The places `standin` lists (not those it is off in), and the channels of `repos` whose
    /// IDs are known, or that the stand-in has looked up (see
    /// [`crate::inbox::ChannelRef::ids`]), with the names they are known by.
    pub fn of(standin: &StandIn, repos: &[OnRepo]) -> Self {
        let chats = standin
            .chats
            .iter()
            .filter(|chat| chat.mode != Mode::Off && id_ok(&chat.id))
            .map(|chat| chat.id.clone())
            .collect();
        let chat_names = standin
            .chats
            .iter()
            .filter(|chat| !chat.name.trim().is_empty())
            .map(|chat| (chat.id.trim().to_ascii_lowercase(), chat.name.clone()))
            .collect();
        let listed = standin
            .channels
            .iter()
            .filter(|channel| channel.mode != Mode::Off)
            .filter_map(|channel| Some((channel.team_id.clone()?, channel.channel_id.clone()?)));
        let about: Vec<(&crate::inbox::ChannelRef, (String, String))> = repos
            .iter()
            .flat_map(|(settings, _)| &settings.channels)
            .filter_map(|channel| Some((channel, channel.ids(&standin.channels)?)))
            .collect();
        let mut channels: Vec<(String, String)> = Vec::new();
        for (team, channel) in listed.chain(about.iter().map(|(_, ids)| ids.clone())) {
            let known = channels.iter().any(|(_, id)| id == &channel);
            if id_ok(&team) && id_ok(&channel) && !known {
                channels.push((team, channel));
            }
        }
        let mut channel_names = BTreeMap::new();
        for (team, channel) in &channels {
            let named = names::channel(standin, team, channel).or_else(|| {
                about
                    .iter()
                    .filter(|(_, ids)| &ids.1 == channel)
                    .find_map(|(about, _)| names::in_team(&about.team, &about.channel))
            });
            if let Some(name) = named {
                channel_names.insert(channel.trim().to_ascii_lowercase(), name);
            }
        }
        Self {
            chats,
            channels,
            chat_names,
            channel_names,
        }
    }

    /// The channel `channel` in words, if it has a name.
    fn channel_name(&self, channel: &str) -> Option<String> {
        let id = channel.trim().to_ascii_lowercase();
        self.channel_names.get(&id).cloned()
    }
}

/// Whether `id` can go in a Microsoft Graph path: one word, without a path's or a query's
/// separators.
fn id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.chars().count() <= MAX_ID_CHARS
        && !id
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "/\\?#&%".contains(c))
}

/// A chat with something new since its checkpoint.
struct Chat<'a> {
    id: &'a str,
    kind: &'a str,
    topic: &'a str,
    /// What the chat list says of it, which names it (see [`names::inbox_chat`]).
    listing: &'a Value,
    /// Its checkpoint: what is newer is new.
    floor: i64,
}

/// A thread of a channel that changed, whose replies are read.
struct Thread<'a> {
    team: &'a str,
    channel: &'a str,
    root: String,
    floor: i64,
}

/// Reads what is new in Teams since `old` at `now` (milliseconds since the Unix epoch),
/// through `client`, each call taken from `meter`, in the places `places` lists, from people
/// of the tenant `tenant` (see the module's documentation). A chat or channel Microsoft
/// Graph doesn't give keeps its checkpoint, and doesn't stop the others.
pub async fn look(
    client: &Client,
    meter: &mut Meter<'_>,
    old: &Checkpoint,
    places: &Places,
    tenant: Option<&str>,
    now: i64,
) -> Result<Look<Checkpoint>, Stop> {
    let tenant = tenant.ok_or_else(|| Stop::failed(NO_TENANT))?;
    let mut look = Look {
        next: old.clone(),
        ..Look::default()
    };
    let since = *look.next.since.get_or_insert(now);
    let asked: Vec<&str> = match old.owner {
        Some(_) => vec![CHATS],
        None => vec![CHATS, ME],
    };
    meter.take()?;
    let got = fetch(client, &asked).await?;
    if let Some(me) = got.get(1) {
        let id = me.as_ref().ok().map(|me| text_of(me, "id"));
        let id = id
            .filter(|id| id_ok(id))
            .ok_or_else(|| Stop::failed("Work IQ didn't give your Teams user ID"))?;
        look.next.owner = Some(id.to_owned());
    }
    let owner = look.next.owner.clone().unwrap_or_default();
    let reader = Reader {
        owner: &owner,
        tenant,
    };
    let list = match got.first() {
        Some(Ok(list)) => list,
        Some(Err(status)) => {
            return Err(Stop::failed(format!(
                "Microsoft Graph answered {status} for your Teams chats"
            )));
        }
        None => return Err(Stop::failed(UNREADABLE)),
    };
    let listed = values(list).map_err(|_| Stop::failed(UNREADABLE))?;
    let mut candidates: Vec<Chat> = Vec::new();
    let mut on_page = BTreeSet::new();
    for chat in listed {
        let id = text_of(chat, "id");
        if !id_ok(id) {
            continue;
        }
        on_page.insert(id.to_owned());
        let floor = old.chats.get(id).copied().unwrap_or(since).max(since);
        let preview = time_of(chat.pointer("/lastMessagePreview/createdDateTime"));
        if preview.is_some_and(|at| at > floor) && candidates.len() < MAX_CHATS {
            candidates.push(Chat {
                id,
                kind: text_of(chat, "chatType"),
                topic: text_of(chat, "topic"),
                listing: chat,
                floor,
            });
        }
    }
    look.next.chats.retain(|id, _| on_page.contains(id));
    if !candidates.is_empty() {
        let urls: Vec<String> = candidates
            .iter()
            .map(|chat| chats::messages(chat.id))
            .collect();
        let urls: Vec<&str> = urls.iter().map(String::as_str).collect();
        meter.take()?;
        let got = fetch(client, &urls).await?;
        let mut unread = 0;
        for (chat, data) in candidates.iter().zip(got) {
            let Some(messages) = data.ok().and_then(|data| values(&data).ok().cloned()) else {
                unread += 1;
                continue;
            };
            let listed = places.chats.contains(chat.id);
            let mut newest = chat.floor;
            for message in &messages {
                let Some(at) = time_of(message.get("createdDateTime")) else {
                    continue;
                };
                if at <= chat.floor {
                    continue;
                }
                newest = newest.max(at);
                if reader.by_owner(message) {
                    look.answered.push(Answered {
                        conversation: chat.id.to_owned(),
                        at: secs(at),
                    });
                    continue;
                }
                let heard = listed || chat.kind == "oneOnOne" || mentions(message, &owner);
                if !heard {
                    continue;
                }
                let id = format!("{}/{}", chat.id, text_of(message, "id"));
                if let Some(mut arrived) = reader.arrived(message, id, chat.id, chat.topic, at) {
                    let listed = places.chat_names.get(&chat.id.to_ascii_lowercase());
                    let sender = (arrived.sender.id.as_str(), arrived.sender.name.as_str());
                    let listed = listed.map(String::as_str);
                    arrived.place_name = names::inbox_chat(chat.listing, &owner, sender, listed);
                    if arrived.ask.is_none() && chat.kind == "oneOnOne" {
                        arrived.ask = Some(Ask::DirectMessage);
                    }
                    look.items.push(arrived);
                }
            }
            look.next.chats.insert(chat.id.to_owned(), newest);
        }
        if unread > 0 {
            look.problems.push(format!(
                "Microsoft Graph didn't give the messages of {unread} chat{}; they are read \
                 again at the next look",
                if unread == 1 { "" } else { "s" }
            ));
        }
    }
    let mut threads: Vec<Thread> = Vec::new();
    for (team, channel) in places.channels.iter().take(MAX_CHANNELS) {
        let was = old.channels.get(channel).cloned().unwrap_or_default();
        let floor = was.at.max(since);
        let path = channels::delta(team, channel);
        let url = was
            .link
            .clone()
            .unwrap_or_else(|| channels::first_delta(team, channel, floor));
        meter.take()?;
        let data = match call_function(client, &url).await? {
            Ok(data) => data,
            Err(status) => {
                // Microsoft Graph no longer takes the delta link: the next look starts over.
                if matches!(status, 400 | 404 | 410) && was.link.is_some() {
                    let restart = ChannelCheckpoint {
                        link: None,
                        at: was.at,
                    };
                    look.next.channels.insert(channel.clone(), restart);
                }
                look.problems.push(format!(
                    "Microsoft Graph answered {status} for a listed channel"
                ));
                continue;
            }
        };
        let Ok(messages) = values(&data) else {
            look.problems
                .push("Proofkin couldn't read a listed channel in Work IQ's answer".to_owned());
            continue;
        };
        let mut newest = floor;
        for message in messages {
            let root = text_of(message, "id");
            if !id_ok(root) {
                continue;
            }
            if let Some(at) = time_of(message.get("createdDateTime")).filter(|&at| at > floor) {
                newest = newest.max(at);
                let id = format!("{channel}/{root}");
                if let Some(mut arrived) = reader.arrived(message, id, channel, "", at) {
                    arrived.place_name = places.channel_name(channel);
                    look.items.push(arrived);
                }
            }
            let changed = time_of(message.get("lastModifiedDateTime")).is_some_and(|at| at > floor);
            if changed && threads.len() < MAX_THREADS {
                threads.push(Thread {
                    team,
                    channel,
                    root: root.to_owned(),
                    floor,
                });
            }
        }
        let next = graph_link(&data, "@odata.nextLink", &path);
        let link = next
            .clone()
            .or_else(|| graph_link(&data, "@odata.deltaLink", &path))
            .filter(|link| link.chars().count() <= MAX_LINK_CHARS);
        // While pages wait, the next look reads them from the same time.
        let at = if next.is_some() { was.at } else { newest };
        look.next
            .channels
            .insert(channel.clone(), ChannelCheckpoint { link, at });
    }
    look.next
        .channels
        .retain(|id, _| places.channels.iter().any(|(_, channel)| channel == id));
    if !threads.is_empty() {
        let urls: Vec<String> = threads
            .iter()
            .map(|thread| channels::replies(thread.team, thread.channel, &thread.root))
            .collect();
        let urls: Vec<&str> = urls.iter().map(String::as_str).collect();
        meter.take()?;
        let got = fetch(client, &urls).await?;
        for (thread, data) in threads.iter().zip(got) {
            let Some(replies) = data.ok().and_then(|data| values(&data).ok().cloned()) else {
                continue;
            };
            for reply in &replies {
                let Some(at) = time_of(reply.get("createdDateTime")) else {
                    continue;
                };
                if at <= thread.floor {
                    continue;
                }
                if let Some(checkpoint) = look.next.channels.get_mut(thread.channel) {
                    checkpoint.at = checkpoint.at.max(at);
                }
                if reader.by_owner(reply) {
                    look.answered.push(Answered {
                        conversation: format!("{}/{}", thread.channel, thread.root),
                        at: secs(at),
                    });
                    continue;
                }
                let id = format!(
                    "{}/{}/{}",
                    thread.channel,
                    thread.root,
                    text_of(reply, "id")
                );
                if let Some(mut arrived) = reader.arrived(reply, id, thread.channel, "", at) {
                    arrived.place_name = places.channel_name(thread.channel);
                    look.items.push(arrived);
                }
            }
        }
    }
    Ok(look)
}

/// Whether `message` @mentions the user `owner`.
fn mentions(message: &Value, owner: &str) -> bool {
    message
        .get("mentions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|mention| mention.pointer("/mentioned/user/id")?.as_str())
        .any(|id| id.trim().eq_ignore_ascii_case(owner))
}

/// Who the owner is and their organization's tenant, which tell whose messages count.
struct Reader<'a> {
    owner: &'a str,
    tenant: &'a str,
}

impl Reader<'_> {
    /// Whether the owner wrote `message`.
    fn by_owner(&self, message: &Value) -> bool {
        let id = message.pointer("/from/user/id").and_then(Value::as_str);
        !self.owner.is_empty() && id.is_some_and(|id| id.trim().eq_ignore_ascii_case(self.owner))
    }

    /// `message`, sent at `at` (milliseconds since the Unix epoch) in the chat or channel
    /// `place` named `subject`, as the Inbox's item `id`, if it counts: a message (not a
    /// system event), not deleted, with text, from a person of the owner's tenant other than
    /// the owner, not another stand-in's reply.
    fn arrived(
        &self,
        message: &Value,
        id: String,
        place: &str,
        subject: &str,
        at: i64,
    ) -> Option<Arrived> {
        if text_of(message, "messageType") != "message" {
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
        let sender = text_of(user, "id");
        if sender.is_empty() || sender.eq_ignore_ascii_case(self.owner) {
            return None;
        }
        let in_tenant = text_of(user, "tenantId").eq_ignore_ascii_case(self.tenant)
            && text_of(user, "userIdentityType") == "aadUser";
        if !in_tenant {
            return None;
        }
        let body = message.get("body")?;
        let content = text_of(body, "content");
        let text = if text_of(body, "contentType").eq_ignore_ascii_case("html") {
            html_text(content)
        } else {
            content.to_owned()
        };
        let text = text.trim();
        if text.is_empty() || stand_in_label(text).is_some() {
            return None;
        }
        let link = Some(text_of(message, "webUrl"))
            .filter(|link| link.starts_with("https://"))
            .map(str::to_owned);
        Some(Arrived {
            id,
            at: secs(at),
            sender: Sender {
                id: sender.to_owned(),
                name: text_of(user, "displayName").to_owned(),
            },
            place: place.to_owned(),
            place_name: None,
            link,
            subject: subject.to_owned(),
            text: text.to_owned(),
            refs: Vec::new(),
            account: None,
            cc_only: false,
            answered: false,
            ask: mentions(message, self.owner).then_some(Ask::Mention),
            standing_ask: None,
            conversation: None,
        })
    }
}
