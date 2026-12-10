//! The web UI's routes for where the stand-in listens (see [`crate::standin::listening`] and
//! docs/stand-in.md): reading and saving the settings, with the watched channels among them,
//! which `proofkin standin channel add|remove|list` change and show too; and listing the
//! owner's group chats, meeting chats, teams and a team's channels through Work IQ, with a
//! search, to pick from (see [`crate::standin::places`]). Saving holds the configuration's
//! lock and writes only these settings, leaving the others in the file as written.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, Query, State};
use clap::ValueEnum;
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::standin::{list, object, only, refused, text};
use super::{ApiError, AppState, bad_request, internal};
use crate::profile::Profile;
use crate::standin::channels::{self, Channel};
use crate::standin::listening::{
    ChatType, ListenedChat, ListenedTeam, Mode, UnlistedChats, When, checked_channel,
};
use crate::standin::{StandIn, owner_name, places};
use crate::workiq::client::Client;

/// The fields of `standin.json` saving writes, as the request names them.
const KEYS: [&str; 5] = [
    "unlisted_chats",
    "mention_names",
    "chats",
    "teams",
    "channels",
];

/// The values `T` takes, by their IDs, as `a, b or c`.
fn ids_of<T: ValueEnum>() -> String {
    let ids: Vec<String> = T::value_variants()
        .iter()
        .filter_map(|value| value.to_possible_value())
        .map(|value| value.get_name().to_owned())
        .collect();
    match ids.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => ids.join(""),
    }
}

/// `value`, the field `field`, as one of `T`'s values, by its ID whatever its case.
fn choice<T: ValueEnum>(field: &str, value: &Value) -> Result<T, ApiError> {
    let given = text(field, value)?;
    let ids = ids_of::<T>();
    T::from_str(given.trim(), true)
        .map_err(|_| refused(field, format!("{field} is {ids}, not {given:?}")))
}

/// `entry`'s field `key` (the request's field `field`) as one of `T`'s values; left out or
/// null, `T`'s default.
fn entry_choice<T: ValueEnum + Default>(
    entry: &Map<String, Value>,
    key: &str,
    field: &str,
) -> Result<T, ApiError> {
    match entry.get(key) {
        None | Some(Value::Null) => Ok(T::default()),
        Some(value) => choice(&format!("{field}.{key}"), value),
    }
}

/// `entry`'s field `key` (the request's field `field`) as text; left out or null, none.
fn entry_text(
    entry: &Map<String, Value>,
    key: &str,
    field: &str,
) -> Result<Option<String>, ApiError> {
    match entry.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => text(&format!("{field}.{key}"), value).map(Some),
    }
}

/// Each value of `T` with its ID and its words.
fn options<T: ValueEnum + Serialize>(describe: fn(&T) -> &'static str) -> Vec<Value> {
    T::value_variants()
        .iter()
        .map(|value| json!({ "id": value, "shown": describe(value) }))
        .collect()
}

/// Where `profile`'s stand-in `standin` listens, as the routes answer it: the setting for the
/// chats not listed, the mention names and the owner's display name, each listed chat, team
/// and channel with its mode and when (and a channel whether it was looked up), each in words
/// (`shown`), and the values each setting takes (`options`).
pub(super) fn view(profile: &Profile, standin: &StandIn) -> Value {
    let chats: Vec<Value> = standin
        .chats
        .iter()
        .map(|chat| {
            json!({
                "id": chat.id,
                "name": chat.name,
                "kind": chat.kind,
                "mode": chat.mode,
                "when": chat.when,
                "shown": chat.describe(),
            })
        })
        .collect();
    let teams: Vec<Value> = standin
        .teams
        .iter()
        .map(|team| {
            json!({
                "id": team.id,
                "name": team.name,
                "mode": team.mode,
                "when": team.when,
                "shown": team.describe(),
            })
        })
        .collect();
    let channels: Vec<Value> = standin
        .channels
        .iter()
        .map(|channel| {
            json!({
                "team": channel.team,
                "team_id": channel.team_id,
                "channel": channel.channel,
                "channel_id": channel.channel_id,
                "mode": channel.mode,
                "when": channel.when,
                "looked_up": channel.resolved(),
                "shown": channel.describe(&profile.name),
            })
        })
        .collect();
    json!({
        "unlisted_chats": standin.unlisted_chats,
        "unlisted_chats_shown": standin.unlisted_chats.describe(),
        "mention_names": standin.mention_names,
        "mention_names_shown": standin.describe_mention_names(),
        "display_name": owner_name(profile),
        "chats": chats,
        "teams": teams,
        "channels": channels,
        "options": {
            "mode": options::<Mode>(|mode| mode.describe()),
            "when": options::<When>(|when| when.describe()),
            "unlisted_chats": options::<UnlistedChats>(|unlisted| unlisted.describe()),
            "kind": options::<ChatType>(|kind| kind.describe()),
        },
    })
}

