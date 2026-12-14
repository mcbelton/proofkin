//! Learn from this place in the web UI (see [`crate::standin::learning`] and
//! docs/stand-in.md), as `proofkin standin learn` handles it: what the last run did, the drafts
//! waiting for review and how many of the stand-in's Work IQ calls a run may use today;
//! starting a run on a chat, team or channel the owner listed, which reads in the background
//! once the place passes its checks; stopping it; and editing, approving or rejecting a draft.
//! Each answers what Learn from this place keeps as it is then, and each refusal names its
//! field, in the server's words.

use std::path::PathBuf;

use axum::Json;
use axum::extract::{Path, State};
use serde_json::{Value, json};

use super::standin::{list, listed_of, object, only, refused, text};
use super::{ApiError, AppState, internal};
use crate::profile::Profile;
use crate::standin::StandIn;
use crate::standin::learning::{
    self, Allowance, DEFAULT_DAYS, Draft, Learning, MAX_DRAFTS, MAX_EXPERTS, MAX_QUESTION_CHARS,
    MAX_WAITING, Run, Start, WINDOWS,
};
use crate::workiq::audit::Audit;

/// `run` as the page shows it at `now`: as Learn from this place keeps it (with who or what
/// stopped it, `stopped_by`: `owner`, `budget` or `work-iq`), with whether it is going
/// (`going`), when it started and last said where it is (`started_ms`, `updated_ms`), and in
/// words (`shown`).
fn run_view(run: &Run, now: i64) -> Value {
    let mut value = serde_json::to_value(run).unwrap_or_else(|_| json!({}));
    value["going"] = json!(run.going(now));
    value["started_ms"] = json!(run.started_at.saturating_mul(1000));
    value["updated_ms"] = json!(run.updated_at.saturating_mul(1000));
    value["shown"] = json!(run.describe());
    value
}

/// `draft` as the page shows it: as Learn from this place keeps it, with when it was answered
/// (`answered_ms`), the FAQ entry it adds (`entry`) and in words (`shown`).
fn draft_view(draft: &Draft) -> Value {
    let mut value = serde_json::to_value(draft).unwrap_or_else(|_| json!({}));
    value["answered_ms"] = json!(draft.answered_at.saturating_mul(1000));
    value["entry"] = json!(draft.entry());
    value["shown"] = json!(draft.describe());
    value
}

/// What the stand-in's daily Work IQ budget leaves a run of `profile` today, as the page shows
/// it: `{per_day, used, kept, may_use}` (see [`Allowance`]), in words (`shown`).
fn calls_view(profile: &Profile) -> Value {
    let calls = Allowance::of(&Audit::for_profile(profile));
    let mut value = serde_json::to_value(calls).unwrap_or_else(|_| json!({}));
    value["shown"] = json!(calls.describe());
    value
}

/// What Learn from this place keeps for `profile`: `{run, drafts, calls, windows,
/// default_days, max_experts, max_drafts, max_waiting, max_question_chars, shown}`.
fn view(profile: &Profile) -> Result<Value, ApiError> {
    let learning = Learning::load(profile).map_err(|e| internal(format!("{e:#}")))?;
    let now = chrono::Utc::now().timestamp();
    let drafts: Vec<Value> = learning.drafts.iter().map(draft_view).collect();
    Ok(json!({
        "run": learning.run.as_ref().map(|run| run_view(run, now)),
        "drafts": drafts,
        "calls": calls_view(profile),
        "windows": WINDOWS,
        "default_days": DEFAULT_DAYS,
        "max_experts": MAX_EXPERTS,
        "max_drafts": MAX_DRAFTS,
        "max_waiting": MAX_WAITING,
        "max_question_chars": MAX_QUESTION_CHARS,
        "shown": learning.describe(&profile.name, now),
    }))
}

/// The last run and the drafts waiting for review, as `proofkin standin learn show` gives them.
pub(super) async fn get(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    Ok(Json(view(&s.profile_now())?))
}

/// Starts Learn from this place, as `proofkin standin learn start` does: `{"place": {"chat":
/// id} | {"team": id} | {"team": id, "channel": id}, "days": 7 | 30 | 90, "experts": [email
/// or Teams user ID, ...]}`, `days` 30 when left out. The place's checks run first, before a
/// message is read: refused, naming the field, for a place the owner hasn't listed, one people
/// outside the organization can read or whose label the stand-in's askers may not get, or a run
/// already going (`place`), another window (`days`), a person who isn't one, or that Work IQ
/// doesn't know (`experts`), a start once a run may use no more of the stand-in's Work IQ calls
/// today (`budget`), and no model (`model`); nothing is recorded then. Otherwise it reads and
/// drafts in the background, on the running agent's executor when it runs the stand-in's
/// provider, and answers what Learn from this place keeps, the run reading.
pub(super) async fn start(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("learn", &body)?;
    Ok(Json(start_with(&s, body).await?))
}

