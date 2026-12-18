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

use super::standin::{list, object, only, refused, score, text, tone_of};
use super::{ApiError, AppState, bad_request, internal};
use crate::profile::Profile;
use crate::settings_history::Origin;
use crate::standin::channels::{self, Channel};
use crate::standin::going_live::{self, NotLive, Score};
use crate::standin::listening::{
    ChatType, Listed, ListenedChat, ListenedTeam, MAX_BRIEF_CHARS, Mode, OffSubject, PlaceStatus,
    PlaceTopics, UnlistedChats, When, checked_channel,
};
use crate::standin::practice::{self, EvalCase};
use crate::standin::{GoLive, MAX_STYLE_CHARS, Reactions, StandIn, Tone, places};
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
pub(super) fn choice<T: ValueEnum>(field: &str, value: &Value) -> Result<T, ApiError> {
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

/// `entry`'s field `key` (the request's field `field`) as a confidence score threshold, from
/// 0 to 100; left out or null, none of its own.
fn entry_score(entry: &Map<String, Value>, key: &str, field: &str) -> Result<Option<u8>, ApiError> {
    score(&format!("{field}.{key}"), entry.get(key))
}

/// Each value of `T` with its ID and its words.
fn options<T: ValueEnum + Serialize>(describe: fn(&T) -> &'static str) -> Vec<Value> {
    T::value_variants()
        .iter()
        .map(|value| json!({ "id": value, "shown": describe(value) }))
        .collect()
}

/// `entry`'s field `topics` (the request's field `field`): `"all"`, or a list of the
/// stand-in's topic names; left out or null, none of its own (all topics, or for a channel,
/// its team's).
fn entry_topics(entry: &Map<String, Value>, field: &str) -> Result<Option<PlaceTopics>, ApiError> {
    let field = format!("{field}.topics");
    let wrong = |given: &Value| {
        let why = format!("{field} is \"all\" or a list of the stand-in's topics, not {given}");
        refused(&field, why)
    };
    match entry.get("topics") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(word)) if word.trim().eq_ignore_ascii_case("all") => {
            Ok(Some(PlaceTopics::All))
        }
        Some(Value::Array(names)) => {
            let names = names
                .iter()
                .map(|name| name.as_str().map(str::to_owned).ok_or_else(|| wrong(name)))
                .collect::<Result<_, _>>()?;
            Ok(Some(PlaceTopics::Picked(names)))
        }
        Some(given) => Err(wrong(given)),
    }
}

/// `entry`'s field `off_subject` (the request's field `field`); left out or null, none: the
/// default for its mode (see [`OffSubject::default_for`]).
fn entry_off_subject(
    entry: &Map<String, Value>,
    field: &str,
) -> Result<Option<OffSubject>, ApiError> {
    match entry.get("off_subject") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => choice(&format!("{field}.off_subject"), value).map(Some),
    }
}

/// `entry`'s field `reactions` (the request's field `field`): `off`, `suggest` or `react`;
/// left out or null, none of its own: off, or for a channel, its team's.
fn entry_reactions(entry: &Map<String, Value>, field: &str) -> Result<Option<Reactions>, ApiError> {
    match entry.get("reactions") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => choice(&format!("{field}.reactions"), value).map(Some),
    }
}

/// `entry`'s field `status` (the request's field `field`): `practice`, `live` or `paused`;
/// left out or null, none given: the place keeps the one it has, and one listed anew starts
/// in practice (see [`PlaceStatus`]).
fn entry_status(entry: &Map<String, Value>, field: &str) -> Result<Option<PlaceStatus>, ApiError> {
    match entry.get("status") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => choice(&format!("{field}.status"), value).map(Some),
    }
}

