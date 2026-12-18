//! A stand-in topic's sources in the web UI (see [`crate::standin::sources`] and
//! docs/stand-in.md), as `proofkin standin source` handles them: listing a topic's sources,
//! adding a file, a link or a Microsoft 365 search, reading one again, turning its weekly
//! refresh on or off, and removing one. Each answers the topic's sources as they are then, and
//! each refusal names its field, in the server's words. Reading a source holds no lock: only
//! the change it makes holds the stand-in's.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde_json::{Map, Value, json};

use super::standin::{object, only, refused, text};
use super::{ApiError, AppState, internal};
use crate::attachments::NewDocument;
use crate::profile::Profile;
use crate::settings_history::Origin;
use crate::standin::StandIn;
use crate::standin::sources::{self, MAX_SOURCE_CHARS, MAX_SOURCES, NewSource, Source, Web};
use crate::workiq::audit::{CallContext, Purpose};

/// `source` as the page shows it: as `standin.json` keeps it, with when it was read
/// (`read_ms`), when the agent reads it again (`next_refresh_ms`, null unless weekly), when its
/// last refresh failed (`failed.at_ms`), in milliseconds, whether it can be read again by
/// itself (`reads_again`: a link or a search), where it comes from in words (`from`), and as
/// `proofkin standin source list` prints it (`shown`).
pub(super) fn source_view(source: &Source) -> Value {
    let mut value = serde_json::to_value(source).unwrap_or_else(|_| json!({}));
    let ms = |secs: i64| secs.saturating_mul(1000);
    value["read_ms"] = json!(ms(source.read_at));
    value["next_refresh_ms"] = json!(source.next_refresh().map(ms));
    if let Some(failed) = &source.failed {
        value["failed"]["at_ms"] = json!(ms(failed.at));
    }
    value["reads_again"] = json!(source.origin.reads_again());
    value["from"] = json!(source.origin.describe());
    value["shown"] = json!(source.describe());
    value
}

/// The sources of `standin`'s topic called `topic`: `{topic, sources, max_sources, max_chars,
/// shown}`, refused for a topic the stand-in doesn't have.
fn view(profile: &Profile, standin: &StandIn, topic: &str) -> Result<Value, ApiError> {
    let named = standin
        .topic_named(topic)
        .map_err(|e| refused("topic", format!("{e:#}")))?;
    let shown = standin
        .describe_sources(profile, topic)
        .map_err(|e| internal(format!("{e:#}")))?;
    let sources: Vec<Value> = named.sources.iter().map(source_view).collect();
    Ok(json!({
        "topic": named.name,
        "sources": sources,
        "max_sources": MAX_SOURCES,
        "max_chars": MAX_SOURCE_CHARS,
        "shown": shown,
    }))
}

fn load(profile: &Profile) -> Result<StandIn, ApiError> {
    StandIn::load(&profile.standin_path()).map_err(|e| internal(format!("{e:#}")))
}

/// The sources of the topic `topic`, as `proofkin standin source list` gives them.
pub(super) async fn list(
    State(s): State<AppState>,
    Path(topic): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let standin = load(&profile)?;
    Ok(Json(view(&profile, &standin, &topic)?))
}

/// `body`'s file, `{"name", "data"}` with the data in base64, as a message's documents are sent.
fn file_of(value: &Value) -> Result<NewDocument, ApiError> {
    object("file", value)?;
    serde_json::from_value(value.clone()).map_err(|e| refused("file", format!("the file: {e}")))
}

/// The source `body` names, with its field: `file`, `link` (a web address) or `search`
/// (`{"query", "from"}`, `from` as a step's `workiq=` takes it, left out for all); exactly one.
fn new_source(body: &Map<String, Value>) -> Result<(&'static str, NewSource), ApiError> {
    let given: Vec<&str> = ["file", "link", "search"]
        .into_iter()
        .filter(|field| body.get(*field).is_some_and(|value| !value.is_null()))
        .collect();
    match given[..] {
        ["file"] => Ok(("file", NewSource::File(file_of(&body["file"])?))),
        ["link"] => Ok(("link", NewSource::Link(text("link", &body["link"])?))),
        ["search"] => {
            let search = object("search", &body["search"])?;
            only("search", search, &["query", "from"])?;
            let query = match search.get("query") {
                Some(query) => text("search.query", query)?,
                None => String::new(),
            };
            let from = match search.get("from") {
                None | Some(Value::Null) => None,
                Some(from) => Some(text("search.from", from)?),
            };
            Ok(("search", NewSource::Search { query, from }))
        }
        _ => Err(refused(
            "source",
            "give one source: a file ({\"file\": {\"name\", \"data\"}}), a link ({\"link\": \
             url}) or a Microsoft 365 search ({\"search\": {\"query\", \"from\"}})",
        )),
    }
}

/// `value`, the field `weekly`, as whether the agent reads the source again each week.
fn weekly_of(value: Option<&Value>) -> Result<bool, ApiError> {
    match value {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(on)) => Ok(*on),
        Some(_) => Err(refused("weekly", "weekly is true or false")),
    }
}

