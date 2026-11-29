use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde_json::{Value, json};

use super::{ApiError, AppState, internal};
use crate::retro;

pub(super) fn topic_json(topic: &str, text: &str) -> Value {
    let mut result = json!({ "topic": topic, "text": text });
    if topic == retro::TOPIC {
        result["lessons"] = json!(retro::lessons(text).collect::<Vec<_>>());
    }
    result
}

pub(super) async fn delete_lesson(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let kb = s.info.profile.knowledge();
    if !retro::remove(&kb, &id).map_err(internal)? {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "That lesson is no longer in plan-lessons." })),
        ));
    }
    s.send(json!({ "type": "ops" }));
    Ok(Json(json!({ "removed": id })))
}