/// What [`start`] does with the request `body`, and answers: the Sources step of setting up
/// answering in a place starts learning from the place with it too.
pub(super) async fn start_with(
    s: &AppState,
    body: &serde_json::Map<String, Value>,
) -> Result<Value, ApiError> {
    only("learn", body, &["place", "days", "experts"])?;
    let place = match body.get("place") {
        None | Some(Value::Null) => {
            return Err(refused(
                "place",
                "choose the chat, team or channel to learn from",
            ));
        }
        Some(place) => listed_of(place)?,
    };
    let days = match body.get("days") {
        None | Some(Value::Null) => DEFAULT_DAYS,
        Some(days) => days
            .as_u64()
            .and_then(|days| u32::try_from(days).ok())
            .ok_or_else(|| refused("days", "days is 7, 30 or 90"))?,
    };
    let experts = match body.get("experts") {
        None | Some(Value::Null) => Vec::new(),
        Some(experts) => list("experts", experts)?,
    };
    let start = Start {
        place,
        days,
        experts,
    }
    .checked()
    .map_err(|(field, e)| refused(field, format!("{e:#}")))?;
    let profile = s.profile_now();
    let standin = StandIn::load(&profile.standin_path()).map_err(|e| internal(format!("{e:#}")))?;
    standin
        .answerer(&profile)
        .map_err(|e| refused("model", format!("{e:#}")))?;
    let client = crate::standin::channels::connect(&profile)
        .map_err(|e| refused("place", format!("Proofkin can't use Work IQ: {e:#}")))?;
    let now = chrono::Utc::now().timestamp();
    let prepared = learning::prepare(&profile, start, &client, now)
        .await
        .map_err(|(field, e)| refused(field, format!("{e:#}")))?;
    let running = s.executor.clone();
    let bridge =
        crate::setup::resolve_bridge(crate::profile::env_setting_os("BRIDGE").map(PathBuf::from));
    let learner = profile.clone();
    tokio::spawn(async move {
        learning::learn_with_model(&learner, prepared, &client, running, bridge, now).await;
    });
    view(&profile)
}

/// Stops the run going, as `proofkin standin learn stop` does: it stops before its next fetch
/// or draft, keeping the drafts it made. Refused (`run`) when none is going.
pub(super) async fn stop(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    learning::stop(&profile).map_err(|e| refused("run", format!("{e:#}")))?;
    Ok(Json(view(&profile)?))
}

/// `body`'s `question` and `answer`, each left out or null for none.
fn edits(
    body: &serde_json::Map<String, Value>,
) -> Result<(Option<String>, Option<String>), ApiError> {
    let given = |field: &str| match body.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => text(field, value).map(Some),
    };
    Ok((given("question")?, given("answer")?))
}

/// Changes draft `id`'s question or answer, `{"question", "answer"}`, as `proofkin standin
/// learn edit` does; refused, naming the field, for an empty or too long one, or a draft that
/// doesn't wait (`draft`).
pub(super) async fn edit(
    State(s): State<AppState>,
    Path(id): Path<u32>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("draft", &body)?;
    only("draft", body, &["question", "answer"])?;
    let (question, answer) = edits(body)?;
    if question.is_none() && answer.is_none() {
        return Err(refused("draft", "give the question or the answer"));
    }
    let profile = s.profile_now();
    learning::edit(&profile, id, question.as_deref(), answer.as_deref())
        .map_err(|(field, e)| refused(field, format!("{e:#}")))?;
    Ok(Json(view(&profile)?))
}

/// Approves draft `id`, as `proofkin standin learn approve` does: `{"topic", "question",
/// "answer"}`, with the owner's edits, if any, made first. Its FAQ entry joins the topic, in
/// the topic's source for the draft's place. Refused, naming the field and keeping the draft,
/// for a draft that doesn't wait (`draft`), an edit that isn't one (`question`, `answer`), and
/// a topic the stand-in doesn't have, one with 20 sources already, or a label its askers may
/// not get (`topic`). Answers what Learn from this place keeps, with the entry's source as
/// `source`.
pub(super) async fn approve(
    State(s): State<AppState>,
    Path(id): Path<u32>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("draft", &body)?;
    only("draft", body, &["topic", "question", "answer"])?;
    let topic = match body.get("topic") {
        None | Some(Value::Null) => String::new(),
        Some(topic) => text("topic", topic)?,
    };
    if topic.trim().is_empty() {
        return Err(refused("topic", "choose the topic the entry joins"));
    }
    let (question, answer) = edits(body)?;
    let profile = s.profile_now();
    if question.is_some() || answer.is_some() {
        learning::edit(&profile, id, question.as_deref(), answer.as_deref())
            .map_err(|(field, e)| refused(field, format!("{e:#}")))?;
    }
    let now = chrono::Utc::now().timestamp();
    let (_, source) = learning::approve(&profile, id, &topic, now)
        .map_err(|(field, e)| refused(field, format!("{e:#}")))?;
    let mut answer = view(&profile)?;
    answer["source"] = super::standin_sources::source_view(&source);
    Ok(Json(answer))
}

/// Rejects draft `id`, as `proofkin standin learn reject` does: it is deleted, and nothing of
/// it is kept. Refused (`draft`) for a draft that doesn't wait.
pub(super) async fn reject(
    State(s): State<AppState>,
    Path(id): Path<u32>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    learning::reject(&profile, id).map_err(|e| refused("draft", format!("{e:#}")))?;
    Ok(Json(view(&profile)?))
}
