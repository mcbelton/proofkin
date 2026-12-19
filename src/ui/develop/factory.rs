//! A lead session's agent suggestions (#3047, see [`crate::develop::factory`]): which agent of
//! the owner's factory fits the work they describe, by the factory's reuse rules (#3046), the
//! candidates to choose from when not exactly one does, or the new agent to draft when none
//! does; and using one, creating the draft or dismissing the suggestion. Owner-only, behind
//! the web UI's token: the suggestion stays on the session, out of its messages and the lead's
//! turns. Using an agent or creating a draft needs `"confirm": true`; none of it grants access,
//! releases or deploys anything.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::super::releases::refused;
use super::{ApiError, AppState, find, internal, now, view};
use crate::develop::Sessions;
use crate::develop::factory::{self as suggestions, Created};
use crate::factory::{Catalog, FactoryStore};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::ui) struct SuggestBody {
    /// The work to match; none: the owner's latest message.
    #[serde(default)]
    goal: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::ui) struct AnswerBody {
    /// The suggestion's id.
    suggestion: String,
    #[serde(default)]
    confirm: bool,
    /// For a draft: the name to create it by, instead of the suggested one.
    #[serde(default)]
    name: Option<String>,
    /// To use an agent: which of the suggestion's (none: the one it picked).
    #[serde(default)]
    agent: Option<String>,
}

fn catalog(s: &AppState) -> Result<Catalog, ApiError> {
    Catalog::of(&s.profile_now()).map_err(internal)
}

/// The owner's identity key, which signs the releases and reports a match must have here.
fn owner_id(s: &AppState) -> String {
    s.agent.id().to_string()
}

fn gone() -> ApiError {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "no such session at hand: restore it from the archive first" })),
    )
}

/// `POST /api/develop/sessions/{id}/factory`: suggests the agent that fits `goal` (none: the
/// owner's latest message) by the factory's reuse rules, with why it fits; else the candidates
/// with a new agent prefilled from it; else that new agent.
pub(in crate::ui) async fn suggest(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<SuggestBody>,
) -> Result<Json<Value>, ApiError> {
    find(&s, &id)?;
    let catalog = catalog(&s)?;
    let session = suggestions::suggest(
        &Sessions::of(&s.info.profile),
        &id,
        body.goal.as_deref(),
        &FactoryStore::of(&s.info.profile),
        &owner_id(&s),
        &catalog,
        now(),
    )
    .map_err(refused)?
    .ok_or_else(gone)?;
    s.send(json!({ "type": "develop", "session": id }));
    Ok(Json(view(&s, &session)))
}

/// `POST /api/develop/sessions/{id}/factory/use`: with `"confirm": true`, uses the suggested
/// agent's release for the work (`agent`: which of a choice's), and answers the plan step that
/// runs it (`step`).
pub(in crate::ui) async fn use_agent(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<AnswerBody>,
) -> Result<Json<Value>, ApiError> {
    find(&s, &id)?;
    if body.name.is_some() {
        return Err(refused(crate::factory::invalid(
            "name is for creating a draft: leave it out to use an agent",
        )));
    }
    let (session, fit) = suggestions::use_agent(
        &Sessions::of(&s.info.profile),
        &id,
        &body.suggestion,
        body.agent.as_deref(),
        body.confirm,
        &FactoryStore::of(&s.info.profile),
        &owner_id(&s),
        now(),
    )
    .map_err(refused)?
    .ok_or_else(gone)?;
    s.send(json!({ "type": "develop", "session": id }));
    Ok(Json(json!({
        "session": view(&s, &session),
        "agent": fit.agent,
        "version": fit.version,
        "step": suggestions::plan_step(&fit),
    })))
}

/// `POST /api/develop/sessions/{id}/factory/dismiss`: dismisses the suggestion; a dismissed
/// agent isn't suggested again in the session.
pub(in crate::ui) async fn dismiss(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<AnswerBody>,
) -> Result<Json<Value>, ApiError> {
    find(&s, &id)?;
    let session =
        suggestions::dismiss(&Sessions::of(&s.info.profile), &id, &body.suggestion, now())
            .map_err(refused)?
            .ok_or_else(gone)?;
    s.send(json!({ "type": "develop", "session": id }));
    Ok(Json(view(&s, &session)))
}

/// `POST /api/develop/sessions/{id}/factory/draft`: with `"confirm": true`, creates the
/// suggested agent's draft in the owner's factory (by `name`, if given), and answers 201 with
/// its name, its check's problems and where to read it (`draft`).
pub(in crate::ui) async fn create_draft(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<AnswerBody>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    find(&s, &id)?;
    if body.agent.is_some() {
        return Err(refused(crate::factory::invalid(
            "agent is for using an agent: leave it out to create the draft",
        )));
    }
    let catalog = catalog(&s)?;
    let (session, Created { name, problems }) = suggestions::create_draft(
        &Sessions::of(&s.info.profile),
        &id,
        &body.suggestion,
        body.confirm,
        body.name.as_deref(),
        &FactoryStore::of(&s.info.profile),
        &catalog,
        &crate::ui::factory::owner(&s),
        now(),
    )
    .map_err(refused)?
    .ok_or_else(gone)?;
    s.send(json!({ "type": "develop", "session": id }));
    s.send(json!({ "type": "factory" }));
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "session": view(&s, &session),
            "name": name,
            "problems": problems,
            "draft": format!("/api/factory/drafts/{name}"),
        })),
    ))
}
