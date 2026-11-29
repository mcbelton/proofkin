//! The owner's one-time machine invite codes never go through state or the activity feed.

use axum::Json;
use axum::extract::{Path, State, rejection::JsonRejection};
use axum::http::header;
use axum::response::IntoResponse;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, bad_request, internal};
use crate::invite::{self, Setup};
use crate::{Profile, Ticket};

fn profile(app: &Shared) -> Result<&Profile, ApiError> {
    if !app.can_invite {
        return Err(bad_request("This agent can't invite other machines."));
    }
    Ok(&app.info.profile)
}

pub(super) async fn list(State(app): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let open = invite::open_invites(profile(&app)?).map_err(internal)?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(open)))
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct NewInvite {
    name: Option<String>,
    shares: Vec<String>,
    checks: Vec<String>,
    model: Option<String>,
    effort: Option<String>,
    expires: Option<String>,
}

fn invalid(error: anyhow::Error) -> ApiError {
    bad_request(format!("{error:#}"))
}

pub(super) async fn create(
    State(app): State<AppState>,
    body: Result<Json<NewInvite>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let profile = profile(&app)?.clone();
    let Json(body) = body.map_err(|error| bad_request(error.body_text()))?;
    let lifetime = body
        .expires
        .as_deref()
        .map(invite::parse_lifetime)
        .transpose()
        .map_err(bad_request)?
        .unwrap_or(invite::DEFAULT_LIFETIME);
    let setup =
        Setup::from_args(&body.shares, &body.checks, body.model, body.effort).map_err(invalid)?;
    let ticket = Ticket {
        name: profile.name.clone(),
        addr: app.agent.addr(),
    };
    let code = tokio::task::spawn_blocking(move || {
        let name = body
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        invite::create_with_ticket(&profile, name, setup, lifetime, |_| Ok(ticket))
    })
    .await
    .map_err(internal)?
    .map_err(invalid)?;
    app.send(json!({ "type": "invites" }));
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "code": code })),
    ))
}

pub(super) async fn revoke(
    State(app): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = profile(&app)?.clone();
    tokio::task::spawn_blocking(move || invite::revoke(&profile, &name))
        .await
        .map_err(internal)?
        .map_err(invalid)?;
    app.send(json!({ "type": "invites" }));
    Ok(Json(json!({ "ok": true })))
}
