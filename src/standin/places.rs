//! The owner's group chats, meeting chats, teams and channels, listed through Work IQ for the
//! web UI to pick where the stand-in listens (see [`super::listening`]), each with a search
//! that keeps those whose name holds it, whatever its case, or whose ID it is.
//!
//! Each listing fetches on the stand-in's own daily Work IQ budget, following
//! `@odata.nextLink` for at most [`MAX_PAGES`] fetches, and says whether pages were left
//! unread: the chats with their members ([`CHATS_WITH_MEMBERS`]), of which it keeps the group
//! and meeting chats; the teams the owner is a member of ([`JOINED_TEAMS`]); and a team's
//! channels ([`channels_of`]), once the team is among the owner's. What Work IQ gives is
//! untrusted data: only each one's ID, its name (on one line, without control or invisible
//! characters, cut to [`channels::MAX_NAME_CHARS`]) and a chat's kind are kept, an item whose
//! ID isn't a Teams ID is left out, and nothing is saved: the owner saves what they pick with
//! the listening settings.
//!
//! Each channel listed, and each `proofkin standin channel add` looks up, also says whether
//! people outside the owner's organization can read it, or may ([`outsiders`]), as the
//! stand-in checks it before answering there (see [`audience::channel`]; a team's channels
//! listed are checked together, see [`audience::channels`]): if so, questions there get only
//! take-a-message replies ([`take_messages_only`]).

use std::collections::HashSet;

use anyhow::{Result, bail, ensure};
use serde::Serialize;
use serde_json::Value;

use super::audience::{self, Outside, Outsiders};
use super::channels::{
    self, Channel, JOINED_TEAMS, channel_id_ok, channels_of, list, pages, same_id, team_id_ok,
};
use super::chats::{MAX_PAGES, str_of};
use super::listening::{ChatType, chat_id_ok, not_a_team_id};
use crate::profile::Profile;
use crate::workiq::audit::{CallContext, Purpose};
use crate::workiq::client::Client;

/// The owner's chats, each with its members, which name a chat without a topic.
pub const CHATS_WITH_MEMBERS: &str = "/me/chats?$expand=members";

/// A group or meeting chat of the owner's: its ID, its name (its topic, or else its other
/// members' names), and its kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FoundChat {
    pub id: String,
    pub name: String,
    pub kind: ChatType,
}

/// A team the owner is a member of: its ID and name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FoundTeam {
    pub id: String,
    pub name: String,
}

/// What a listing found: the items the search kept, in the order Work IQ gave them, and
/// whether pages of them were left unread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found<T> {
    pub items: Vec<T>,
    pub more: bool,
}

/// The owner's `text` to search for, trimmed: one line of at most
/// [`channels::MAX_NAME_CHARS`] characters; empty keeps everything.
pub fn search(text: &str) -> Result<String> {
    let text = text.trim();
    let most = channels::MAX_NAME_CHARS;
    ensure!(
        text.chars().count() <= most && !text.chars().any(char::is_control),
        "a search is one line of at most {most} characters"
    );
    Ok(text.to_owned())
}

/// Whether the search `search` keeps the item named `name` with the ID `id`.
fn kept(search: &str, name: &str, id: &str) -> bool {
    let name = name.to_lowercase();
    search.is_empty() || name.contains(&search.to_lowercase()) || same_id(id, search)
}

/// Why pages were left unread, for an error.
fn unread(more: bool) -> String {
    if more {
        format!(" (Proofkin reads only the first {MAX_PAGES} pages of them)")
    } else {
        String::new()
    }
}

/// The owner's group and meeting chats the search `search` keeps, through `client`, each
/// named by its topic, or else by its members but the owner (whose address is `owner`).
pub async fn chats(client: &Client, owner: &str, search: &str) -> Result<Found<FoundChat>> {
    let (items, more) = pages(client, CHATS_WITH_MEMBERS, "your chats").await?;
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for item in &items {
        let kind = match str_of(item, "chatType") {
            Some(kind) if kind.eq_ignore_ascii_case("group") => ChatType::Group,
            Some(kind) if kind.eq_ignore_ascii_case("meeting") => ChatType::Meeting,
            _ => continue,
        };
        let Some(id) = str_of(item, "id").filter(|id| chat_id_ok(id)) else {
            continue;
        };
        if !seen.insert(id.to_ascii_lowercase()) {
            continue;
        }
        let mut name = chat_name(item, owner);
        if name.is_empty() {
            name = id.to_owned();
        }
        if kept(search, &name, id) {
            found.push(FoundChat {
                id: id.to_owned(),
                name,
                kind,
            });
        }
    }
    Ok(Found { items: found, more })
}