/// Adds a source to the topic `topic`, as `proofkin standin source add` does: `{"file": {"name",
/// "data"}}`, `{"link": url}` or `{"search": {"query", "from"}}`, with `weekly` true to read a
/// link or a search again each week. Answers the topic's sources, with the one added as
/// `added`. Refused, naming the field, for a topic the stand-in doesn't have (`topic`), one
/// with 20 sources already, a source that can't be read, a search whose labels the stand-in
/// doesn't allow (the source's field), and a weekly file (`weekly`); nothing is kept then.
pub(super) async fn add(
    State(s): State<AppState>,
    Path(topic): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("source", &body)?;
    Ok(Json(add_to(&s.profile_now(), &topic, body).await?))
}

/// What [`add`] does to the topic `topic` of `profile`'s stand-in with the request `body`, and
/// answers: the Sources step of setting up answering in a place adds a source with it too.
pub(super) async fn add_to(
    profile: &Profile,
    topic: &str,
    body: &Map<String, Value>,
) -> Result<Value, ApiError> {
    only("source", body, &["file", "link", "search", "weekly"])?;
    let weekly = weekly_of(body.get("weekly"))?;
    let (field, new) = new_source(body)?;
    let standin = load(profile)?;
    standin
        .topic_named(topic)
        .map_err(|e| refused("topic", format!("{e:#}")))?;
    standin
        .check_new_source(topic, &new, false)
        .map_err(|e| refused(field, format!("{e:#}")))?;
    standin
        .check_new_source(topic, &new, weekly)
        .map_err(|e| refused("weekly", format!("{e:#}")))?;
    let now = chrono::Utc::now().timestamp();
    let reader = Web::new(profile);
    let source = sources::add(profile, topic, &new, weekly, &reader, now)
        .await
        .map_err(|e| refused(field, format!("{e:#}")))?;
    let mut answer = view(profile, &load(profile)?, topic)?;
    answer["added"] = source_view(&source);
    Ok(answer)
}

/// Reads source `id` of the topic `topic` again, as `proofkin standin source refresh` does: a
/// file from `{"file": {"name", "data"}}`, which a file source needs and no other takes, a link
/// or a search as it was added. Answers the topic's sources with the one refreshed as
/// `refreshed`. A refresh that fails keeps the source's last copy and notes why in it, and is
/// refused with `{"error", "field": "refresh"}` and the topic's sources as they are now.
pub(super) async fn refresh(
    State(s): State<AppState>,
    Path((topic, id)): Path<(String, u32)>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, ApiError> {
    let file = match body.as_ref().map(|Json(body)| body) {
        None | Some(Value::Null) => None,
        Some(body) => {
            let body = object("refresh", body)?;
            only("refresh", body, &["file"])?;
            match body.get("file") {
                None | Some(Value::Null) => None,
                Some(file) => Some(file_of(file)?),
            }
        }
    };
    let profile = s.profile_now();
    let now = chrono::Utc::now().timestamp();
    let call = CallContext::local(Purpose::KnowledgeImport);
    let reader = Web::new(&profile);
    let done = sources::refresh(&profile, &topic, id, file, &reader, &call, now)
        .await
        .map_err(|e| refused("source", format!("{e:#}")))?;
    let mut answer = view(&profile, &load(&profile)?, &topic)?;
    answer["refreshed"] = source_view(&done.source);
    match done.failed {
        None => Ok(Json(answer)),
        Some(why) => {
            answer["error"] = json!(why);
            answer["field"] = json!("refresh");
            Err((StatusCode::BAD_REQUEST, Json(answer)))
        }
    }
}

/// Turns the weekly refresh of source `id` of the topic `topic` on or off, `{"weekly"}`, as
/// `proofkin standin source weekly` does; refused for a file.
pub(super) async fn change(
    State(s): State<AppState>,
    Path((topic, id)): Path<(String, u32)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("source", &body)?;
    only("source", body, &["weekly"])?;
    let Some(weekly) = body.get("weekly") else {
        return Err(refused("weekly", "give weekly: true or false"));
    };
    let weekly = weekly_of(Some(weekly))?;
    let profile = s.profile_now();
    let mut field = "source";
    let standin = StandIn::update_from(&profile.standin_path(), &Origin::web_ui(), |standin| {
        standin.source(&topic, id)?;
        field = "weekly";
        standin.set_source_weekly(&topic, id, weekly)?;
        Ok(())
    })
    .map_err(|e| refused(field, format!("{e:#}")))?;
    Ok(Json(view(&profile, &standin, &topic)?))
}

/// Removes source `id` of the topic `topic`, as `proofkin standin source remove` does.
pub(super) async fn remove(
    State(s): State<AppState>,
    Path((topic, id)): Path<(String, u32)>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let standin = StandIn::update_from(&profile.standin_path(), &Origin::web_ui(), |standin| {
        standin.remove_source(&profile, &topic, id)?;
        Ok(())
    })
    .map_err(|e| refused("source", format!("{e:#}")))?;
    Ok(Json(view(&profile, &standin, &topic)?))
}