/// What a listed place answers from, as [`view`] gives it: its `topics` (null: none of its
/// own), `off_subject` (null: the default for its mode, `off_subject_default`), `brief`, the
/// topics removed from the stand-in that left its pick (`removed_topics`), its thresholds
/// `post_at` and `draft_at` (null: none of its own), and how it writes and reacts there:
/// `tone` (null: none of its own), `style` (empty: none) and `reactions` (null: none of its
/// own, which is off, or for a channel, its team's).
fn answers_of(
    topics: Option<&PlaceTopics>,
    off_subject: Option<OffSubject>,
    mode: Mode,
    brief: &str,
    removed: &[String],
    (post_at, draft_at): (Option<u8>, Option<u8>),
    (tone, style, reactions): (Option<Tone>, &str, Option<Reactions>),
) -> Value {
    json!({
        "topics": topics,
        "off_subject": off_subject,
        "off_subject_default": OffSubject::default_for(mode),
        "brief": brief,
        "removed_topics": removed,
        "post_at": post_at,
        "draft_at": draft_at,
        "tone": tone,
        "style": style,
        "reactions": reactions,
    })
}

/// `place`, a listed chat, team or channel as [`view`] gives it, with what it answers from
/// (`answers`, see [`answers_of`]).
fn with_answers(mut place: Value, answers: Value) -> Value {
    if let (Some(place), Value::Object(answers)) = (place.as_object_mut(), answers) {
        place.extend(answers);
    }
    place
}

/// How a listed place did in practice, as [`view`] gives it, by `cases`, the eval cases of
/// the owner's grades, against `standin`'s bar to go live: its `score` (`graded`, `passed`,
/// `share` in percent or null, whether it meets the bar, `meets_bar`, what it lacks,
/// `missing`, and in words, `shown`), and, while it isn't live, why a run of its eval cases
/// sent it back to practice, if one did (`sent_back`: the `run`, when, `at_ms`, the `topics`,
/// `passed`, `total`, the `bar` it fell under, the `failed` cases, and `shown`), else null.
/// A place without IDs (a channel not looked up) has neither.
fn practice_of(
    standin: &StandIn,
    cases: &[EvalCase],
    listed: Option<Listed>,
    status: PlaceStatus,
) -> Value {
    let Some(listed) = listed else {
        return json!({ "score": null, "sent_back": null });
    };
    let score = Score::of(cases, &listed);
    let missing = score.missing(&standin.go_live);
    let sent_back = standin
        .sent_back
        .iter()
        .find(|sent| going_live::same_place(&sent.place, &listed))
        .filter(|_| status != PlaceStatus::Live)
        .map(|sent| {
            json!({
                "run": sent.run,
                "at_ms": sent.at.saturating_mul(1000),
                "topics": sent.topics,
                "passed": sent.passed,
                "total": sent.total,
                "bar": sent.bar,
                "failed": sent.failed,
                "shown": sent.describe(),
            })
        });
    json!({
        "score": {
            "graded": score.graded,
            "passed": score.passed,
            "share": score.share(),
            "meets_bar": missing.is_empty(),
            "missing": missing,
            "shown": score.describe(),
        },
        "sent_back": sent_back,
    })
}

/// The bar a place's practice must meet to go live, as the routes answer it: the least number
/// graded, the share passed in percent, whether each is the default, and in words.
pub(super) fn go_live_of(bar: &GoLive) -> Value {
    json!({
        "least_graded": bar.least_graded(),
        "share_passed": bar.share_passed(),
        "least_graded_default": bar.least_graded.is_none(),
        "share_passed_default": bar.share_passed.is_none(),
        "shown": bar.describe(),
    })
}

