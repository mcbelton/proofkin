//! Who can read what the stand-in posts in a group chat, a meeting chat or a watched channel,
//! besides the asker (issue #1785; see docs/stand-in.md). Rule 6 of the fixed rules answers
//! there only when everyone who can read it is in the owner's organization; otherwise the
//! question gets what an asker outside the organization gets (see
//! [`StandIn::judge`](super::StandIn::judge)): the take-a-message reply, posted only when the
//! owner's Outlook automatic replies allow everyone outside the organization.
//!
//! A chat's readers are its members, which come with the watcher's chat list
//! ([`super::chats::CHATS`]) when Work IQ gives them there, and are read on their own
//! ([`chat_members`]) when it doesn't. A channel's are its members: for a standard channel,
//! its team's ([`team_members`]); for a private or shared one, the channel's
//! ([`channel_members`]); and for a shared channel, also the teams it is shared with
//! ([`shared_with`]): a team of another organization makes it [`Outside::Shared`] without
//! reading that team's members, and of the organization's own teams, the members who can read
//! it are checked ([`allowed_members`]). [`channel`] checks a channel on its own, and
//! [`channels`] a team's channels together. Anyone from another tenant, with the guest role,
//! or with an identity type other than `aadUser` is outside the organization. When who can
//! read isn't known (Work IQ doesn't give the members, or the read fails), the chat or channel
//! counts as including people outside it.
//!
//! Each read is a Work IQ `fetch` on the stand-in's own daily budget (the profile's, for a
//! channel the owner chooses for [`crate::approval_messages`]), following `@odata.nextLink`
//! for at most [`MAX_PAGES`] fetches. What Work IQ gives is untrusted data.
//! Throttling, the budget and failures that stop every call skip the watcher's whole poll, as
//! for messages, so nothing is decided until the members are read. Only the result is kept,
//! in memory, with its time, for at most [`READ_EVERY_SECS`], as the Outlook automatic
//! replies' audience is ([`Kept`]): never the members.

use std::collections::BTreeMap;

use serde_json::Value;

use super::away::{Failure, READ_EVERY_SECS};
use super::channels::{MAX_BATCH, Stop, channel_id_ok, team_id_ok};
use super::chats::{MAX_PAGES, Skip, entities, next_link, str_of, values};
use crate::profile::Profile;
use crate::workiq::audit::{CallContext, Purpose};
use crate::workiq::client::Client;
use crate::workiq::document::number;
use crate::workiq::notice::check_chat_id;

/// The type of a conversation member who is a person in a Microsoft Entra tenant.
const PERSON: &str = "microsoft.graph.aadUserConversationMember";

/// Why people outside the owner's organization can read what the stand-in posts in a group
/// chat, a meeting chat or a channel, or may.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outside {
    /// A shared channel, shared with a team of another organization, or with a team whose
    /// members include people outside the owner's.
    Shared,
    /// Its members (for a standard channel, its team's) include someone with the guest role.
    Guests,
    /// Its members include someone from another organization: from another tenant, or with an
    /// identity type other than `aadUser`.
    OtherOrganization,
    /// Who can read it isn't known: Work IQ didn't give its members, or reading them failed.
    Unknown,
}

impl Outside {
    /// Why, in words that name no one.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Shared => "it is shared with a team that has people outside your organization",
            Self::Guests => "guests are among its members",
            Self::OtherOrganization => "people from another organization are among its members",
            Self::Unknown => "Proofkin couldn't read its members",
        }
    }
}

/// People outside the owner's organization who can read a reply where a question was asked,
/// or may: in a group or meeting chat, or in a channel, and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outsiders {
    /// In a group or meeting chat.
    Chat(Outside),
    /// In a watched channel.
    Channel(Outside),
}

impl Outsiders {
    /// Why, in words that name no one, as the log and the queue say it: "people outside your
    /// organization can read this chat (guests are among its members)", or "may read" when
    /// who can isn't known.
    pub fn describe(self) -> String {
        let (place, why) = match self {
            Self::Chat(why) => ("chat", why),
            Self::Channel(why) => ("channel", why),
        };
        let can = if why == Outside::Unknown {
            "may"
        } else {
            "can"
        };
        format!(
            "people outside your organization {can} read this {place} ({})",
            why.describe()
        )
    }
}