/// Where the stand-in listens (see [`view`]).
pub(super) async fn get(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let standin = StandIn::load(&profile.standin_path()).map_err(|e| internal(format!("{e:#}")))?;
    Ok(Json(view(&profile, &standin)))
}

/// The changes a request to save asks for: each setting it names, whole.
#[derive(Default)]
struct Changes {
    unlisted_chats: Option<UnlistedChats>,
    mention_names: Option<Vec<String>>,
    chats: Option<Vec<ListenedChat>>,
    teams: Option<Vec<ListenedTeam>>,
    channels: Option<Vec<Channel>>,
}

/// A list's entries, each with its field (like `chats[0]`).
type Entries<'a> = Vec<(String, &'a Map<String, Value>)>;

/// The entries of the list `field` of `body`, each an object of the keys `known`.
fn entries<'a>(
    body: &'a Map<String, Value>,
    field: &str,
    known: &[&str],
) -> Result<Option<Entries<'a>>, ApiError> {
    let Some(value) = body.get(field) else {
        return Ok(None);
    };
    let items = value
        .as_array()
        .ok_or_else(|| refused(field, format!("{field} is a list")))?;
    let mut found = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let name = format!("{field}[{index}]");
        let entry = object(&name, item)?;
        only(&name, entry, known)?;
        found.push((name, entry));
    }
    Ok(Some(found))
}

/// Refuses the entry `field` (like `chats[0]`) because of its key `key`, in `error`'s words.
fn refused_in(field: &str, (key, error): (&str, anyhow::Error)) -> ApiError {
    refused(&format!("{field}.{key}"), format!("{error:#}"))
}

/// The changes `body` asks for, each entry checked: refused, naming the field, when a value
/// isn't one the setting takes.
fn changes_in(body: &Value) -> Result<Changes, ApiError> {
    let body = body
        .as_object()
        .ok_or_else(|| bad_request("send the listening settings to change as a JSON object"))?;
    if let Some(key) = body.keys().find(|key| !KEYS.contains(&key.as_str())) {
        let why = format!("the stand-in has no listening setting '{key}'");
        return Err(refused(key, why));
    }
    let mut changes = Changes::default();
    if let Some(value) = body.get("unlisted_chats") {
        changes.unlisted_chats = Some(choice("unlisted_chats", value)?);
    }
    if let Some(value) = body.get("mention_names") {
        changes.mention_names = Some(list("mention_names", value)?);
    }
    let known = ["id", "name", "kind", "mode", "when"];
    if let Some(found) = entries(body, "chats", &known)? {
        let mut chats = Vec::new();
        for (field, entry) in found {
            let chat = ListenedChat {
                id: entry_text(entry, "id", &field)?.unwrap_or_default(),
                name: entry_text(entry, "name", &field)?.unwrap_or_default(),
                kind: entry_choice(entry, "kind", &field)?,
                mode: entry_choice(entry, "mode", &field)?,
                when: entry_choice(entry, "when", &field)?,
                ..ListenedChat::default()
            };
            chats.push(chat.checked().map_err(|e| refused_in(&field, e))?);
        }
        changes.chats = Some(chats);
    }
    let known = ["id", "name", "mode", "when"];
    if let Some(found) = entries(body, "teams", &known)? {
        let mut teams = Vec::new();
        for (field, entry) in found {
            let team = ListenedTeam {
                id: entry_text(entry, "id", &field)?.unwrap_or_default(),
                name: entry_text(entry, "name", &field)?.unwrap_or_default(),
                mode: entry_choice(entry, "mode", &field)?,
                when: entry_choice(entry, "when", &field)?,
                ..ListenedTeam::default()
            };
            teams.push(team.checked().map_err(|e| refused_in(&field, e))?);
        }
        changes.teams = Some(teams);
    }
    let known = ["team", "team_id", "channel", "channel_id", "mode", "when"];
    if let Some(found) = entries(body, "channels", &known)? {
        let mut list = Vec::new();
        for (field, entry) in found {
            let channel = Channel {
                team: entry_text(entry, "team", &field)?.unwrap_or_default(),
                team_id: entry_text(entry, "team_id", &field)?,
                channel: entry_text(entry, "channel", &field)?.unwrap_or_default(),
                channel_id: entry_text(entry, "channel_id", &field)?,
                mode: entry_choice(entry, "mode", &field)?,
                when: entry_choice(entry, "when", &field)?,
                ..Channel::default()
            };
            let checked = checked_channel(channel);
            list.push(checked.map_err(|e| refused_in(&field, e))?);
        }
        changes.channels = Some(list);
    }
    Ok(changes)
}