/// Where `profile`'s stand-in `standin` listens, as the routes answer it: the setting for the
/// chats not listed, the mention names and the owner's display name, each listed chat, team
/// and channel with its mode and when (and a channel whether it was looked up), what it
/// answers from there (see [`answers_of`]), its status and how it did in practice (see
/// [`practice_of`]), its progress in setting up answering there (`setup`, see
/// [`super::standin_setup::progress_of`]), each in words (`shown`), the bar to go live
/// (`go_live`, see [`go_live_of`]), whether Teams replies are on, which going live needs too
/// (`teams_replies`: `on`, and in words, `shown`), and the values each setting takes
/// (`options`, with the stand-in's topics and the longest brief). When the eval cases can't
/// be read, the scores count none, and `cases_problem` says why.
pub(super) fn view(profile: &Profile, standin: &StandIn) -> Value {
    let (cases, cases_problem) = match practice::cases(profile) {
        Ok(cases) => (cases, None),
        Err(e) => (Vec::new(), Some(format!("{e:#}"))),
    };
    let chats: Vec<Value> = standin
        .chats
        .iter()
        .map(|chat| {
            let place = json!({
                "id": chat.id,
                "name": chat.name,
                "kind": chat.kind,
                "mode": chat.mode,
                "when": chat.when,
                "status": chat.status(),
                "setup": super::standin_setup::progress_of(chat.setup.as_ref()),
                "shown": chat.describe(),
            });
            let answers = answers_of(
                chat.topics.as_ref(),
                chat.off_subject,
                chat.mode,
                &chat.brief,
                &chat.removed_topics,
                (chat.post_at, chat.draft_at),
                (chat.tone, &chat.style, chat.reactions),
            );
            let listed = Some(Listed::Chat(chat.id.clone()));
            let practiced = practice_of(standin, &cases, listed, chat.status());
            with_answers(with_answers(place, answers), practiced)
        })
        .collect();
    let teams: Vec<Value> = standin
        .teams
        .iter()
        .map(|team| {
            let place = json!({
                "id": team.id,
                "name": team.name,
                "mode": team.mode,
                "when": team.when,
                "status": team.status(),
                "setup": super::standin_setup::progress_of(team.setup.as_ref()),
                "shown": team.describe(),
            });
            let answers = answers_of(
                team.topics.as_ref(),
                team.off_subject,
                team.mode,
                &team.brief,
                &team.removed_topics,
                (team.post_at, team.draft_at),
                (team.tone, &team.style, team.reactions),
            );
            let listed = Some(Listed::Team(team.id.clone()));
            let practiced = practice_of(standin, &cases, listed, team.status());
            with_answers(with_answers(place, answers), practiced)
        })
        .collect();
    let channels: Vec<Value> = standin
        .channels
        .iter()
        .map(|channel| {
            let place = json!({
                "team": channel.team,
                "team_id": channel.team_id,
                "channel": channel.channel,
                "channel_id": channel.channel_id,
                "mode": channel.mode,
                "when": channel.when,
                "status": channel.status(),
                "looked_up": channel.resolved(),
                "setup": super::standin_setup::progress_of(channel.setup.as_ref()),
                "shown": channel.describe(&profile.name),
            });
            let answers = answers_of(
                channel.topics.as_ref(),
                channel.off_subject,
                channel.mode,
                &channel.brief,
                &channel.removed_topics,
                (channel.post_at, channel.draft_at),
                (channel.tone, &channel.style, channel.reactions),
            );
            let listed = channel
                .team_id
                .clone()
                .zip(channel.channel_id.clone())
                .map(|(team, channel)| Listed::Channel { team, channel });
            let practiced = practice_of(standin, &cases, listed, channel.status());
            with_answers(with_answers(place, answers), practiced)
        })
        .collect();
    let topics: Vec<&str> = standin.topics.iter().map(|t| t.name.as_str()).collect();
    json!({
        "unlisted_chats": standin.unlisted_chats,
        "unlisted_chats_shown": standin.unlisted_chats.describe(),
        "mention_names": standin.mention_names,
        "mention_names_shown": standin.describe_mention_names(),
        // The name Teams knows the owner by, which mentions them: their Work IQ account's.
        "display_name": profile.workiq_name().unwrap_or_else(|| profile.name.clone()),
        "chats": chats,
        "teams": teams,
        "channels": channels,
        "go_live": go_live_of(&standin.go_live),
        "teams_replies": {
            "on": standin.teams_replies,
            "shown": standin.describe_teams_replies(profile),
        },
        "cases_problem": cases_problem,
        "options": {
            "mode": options::<Mode>(|mode| mode.describe()),
            "when": options::<When>(|when| when.describe()),
            "unlisted_chats": options::<UnlistedChats>(|unlisted| unlisted.describe()),
            "kind": options::<ChatType>(|kind| kind.describe()),
            "off_subject": options::<OffSubject>(|off| off.describe()),
            "tone": options::<Tone>(|tone| tone.describe()),
            "reactions": options::<Reactions>(|reactions| reactions.describe()),
            "status": options::<PlaceStatus>(|status| status.describe()),
            "topics": topics,
            "max_brief_chars": MAX_BRIEF_CHARS,
            "max_style_chars": MAX_STYLE_CHARS,
        },
        "reactions_refused_ms": standin.reactions_refused.map(|at| at.saturating_mul(1000)),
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
    let known = [
        "id",
        "name",
        "kind",
        "mode",
        "when",
        "topics",
        "off_subject",
        "brief",
        "post_at",
        "draft_at",
        "tone",
        "style",
        "reactions",
        "status",
    ];
    if let Some(found) = entries(body, "chats", &known)? {
        let mut chats = Vec::new();
        for (field, entry) in found {
            let chat = ListenedChat {
                id: entry_text(entry, "id", &field)?.unwrap_or_default(),
                name: entry_text(entry, "name", &field)?.unwrap_or_default(),
                kind: entry_choice(entry, "kind", &field)?,
                mode: entry_choice(entry, "mode", &field)?,
                when: entry_choice(entry, "when", &field)?,
                topics: entry_topics(entry, &field)?,
                off_subject: entry_off_subject(entry, &field)?,
                brief: entry_text(entry, "brief", &field)?.unwrap_or_default(),
                post_at: entry_score(entry, "post_at", &field)?,
                draft_at: entry_score(entry, "draft_at", &field)?,
                tone: tone_of(&format!("{field}.tone"), entry.get("tone"))?,
                style: entry_text(entry, "style", &field)?.unwrap_or_default(),
                reactions: entry_reactions(entry, &field)?,
                status: entry_status(entry, &field)?,
                ..ListenedChat::default()
            };
            chats.push(chat.checked().map_err(|e| refused_in(&field, e))?);
        }
        changes.chats = Some(chats);
    }
    let known = [
        "id",
        "name",
        "mode",
        "when",
        "topics",
        "off_subject",
        "brief",
        "post_at",
        "draft_at",
        "tone",
        "style",
        "reactions",
        "status",
    ];
    if let Some(found) = entries(body, "teams", &known)? {
        let mut teams = Vec::new();
        for (field, entry) in found {
            let team = ListenedTeam {
                id: entry_text(entry, "id", &field)?.unwrap_or_default(),
                name: entry_text(entry, "name", &field)?.unwrap_or_default(),
                mode: entry_choice(entry, "mode", &field)?,
                when: entry_choice(entry, "when", &field)?,
                topics: entry_topics(entry, &field)?,
                off_subject: entry_off_subject(entry, &field)?,
                brief: entry_text(entry, "brief", &field)?.unwrap_or_default(),
                post_at: entry_score(entry, "post_at", &field)?,
                draft_at: entry_score(entry, "draft_at", &field)?,
                tone: tone_of(&format!("{field}.tone"), entry.get("tone"))?,
                style: entry_text(entry, "style", &field)?.unwrap_or_default(),
                reactions: entry_reactions(entry, &field)?,
                status: entry_status(entry, &field)?,
                ..ListenedTeam::default()
            };
            teams.push(team.checked().map_err(|e| refused_in(&field, e))?);
        }
        changes.teams = Some(teams);
    }
    let known = [
        "team",
        "team_id",
        "channel",
        "channel_id",
        "mode",
        "when",
        "topics",
        "off_subject",
        "brief",
        "post_at",
        "draft_at",
        "tone",
        "style",
        "reactions",
        "status",
    ];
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
                topics: entry_topics(entry, &field)?,
                off_subject: entry_off_subject(entry, &field)?,
                brief: entry_text(entry, "brief", &field)?.unwrap_or_default(),
                post_at: entry_score(entry, "post_at", &field)?,
                draft_at: entry_score(entry, "draft_at", &field)?,
                tone: tone_of(&format!("{field}.tone"), entry.get("tone"))?,
                style: entry_text(entry, "style", &field)?.unwrap_or_default(),
                reactions: entry_reactions(entry, &field)?,
                status: entry_status(entry, &field)?,
                ..Channel::default()
            };
            let checked = checked_channel(channel);
            list.push(checked.map_err(|e| refused_in(&field, e))?);
        }
        changes.channels = Some(list);
    }
    Ok(changes)
}