/// The owner's organization in Teams: the tenant of `profile`'s Work IQ account, if known.
pub fn tenant(profile: &Profile) -> Option<String> {
    let tenant = profile.config.workiq.as_ref()?.tenant_id.trim();
    (!tenant.is_empty()).then(|| tenant.to_owned())
}

/// The members of the chat `chat`.
pub fn chat_members(chat: &str) -> String {
    format!("/chats/{chat}/members")
}

/// The channel `channel` of the team `team`, which says whether it is standard, private or
/// shared (`membershipType`).
pub fn channel_info(team: &str, channel: &str) -> String {
    format!("/teams/{team}/channels/{channel}")
}

/// The members of the team `team`, who can read its standard channels.
pub fn team_members(team: &str) -> String {
    format!("/teams/{team}/members")
}

/// The members of the private or shared channel `channel` of the team `team`.
pub fn channel_members(team: &str, channel: &str) -> String {
    format!("/teams/{team}/channels/{channel}/members")
}

/// The teams the shared channel `channel` of the team `team` is shared with.
pub fn shared_with(team: &str, channel: &str) -> String {
    format!("/teams/{team}/channels/{channel}/sharedWithTeams")
}

/// The members of the team `shared` who can read the shared channel `channel` of the team
/// `team`.
pub fn allowed_members(team: &str, channel: &str, shared: &str) -> String {
    format!("/teams/{team}/channels/{channel}/sharedWithTeams/{shared}/allowedMembers")
}

/// The members of `chat`, an item of the chat list, when the list gives them all.
pub(super) fn listed(chat: &Value) -> Option<&[Value]> {
    if chat.get("members@odata.nextLink").is_some() {
        return None;
    }
    chat.get("members")?.as_array().map(Vec::as_slice)
}

/// Why the conversation members `members` of a chat, a channel or a team include people
/// outside the organization of the tenant `tenant`, or may: someone from another
/// organization first, then a guest, then someone whose identity type or tenant Work IQ
/// doesn't give; none when they are all in it. No members at all, which no chat or channel of
/// the owner's has, can't be told either.
pub(crate) fn outside_of(members: &[Value], tenant: &str) -> Option<Outside> {
    if members.is_empty() {
        return Some(Outside::Unknown);
    }
    let found: Vec<Outside> = members
        .iter()
        .filter_map(|member| outside(member, tenant))
        .collect();
    [
        Outside::OtherOrganization,
        Outside::Guests,
        Outside::Unknown,
    ]
    .into_iter()
    .find(|why| found.contains(why))
}

/// Why the conversation member `member` is outside the organization of the tenant `tenant`,
/// if they are, or may be: with an identity type other than `aadUser` or from another tenant,
/// from another organization; with the guest role, a guest; without a type or a tenant,
/// unknown.
fn outside(member: &Value, tenant: &str) -> Option<Outside> {
    let Some(kind) = str_of(member, "@odata.type") else {
        return Some(Outside::Unknown);
    };
    if !kind.trim_start_matches('#').eq_ignore_ascii_case(PERSON) {
        return Some(Outside::OtherOrganization);
    }
    match str_of(member, "tenantId") {
        Some(theirs) if theirs.eq_ignore_ascii_case(tenant) => {}
        Some(theirs) if !theirs.is_empty() => return Some(Outside::OtherOrganization),
        _ => return Some(Outside::Unknown),
    }
    let roles = member.get("roles").and_then(Value::as_array);
    let guest = roles
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|role| role.trim().eq_ignore_ascii_case("guest"));
    guest.then_some(Outside::Guests)
}