/// Saves the listening settings `body` names, each whole: `unlisted_chats`,
/// `mention_names` (a list, or a text separated by commas), and the lists `chats` (`id`,
/// `name`, `kind`, `mode`, `when`), `teams` (`id`, `name`, `mode`, `when`) and `channels`
/// (`team`, `team_id`, `channel`, `channel_id`, `mode`, `when`), a mode or when left out
/// being its default. All of them or, when one is refused (naming its field), none. Answers
/// where the stand-in listens now (see [`view`]).
pub(super) async fn put(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let changes = changes_in(&body)?;
    let profile = s.profile_now();
    let mut field = String::new();
    let saved = StandIn::update_keys(&profile.standin_path(), &KEYS, |standin| {
        if let Some(unlisted) = changes.unlisted_chats {
            standin.unlisted_chats = unlisted;
        }
        if let Some(names) = changes.mention_names {
            field = "mention_names".to_owned();
            standin.set_mention_names(&names)?;
        }
        if let Some(chats) = changes.chats {
            field = "chats".to_owned();
            standin.set_listened_chats(chats)?;
        }
        if let Some(teams) = changes.teams {
            field = "teams".to_owned();
            standin.set_listened_teams(teams)?;
        }
        if let Some(list) = changes.channels {
            field = "channels".to_owned();
            standin.set_listened_channels(list)?;
        }
        field.clear();
        Ok(())
    });
    match saved {
        Ok((standin, ())) => Ok(Json(view(&profile, &standin))),
        Err(e) if field.is_empty() => Err(internal(format!("{e:#}"))),
        Err(e) => Err(refused(&field, format!("{e:#}"))),
    }
}

/// The search the query asks for (`?search=`), checked.
fn search_of(query: &HashMap<String, String>) -> Result<String, ApiError> {
    let given = query.get("search").map_or("", String::as_str);
    places::search(given).map_err(|e| refused("search", format!("{e:#}")))
}

/// A Work IQ client of `profile`'s, or why there is none (such as no sign-in).
fn client_of(profile: &Profile) -> Result<Client, ApiError> {
    channels::connect(profile).map_err(|e| bad_request(format!("{e:#}")))
}

/// The owner's group and meeting chats the search (`?search=`) keeps, through Work IQ on the
/// stand-in's own budget: each one's `id`, `name` and `kind`, and whether pages were left
/// unread (`more`). Refuses, saying why, when Work IQ isn't signed in or can't list them.
pub(super) async fn chats(
    State(s): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let search = search_of(&query)?;
    let profile = s.profile_now();
    let client = client_of(&profile)?;
    let owner = profile
        .config
        .workiq
        .as_ref()
        .map(|account| account.upn.clone())
        .unwrap_or_default();
    let found = places::chats(&client, &owner, &search)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!({
        "search": search,
        "chats": found.items,
        "more": found.more,
    })))
}

/// The teams the owner is a member of that the search (`?search=`) keeps, through Work IQ on
/// the stand-in's own budget: each one's `id` and `name`, and `more`, as [`chats`] answers.
pub(super) async fn teams(
    State(s): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let search = search_of(&query)?;
    let profile = s.profile_now();
    let client = client_of(&profile)?;
    let found = places::teams(&client, &search)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!({
        "search": search,
        "teams": found.items,
        "more": found.more,
    })))
}

/// The channels of the team `team` (its ID) that the search (`?search=`) keeps, through Work
/// IQ on the stand-in's own budget, as a channel is saved: `team`, `team_id`, `channel` and
/// `channel_id`; with `take_messages_only`, why questions there get only take-a-message
/// replies, as the stand-in checks who can read it, or null when they don't (see
/// [`places::outsiders`]); and `more`, as [`chats`] answers. Refuses a team the owner isn't a
/// member of.
pub(super) async fn channels(
    State(s): State<AppState>,
    Path(team): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let search = search_of(&query)?;
    let profile = s.profile_now();
    let client = client_of(&profile)?;
    let found = places::channels(&client, &profile, &team, &search)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let listed: Vec<Value> = found
        .items
        .iter()
        .map(|found| {
            let channel = &found.channel;
            json!({
                "team": channel.team,
                "team_id": channel.team_id,
                "channel": channel.channel,
                "channel_id": channel.channel_id,
                "take_messages_only": found.outside.map(places::take_messages_only),
            })
        })
        .collect();
    Ok(Json(json!({
        "search": search,
        "channels": listed,
        "more": found.more,
    })))
}
