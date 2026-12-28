use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, bad_request, internal};
use crate::retro::{self, Change, Feedback};

/// The lessons with what the drafter does with each (`drafter`), as the dialog shows them.
fn lessons_json(text: &str) -> Value {
    json!(
        retro::listed(text)
            .into_iter()
            .map(|(lesson, reading)| {
                let mut row = json!(lesson);
                row["drafter"] = json!(reading);
                row
            })
            .collect::<Vec<_>>()
    )
}

pub(super) fn topic_json(topic: &str, text: &str) -> Value {
    let mut result = json!({ "topic": topic, "text": text });
    if topic == retro::TOPIC {
        result["lessons"] = lessons_json(text);
    }
    result
}

/// The lessons as they are now, after a change.
fn lessons_now(s: &AppState) -> Value {
    let text = s
        .info
        .profile
        .knowledge()
        .read(retro::TOPIC)
        .unwrap_or_default();
    s.send(json!({ "type": "ops" }));
    json!({ "lessons": lessons_json(&text) })
}

fn gone() -> ApiError {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "That lesson is no longer in plan-lessons." })),
    )
}

pub(super) async fn delete_lesson(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let kb = s.info.profile.knowledge();
    if !retro::remove(&kb, &id).map_err(internal)? {
        return Err(gone());
    }
    s.send(json!({ "type": "ops" }));
    Ok(Json(json!({ "removed": id })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LessonChange {
    /// useful, not_useful or none.
    feedback: Option<String>,
    pinned: Option<bool>,
}

/// The owner's Useful, Not useful or Pin on one lesson; answers the lessons as they are now.
pub(super) async fn change_lesson(
    State(s): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<LessonChange>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|error| bad_request(error.body_text()))?;
    let change = match (body.feedback.as_deref(), body.pinned) {
        (Some("useful"), None) => Change::Feedback(Some(Feedback::Useful)),
        (Some("not_useful"), None) => Change::Feedback(Some(Feedback::NotUseful)),
        (Some("none"), None) => Change::Feedback(None),
        (None, Some(pinned)) => Change::Pinned(pinned),
        (Some(_), None) => {
            return Err(bad_request("feedback is useful, not_useful or none."));
        }
        _ => return Err(bad_request("Give either feedback or pinned.")),
    };
    let kb = s.info.profile.knowledge();
    if !retro::change(&kb, &id, change).map_err(internal)? {
        return Err(gone());
    }
    Ok(Json(lessons_now(&s)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NewLesson {
    text: String,
}

/// A lesson in the owner's words, added to plan-lessons (`POST /api/kb/plan-lessons`); answers
/// its id and the lessons as they are now.
pub(super) async fn add_lesson(
    State(s): State<AppState>,
    Path(topic): Path<String>,
    body: Result<Json<NewLesson>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    if topic != retro::TOPIC {
        return Err(bad_request(format!(
            "Only {} takes lessons one at a time; add other topics with New topic on the \
             Knowledge page, or with proofkin kb add.",
            retro::TOPIC
        )));
    }
    let Json(body) = body.map_err(|error| bad_request(error.body_text()))?;
    let kb = s.info.profile.knowledge();
    let id = retro::add(&kb, &body.text, crate::runs::unix_now())
        .map_err(internal)?
        .map_err(bad_request)?;
    let mut answer = lessons_now(&s);
    answer["added"] = json!(id);
    Ok(Json(answer))
}