/// Whether `changes` set a listed chat, team or channel to react automatically that
/// `standin` doesn't set to: the owner tries reactions again after Work IQ refused one.
fn reacts_anew(standin: &StandIn, changes: &Changes) -> bool {
    let reacts = |reactions: Option<Reactions>| reactions == Some(Reactions::React);
    let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());
    let chats = changes.chats.iter().flatten().any(|chat| {
        reacts(chat.reactions)
            && !standin
                .chats
                .iter()
                .any(|old| same(&old.id, &chat.id) && reacts(old.reactions))
    });
    let teams = changes.teams.iter().flatten().any(|team| {
        reacts(team.reactions)
            && !standin
                .teams
                .iter()
                .any(|old| same(&old.id, &team.id) && reacts(old.reactions))
    });
    let channels = changes.channels.iter().flatten().any(|channel| {
        reacts(channel.reactions)
            && !standin
                .channels
                .iter()
                .any(|old| old.same(channel) && reacts(old.reactions))
    });
    chats || teams || channels
}

/// Checks the topics of each place of the list `list` (`picks`, in its order) against
/// `standin`'s (see [`StandIn::check_place_topics`]), naming each as the stand-in does, with
/// `field` the field it checks (like `chats[0].topics`). Refused, listing the stand-in's
/// topics, when one names a topic it doesn't have.
fn check_topics<'a>(
    standin: &StandIn,
    list: &str,
    picks: impl Iterator<Item = &'a mut Option<PlaceTopics>>,
    field: &mut String,
) -> anyhow::Result<()> {
    for (index, topics) in picks.enumerate() {
        *field = format!("{list}[{index}].topics");
        *topics = standin.check_place_topics(topics.take()).map_err(|e| {
            let names: Vec<&str> = standin.topics.iter().map(|t| t.name.as_str()).collect();
            if names.is_empty() {
                anyhow::anyhow!("{e:#}; it has no topics yet")
            } else {
                anyhow::anyhow!("{e:#}; its topics are {}", names.join(", "))
            }
        })?;
    }
    Ok(())
}

