//! The owner's name, as Settings › General and the Stand-in dialog's General tab show it and
//! change it (`proofkin profile set name`, see [`Profile::display_name`]): what the
//! stand-in's replies, its default label, its digest and Try it call them. It is the
//! profile's, not the stand-in's, and setting it renames nothing.

use axum::Json;
use axum::extract::State;
use serde_json::{Value, json};

use super::standin::{object, only, refused, text};
use super::{ApiError, AppState, internal};
use crate::profile::{MAX_DISPLAY_NAME_CHARS, Profile, check_display_name};

/// The owner's name in `profile`: the name they are called (`name`), the one they gave
/// themselves (`set`, null for none), the one they have without it (`default`) and where that
/// comes from (`default_from`: `workiq`, the display name of their Work IQ account, or
/// `profile`, the profile's name), the profile's name, and the most characters a name may
/// have (`max_chars`).
pub(super) fn view(profile: &Profile) -> Value {
    let workiq = profile.workiq_name();
    let default_from = if workiq.is_some() {
        "workiq"
    } else {
        "profile"
    };
    json!({
        "name": profile.display_name(),
        "set": profile.config.display_name,
        "default": workiq.unwrap_or_else(|| profile.name.clone()),
        "default_from": default_from,
        "profile": profile.name,
        "max_chars": MAX_DISPLAY_NAME_CHARS,
    })
}

/// `value`, the field `name` of a request, as the name to set: text, trimmed, or empty (or
/// null) to clear it. Refused, naming the field `name`, as [`check_display_name`] says.
pub(super) fn checked(value: &Value) -> Result<String, ApiError> {
    let name = match value {
        Value::Null => String::new(),
        name => text("name", name)?,
    };
    let checked = check_display_name(&name).map_err(|e| refused("name", format!("{e:#}")))?;
    Ok(checked.unwrap_or_default())
}

/// The owner's name (see [`view`]).
pub(super) async fn get(State(s): State<AppState>) -> Json<Value> {
    Json(view(&s.profile_now()))
}

/// Sets the owner's name, `{"name"}`, as `proofkin profile set name` does: empty or null
/// clears it. Refuses a name of more than one line or [`MAX_DISPLAY_NAME_CHARS`] characters,
/// naming the field `name` and changing nothing. Answers the name as [`view`] gives it.
pub(super) async fn put(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("name", &body)?;
    only("name", body, &["name"])?;
    let name = checked(body.get("name").unwrap_or(&Value::Null))?;
    s.profile_now()
        .set_display_name(&name)
        .map_err(|e| internal(format!("{e:#}")))?;
    Ok(Json(view(&s.profile_now())))
}