/// Why people outside the organization of the tenant `tenant` can read the channel `channel`
/// of the team `team`, or may, read through `client` for `context`, whose budget counts it, as
/// the watcher reads it; none when everyone who can is in it. A read that fails counts as
/// [`Outside::Unknown`]. For `proofkin standin channel add` and the Where it listens tab, which
/// say why questions there get only take-a-message replies: it is shared, guests or people from
/// another organization are among its members, or Proofkin couldn't read them.
pub async fn channel(
    client: &Client,
    context: &CallContext,
    team: &str,
    channel: &str,
    tenant: &str,
) -> Option<Outside> {
    let channels = [channel.trim()];
    let read = read_channels_for(client, context, team.trim(), &channels, tenant.trim()).await;
    let read = read.ok().and_then(|mut read| read.pop());
    read.unwrap_or(Some(Outside::Unknown))
}

/// [`channel`] for each of the channels `channels` of the team `team`, read together (see
/// [`read_channels`]), for the Where it listens tab, which lists a team's channels: a few
/// batched fetches for them all, not a few for each.
pub async fn channels(
    client: &Client,
    team: &str,
    channels: &[&str],
    tenant: &str,
) -> Vec<Option<Outside>> {
    let channels: Vec<&str> = channels.iter().map(|channel| channel.trim()).collect();
    let read = read_channels(client, team.trim(), &channels, tenant.trim()).await;
    read.unwrap_or_else(|_| vec![Some(Outside::Unknown); channels.len()])
}

/// Why people outside the organization of the tenant `tenant` can read the chat `chat`, or
/// may: its members, read through `client` (see [`collections`]); none when they are all in
/// it. Throttling, the budget and failures that stop every call skip the poll.
pub(super) async fn read_chat(
    client: &Client,
    chat: &str,
    tenant: &str,
) -> Result<Option<Outside>, Skip> {
    if check_chat_id(chat).is_err() {
        return Ok(Some(Outside::Unknown));
    }
    let members = collections(client, &stand_in(), &[chat_members(chat)])
        .await?
        .pop();
    Ok(match members.flatten() {
        Some(members) => outside_of(&members, tenant),
        None => Some(Outside::Unknown),
    })
}

/// Why people outside the organization of the tenant `tenant` can read the channel `channel`
/// of the team `team`, or may, read through `client` (see [`read_channels`]); none when they
/// are all in it. Throttling, the budget and failures that stop every call skip the poll.
pub(super) async fn read_channel(
    client: &Client,
    team: &str,
    channel: &str,
    tenant: &str,
) -> Result<Option<Outside>, Skip> {
    let mut read = read_channels(client, team, &[channel], tenant).await?;
    Ok(read.pop().unwrap_or(Some(Outside::Unknown)))
}

/// Why people outside the organization of the tenant `tenant` can read each of the channels
/// `channels` of the team `team`, or may, read together through `client`: whether each is
/// standard, private or shared, then its members (a standard channel's are its team's, read
/// once for them all), then for a shared channel the teams it is shared with, a team of
/// another organization making it [`Outside::Shared`], and the members of each of the others
/// who can read it; none for one whose readers are all in it. Each of these steps reads its
/// URLs in batches (see [`entities_at`] and [`collections`]), so one channel takes a fetch a
/// step, and a team's channels hardly more. Throttling, the budget and failures that stop
/// every call skip the poll.
pub(super) async fn read_channels(
    client: &Client,
    team: &str,
    channels: &[&str],
    tenant: &str,
) -> Result<Vec<Option<Outside>>, Skip> {
    read_channels_for(client, &stand_in(), team, channels, tenant).await
}