/// The name of the chat `item`: its topic, or else its members' names but the owner's (whose
/// address is `owner`), on one line.
fn chat_name(item: &Value, owner: &str) -> String {
    let topic = channels::clean(str_of(item, "topic").unwrap_or_default());
    if !topic.is_empty() {
        return topic;
    }
    let members = item.get("members").and_then(Value::as_array);
    let names: Vec<String> = members
        .into_iter()
        .flatten()
        .filter(|member| !is_owner(member, owner))
        .filter_map(|member| str_of(member, "displayName"))
        .map(channels::clean)
        .filter(|name| !name.is_empty())
        .collect();
    channels::clean(&names.join(", "))
}

/// Whether the chat member `member` is the owner, whose address is `owner`.
fn is_owner(member: &Value, owner: &str) -> bool {
    let email = str_of(member, "email").unwrap_or_default();
    !owner.is_empty() && email.eq_ignore_ascii_case(owner)
}

/// The teams the owner is a member of that the search `search` keeps, through `client`.
pub async fn teams(client: &Client, search: &str) -> Result<Found<FoundTeam>> {
    let among = "the teams you are a member of";
    let (teams, more) = list(client, JOINED_TEAMS, among, team_id_ok).await?;
    let items = teams
        .into_iter()
        .filter(|team| kept(search, &team.name, &team.id))
        .map(|team| FoundTeam {
            id: team.id,
            name: team.name,
        })
        .collect();
    Ok(Found { items, more })
}

/// A channel of a team of the owner's, as the stand-in watches it, and why people outside the
/// owner's organization can read it, or may (see [`outsiders`]): none when only people in it
/// can.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundChannel {
    pub channel: Channel,
    pub outside: Option<Outside>,
}

/// Why people outside the organization of `profile`'s owner can read the channel `channel` of
/// the team `team` (their IDs), or may, read through `client` on the stand-in's own daily Work
/// IQ budget as the stand-in reads it before answering there (see [`audience::channel`]); none
/// when everyone who can is in it. Without the owner's tenant, or when a read fails, they may.
pub async fn outsiders(
    client: &Client,
    profile: &Profile,
    team: &str,
    channel: &str,
) -> Option<Outside> {
    let Some(tenant) = audience::tenant(profile) else {
        return Some(Outside::Unknown);
    };
    let context = CallContext::local(Purpose::StandIn);
    audience::channel(client, &context, team, channel, &tenant).await
}

/// [`outsiders`] for each of the channels `channels` of the team `team`, read together (see
/// [`audience::channels`]): listing a team costs a few calls, not a few for each channel.
async fn outsiders_of(
    client: &Client,
    profile: &Profile,
    team: &str,
    channels: &[&str],
) -> Vec<Option<Outside>> {
    let Some(tenant) = audience::tenant(profile) else {
        return vec![Some(Outside::Unknown); channels.len()];
    };
    audience::channels(client, team, channels, &tenant).await
}

/// What `proofkin standin channel add` and the Where it listens tab say of a channel that
/// people outside the owner's organization can read, or may, for the reason `why`.
pub fn take_messages_only(why: Outside) -> String {
    format!(
        "Questions there get only take-a-message replies: {}.",
        Outsiders::Channel(why).describe()
    )
}

/// The channels the search `search` keeps of the team whose ID is `team`, through `client`,
/// as the stand-in watches them: with the team's and the channel's names and IDs, and whether
/// people outside the organization of `profile`'s owner can read each (see [`outsiders`]),
/// read for them all together. Refuses a team the owner isn't a member of.
pub async fn channels(
    client: &Client,
    profile: &Profile,
    team: &str,
    search: &str,
) -> Result<Found<FoundChannel>> {
    let team = team.trim();
    if !team_id_ok(team) {
        return Err(not_a_team_id(team));
    }
    let among = "the teams you are a member of";
    let (teams, more) = list(client, JOINED_TEAMS, among, team_id_ok).await?;
    let Some(found) = teams.into_iter().find(|found| same_id(&found.id, team)) else {
        bail!("no team with the ID {team} among {among}{}", unread(more));
    };
    let what = format!("the channels of the team \"{}\"", found.name);
    let path = channels_of(&found.id);
    let (listed, more) = list(client, &path, &what, channel_id_ok).await?;
    let listed: Vec<_> = listed
        .into_iter()
        .filter(|channel| kept(search, &channel.name, &channel.id))
        .collect();
    let ids: Vec<&str> = listed.iter().map(|channel| channel.id.as_str()).collect();
    let outside = outsiders_of(client, profile, &found.id, &ids).await;
    let items = listed
        .into_iter()
        .zip(outside)
        .map(|(channel, outside)| FoundChannel {
            channel: Channel {
                team: found.name.clone(),
                team_id: Some(found.id.clone()),
                channel: channel.name,
                channel_id: Some(channel.id),
                ..Channel::default()
            },
            outside,
        })
        .collect();
    Ok(Found { items, more })
}