/// The field that names the status of `place` in `body`, the request to save the listening
/// settings: like `chats[0].status`, or the list it would be in.
fn status_field(body: &Value, place: &Listed) -> String {
    let same = |entry: &Value, key: &str, id: &str| {
        entry[key]
            .as_str()
            .is_some_and(|given| given.trim().eq_ignore_ascii_case(id.trim()))
    };
    let (list, index) = match place {
        Listed::Chat(id) => (
            "chats",
            body["chats"]
                .as_array()
                .and_then(|list| list.iter().position(|entry| same(entry, "id", id))),
        ),
        Listed::Team(id) => (
            "teams",
            body["teams"]
                .as_array()
                .and_then(|list| list.iter().position(|entry| same(entry, "id", id))),
        ),
        Listed::Channel { team, channel } => (
            "channels",
            body["channels"].as_array().and_then(|list| {
                list.iter().position(|entry| {
                    same(entry, "team_id", team) && same(entry, "channel_id", channel)
                })
            }),
        ),
    };
    match index {
        Some(index) => format!("{list}[{index}].status"),
        None => list.to_owned(),
    }
}

/// Saves the listening settings `body` names, each whole: `unlisted_chats`,
/// `mention_names` (a list, or a text separated by commas), and the lists `chats` (`id`,
/// `name`, `kind`, `mode`, `when`), `teams` (`id`, `name`, `mode`, `when`) and `channels`
/// (`team`, `team_id`, `channel`, `channel_id`, `mode`, `when`), each also with what it
/// answers from there: `topics` (`"all"` or a list of the stand-in's topics), `off_subject`
/// and `brief` (at most [`MAX_BRIEF_CHARS`] characters), and how it writes its replies and
/// reacts there: `tone`, `style` (at most [`MAX_STYLE_CHARS`] characters, one line) and
/// `reactions` (`off`, `suggest` or `react`); and `status` (`practice`, `live` or `paused`).
/// A setting left out has its default:
/// a place's topics none of its own (all of them, or for a channel, its team's), and what it
/// does off them the default for its mode; its status the one it has, a place listed anew
/// starting in practice. Setting a place live that wasn't is Go live: refused, naming its
/// `status` field (like `chats[0].status`), while Teams replies are off or its score is under
/// the bar, saying what is missing (see [`going_live::check_going_live`]). All of them or,
/// when one is refused (naming its field, like `chats[0].topics`), none. Answers where the
/// stand-in listens now (see [`view`]).
pub(super) async fn put(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let mut changes = changes_in(&body)?;
    let profile = s.profile_now();
    let mut field = String::new();
    // The settings saving writes: the listening settings, Work IQ's refusal of a reaction,
    // which a place set to react anew clears, and why runs sent places back to practice,
    // which a place that goes live forgets.
    let mut keys = KEYS.to_vec();
    keys.push("reactions_refused");
    keys.push("sent_back");
    let origin = Origin::web_ui();
    let saved = StandIn::update_keys_from(&profile.standin_path(), &origin, &keys, |standin| {
        let before = standin.clone();
        if reacts_anew(standin, &changes) {
            standin.reactions_refused = None;
        }
        if let Some(unlisted) = changes.unlisted_chats {
            standin.unlisted_chats = unlisted;
        }
        if let Some(names) = changes.mention_names {
            field = "mention_names".to_owned();
            standin.set_mention_names(&names)?;
        }
        if let Some(chats) = changes.chats.as_mut() {
            let picks = chats.iter_mut().map(|chat| &mut chat.topics);
            check_topics(standin, "chats", picks, &mut field)?;
        }
        if let Some(teams) = changes.teams.as_mut() {
            let picks = teams.iter_mut().map(|team| &mut team.topics);
            check_topics(standin, "teams", picks, &mut field)?;
        }
        if let Some(list) = changes.channels.as_mut() {
            let picks = list.iter_mut().map(|channel| &mut channel.topics);
            check_topics(standin, "channels", picks, &mut field)?;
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
        going_live::check_going_live(&profile, &before, standin)
    });
    match saved {
        Ok((standin, ())) => Ok(Json(view(&profile, &standin))),
        Err(e) => match e.downcast_ref::<NotLive>() {
            Some(not_live) => Err(refused(
                &status_field(&body, &not_live.place),
                &not_live.why,
            )),
            None if field.is_empty() => Err(internal(format!("{e:#}"))),
            None => Err(refused(&field, format!("{e:#}"))),
        },
    }
}

/// The runs of the places' eval cases after topics changed, newest first, each as kept (see
/// [`going_live::Run`]), with when it ran in milliseconds (`at_ms`) and in words (`shown`).
pub(super) async fn evals(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let runs = going_live::runs(&profile).map_err(|e| internal(format!("{e:#}")))?;
    let runs: Vec<Value> = runs
        .iter()
        .rev()
        .map(|run| {
            let mut value = json!(run);
            value["at_ms"] = json!(run.at.saturating_mul(1000));
            value["shown"] = json!(run.describe());
            value
        })
        .collect();
    Ok(Json(json!({ "runs": runs })))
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

/// Watches the Teams channel `channel` of the team `team` (each a name, as Teams shows it, or
/// an ID), as `proofkin standin channel add` does (see [`channels::add`]), with the topics it
/// has or else the stand-in's default: looked up through Work IQ on the stand-in's own budget.
/// Answers the channel as saved (`channel`: `team`, `team_id`, `channel` and `channel_id`),
/// whether it replaced one the stand-in watched (`replaced`), the channel in words (`shown`)
/// and `take_messages_only`, as [`channels`] answers it. Refuses, saying why, when Work IQ
/// isn't signed in or the channel can't be found, changing nothing.
pub(super) async fn add_channel(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("channel", &body)?;
    only("channel", body, &["team", "channel"])?;
    let given = |field: &str| match body.get(field) {
        Some(value) => text(field, value),
        None => Ok(String::new()),
    };
    let (team, channel) = (given("team")?, given("channel")?);
    for (field, value) in [("team", &team), ("channel", &channel)] {
        if value.trim().is_empty() {
            return Err(refused(
                field,
                format!("give the {field}'s name, as Teams shows it, or its ID"),
            ));
        }
    }
    let profile = s.profile_now();
    let client = client_of(&profile)?;
    let added = channels::add(&profile, &client, &team, &channel, None)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let saved = &added.channel;
    Ok(Json(json!({
        "channel": {
            "team": saved.team,
            "team_id": saved.team_id,
            "channel": saved.channel,
            "channel_id": saved.channel_id,
        },
        "replaced": added.replaced,
        "shown": added.shown,
        "take_messages_only": added.take_messages_only,
    })))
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