/// [`read_channels`], with each fetch made for `context`, whose budget counts it.
async fn read_channels_for(
    client: &Client,
    context: &CallContext,
    team: &str,
    channels: &[&str],
    tenant: &str,
) -> Result<Vec<Option<Outside>>, Skip> {
    let mut found = vec![Some(Outside::Unknown); channels.len()];
    if !team_id_ok(team) {
        return Ok(found);
    }
    let mut infos = Vec::new();
    let asked: Vec<(usize, usize)> = (0..channels.len())
        .filter(|&n| channel_id_ok(channels[n]))
        .map(|n| (n, index_of(&mut infos, channel_info(team, channels[n]))))
        .collect();
    let given = entities_at(client, context, &infos).await?;
    // Who can read each: its members, and the teams a shared one is shared with.
    let mut paths = Vec::new();
    let mut reading: Vec<(usize, usize, Option<usize>)> = Vec::new();
    for (n, info) in asked {
        let kind = given[info]
            .as_ref()
            .and_then(|data| str_of(data, "membershipType"))
            .map(str::to_ascii_lowercase);
        let channel = channels[n];
        let (members, shared) = match kind.as_deref() {
            Some("standard") => (team_members(team), false),
            Some("private") => (channel_members(team, channel), false),
            Some("shared") => (channel_members(team, channel), true),
            _ => continue,
        };
        let members = index_of(&mut paths, members);
        let shared = shared.then(|| index_of(&mut paths, shared_with(team, channel)));
        reading.push((n, members, shared));
    }
    let read = collections(client, context, &paths).await?;
    let mut allowed = Vec::new();
    let mut checking: Vec<(usize, Vec<usize>)> = Vec::new();
    for (n, members, shared) in reading {
        let Some(members) = read[members].as_deref() else {
            continue;
        };
        if let Some(why) = outside_of(members, tenant) {
            found[n] = Some(why);
            continue;
        }
        let Some(shared) = shared else {
            found[n] = None;
            continue;
        };
        let Some(teams) = read[shared].as_deref() else {
            continue;
        };
        match own_teams(teams, tenant) {
            Ok(ids) => {
                let allowed_in = ids
                    .iter()
                    .map(|id| index_of(&mut allowed, allowed_members(team, channels[n], id)))
                    .collect();
                checking.push((n, allowed_in));
            }
            Err(why) => found[n] = Some(why),
        }
    }
    let read = collections(client, context, &allowed).await?;
    for (n, allowed_in) in checking {
        let (mut unknown, mut outside) = (false, false);
        for members in allowed_in.into_iter().map(|at| read[at].as_deref()) {
            match members.map(|members| outside_of(members, tenant)) {
                Some(None) => {}
                Some(Some(Outside::Unknown)) | None => unknown = true,
                Some(Some(_)) => outside = true,
            }
        }
        found[n] = if outside {
            Some(Outside::Shared)
        } else {
            unknown.then_some(Outside::Unknown)
        };
    }
    Ok(found)
}

/// The IDs of the teams `teams` a shared channel is shared with, all of the organization of
/// the tenant `tenant`; or else why not: a team of another organization makes the channel
/// [`Outside::Shared`], and one whose ID or tenant isn't given, [`Outside::Unknown`].
fn own_teams<'a>(teams: &'a [Value], tenant: &str) -> Result<Vec<&'a str>, Outside> {
    let tenants: Vec<Option<&str>> = teams
        .iter()
        .map(|shared| str_of(shared, "tenantId").filter(|theirs| !theirs.is_empty()))
        .collect();
    if tenants
        .iter()
        .flatten()
        .any(|theirs| !theirs.eq_ignore_ascii_case(tenant))
    {
        return Err(Outside::Shared);
    }
    let ids: Option<Vec<&str>> = teams
        .iter()
        .map(|shared| str_of(shared, "id").filter(|id| team_id_ok(id)))
        .collect();
    match ids {
        Some(ids) if tenants.iter().all(Option::is_some) => Ok(ids),
        _ => Err(Outside::Unknown),
    }
}

/// Where `path` is in `paths`, added at the end if it isn't there yet: each URL is read once.
fn index_of(paths: &mut Vec<String>, path: String) -> usize {
    match paths.iter().position(|known| *known == path) {
        Some(at) => at,
        None => {
            paths.push(path);
            paths.len() - 1
        }
    }
}

/// The stand-in's own reads, which its own daily budget counts.
fn stand_in() -> CallContext {
    CallContext::local(Purpose::StandIn)
}

/// What Work IQ's `fetch` gave for each of `paths` (see [`fetch`]), [`MAX_BATCH`] a fetch for
/// at most [`MAX_PAGES`] fetches: none for those left.
async fn entities_at(
    client: &Client,
    context: &CallContext,
    paths: &[String],
) -> Result<Vec<Option<Value>>, Skip> {
    let mut given = Vec::with_capacity(paths.len());
    for batch in paths.chunks(MAX_BATCH).take(MAX_PAGES) {
        let urls: Vec<&str> = batch.iter().map(String::as_str).collect();
        given.extend(fetch(client, context, &urls).await?);
    }
    given.resize(paths.len(), None);
    Ok(given)
}

/// The items of the collections at `paths`, read in batches through `client` (see [`fetch`]),
/// following each one's `@odata.nextLink`, for at most [`MAX_PAGES`] fetches in all: for each,
/// all its items, or none when Work IQ didn't give them all.
async fn collections(
    client: &Client,
    context: &CallContext,
    paths: &[String],
) -> Result<Vec<Option<Vec<Value>>>, Skip> {
    let mut read: Vec<Option<Vec<Value>>> = vec![Some(Vec::new()); paths.len()];
    let mut queue: Vec<(usize, String)> = paths.iter().cloned().enumerate().collect();
    for _ in 0..MAX_PAGES {
        if queue.is_empty() {
            break;
        }
        let batch: Vec<(usize, String)> = queue.drain(..queue.len().min(MAX_BATCH)).collect();
        let urls: Vec<&str> = batch.iter().map(|(_, url)| url.as_str()).collect();
        let given = fetch(client, context, &urls).await?;
        for ((n, _), data) in batch.into_iter().zip(given) {
            match (page(data.as_ref(), &paths[n]), &mut read[n]) {
                (Some((items, next)), Some(kept)) => {
                    kept.extend(items);
                    if let Some(next) = next {
                        queue.push((n, next));
                    }
                }
                (_, kept) => *kept = None,
            }
        }
    }
    for (n, _) in queue {
        read[n] = None;
    }
    Ok(read)
}

/// What a page of the collection at `path` gave: its items, and the link to the next page if
/// there is one; none when it isn't a page Proofkin can read, or links to one it doesn't
/// follow (see [`next_link`]).
fn page(data: Option<&Value>, path: &str) -> Option<(Vec<Value>, Option<String>)> {
    let data = data?;
    let items = values(data).ok()?.clone();
    let next = match data.get("@odata.nextLink") {
        Some(_) => Some(next_link(data, path)?),
        None => None,
    };
    Some((items, next))
}

/// What Work IQ's `fetch` gave for each of `urls`, through `client` for `context`, whose budget
/// counts it: each one's data, or none when it gave none. Throttling, the budget and failures
/// that stop every call skip the poll, as when reading a channel's messages (see [`Stop`]).
async fn fetch(
    client: &Client,
    context: &CallContext,
    urls: &[&str],
) -> Result<Vec<Option<Value>>, Skip> {
    let result = match client.fetch_in(context, urls).await {
        Ok(result) => result,
        Err(e) => {
            return match Stop::of(Skip::of(&e)) {
                Stop::Poll(skip) => Err(skip),
                Stop::Channel(_) => Ok(vec![None; urls.len()]),
            };
        }
    };
    let (answer, _) = result.answer_with_status();
    let Some(found) = entities(&answer, urls) else {
        return Ok(vec![None; urls.len()]);
    };
    found
        .into_iter()
        .map(|entity| match number(entity.get("statusCode")) {
            Some(200) => Ok(entity.get("data").cloned()),
            Some(429) => Err(Failure::Throttled.into()),
            Some(status @ 500..) => {
                let status = u16::try_from(status).unwrap_or(u16::MAX);
                Err(Failure::Status(status).into())
            }
            _ => Ok(None),
        })
        .collect()
}

/// What the watcher keeps of who can read the chats and channels it checked, for the owner's
/// tenant then: each one's result and when it was read, by its ID, for less than
/// [`READ_EVERY_SECS`]. Never their members.
#[derive(Debug, Default)]
pub(super) struct Kept {
    tenant: Option<String>,
    places: BTreeMap<String, Checked>,
}

/// Who can read a chat or channel, as read at `at`, in seconds since the Unix epoch: why
/// people outside the owner's organization can, or may; none when only people in it can.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Checked {
    pub(super) at: i64,
    pub(super) outside: Option<Outside>,
}

impl Kept {
    /// Starts over when the owner's tenant is no longer `tenant`, and forgets what was read
    /// [`READ_EVERY_SECS`] or more before `now`.
    pub(super) fn keep(&mut self, tenant: Option<&str>, now: i64) {
        let same = match (self.tenant.as_deref(), tenant) {
            (Some(kept), Some(tenant)) => kept.eq_ignore_ascii_case(tenant),
            (kept, tenant) => kept == tenant,
        };
        if !same {
            self.places.clear();
            self.tenant = tenant.map(str::to_owned);
        }
        self.places.retain(|_, checked| fresh(checked.at, now));
    }

    /// What was read of the chat or channel `id` less than [`READ_EVERY_SECS`] before `now`.
    pub(super) fn get(&self, id: &str, now: i64) -> Option<Checked> {
        let checked = self.places.get(id).copied()?;
        fresh(checked.at, now).then_some(checked)
    }

    /// Keeps `outside` as what was read of the chat or channel `id` at `now`.
    pub(super) fn put(&mut self, id: &str, now: i64, outside: Option<Outside>) {
        let checked = Checked { at: now, outside };
        self.places.insert(id.to_owned(), checked);
    }

    /// Forgets everything that was read.
    pub(super) fn clear(&mut self) {
        self.places.clear();
    }
}

/// Whether what was read at `at` still holds at `now`: for less than [`READ_EVERY_SECS`].
fn fresh(at: i64, now: i64) -> bool {
    (0..READ_EVERY_SECS).contains(&(now - at))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const CONTOSO: &str = "c0de0000-0000-4000-8000-00000000c0de";
    const FABRIKAM: &str = "f00d0000-0000-4000-8000-00000000f00d";

    /// A person in the tenant `tenant` with the roles `roles`, as Microsoft Graph lists a
    /// conversation's members.
    fn person(tenant: &str, roles: &[&str]) -> Value {
        json!({
            "@odata.type": "#microsoft.graph.aadUserConversationMember",
            "id": "member",
            "roles": roles,
            "displayName": "Someone",
            "userId": "b0b00000-0000-4000-8000-00000000b0b0",
            "tenantId": tenant,
        })
    }

    /// Anyone from another tenant, with the guest role (in any case), or with an identity
    /// type other than aadUser is outside the organization, someone from another organization
    /// said before a guest; a member without a type or a tenant, or no members at all, can't
    /// be told; tenants compare in any case.
    #[test]
    fn members_from_another_tenant_guests_and_other_identity_types_are_outside() {
        let inside = vec![
            person(CONTOSO, &["owner"]),
            person(&CONTOSO.to_uppercase(), &[]),
        ];
        assert_eq!(outside_of(&inside, CONTOSO), None);
        let with = |member: Value| [inside.clone(), vec![member]].concat();

        let guest = person(CONTOSO, &[" Guest "]);
        assert_eq!(
            outside_of(&with(guest.clone()), CONTOSO),
            Some(Outside::Guests)
        );
        let other = person(FABRIKAM, &["owner"]);
        assert_eq!(
            outside_of(&with(other), CONTOSO),
            Some(Outside::OtherOrganization)
        );
        let anonymous = json!({
            "@odata.type": "#microsoft.graph.anonymousGuestConversationMember",
            "id": "anonymous",
            "displayName": "Visitor",
        });
        let mixed = [with(guest), vec![anonymous.clone()]].concat();
        assert_eq!(
            outside_of(&mixed, CONTOSO),
            Some(Outside::OtherOrganization)
        );
        assert_eq!(
            outside_of(&with(anonymous), CONTOSO),
            Some(Outside::OtherOrganization)
        );

        let mut untyped = person(CONTOSO, &[]);
        untyped.as_object_mut().unwrap().remove("@odata.type");
        assert_eq!(outside_of(&with(untyped), CONTOSO), Some(Outside::Unknown));
        let mut nowhere = person(CONTOSO, &[]);
        nowhere["tenantId"] = Value::Null;
        assert_eq!(outside_of(&with(nowhere), CONTOSO), Some(Outside::Unknown));
        assert_eq!(outside_of(&[], CONTOSO), Some(Outside::Unknown));
    }
}
