//! The web UI's API for the sharing scopes of the knowledge base's topics and the profile's own
//! skills (#1551, see [`crate::knowledge::scope`]): who each may go to in a plan step's prompt,
//! and the owner's changes to that and to a topic's personal mark. Behind the web UI's token,
//! so only the owner changes them; other agents (MCP, A2A) have no tool for it. A topic or
//! skill is named by its name, never its text.

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, bad_request, internal};
use crate::knowledge::scope::{Scope, Sharing};

/// A change to a topic's or skill's sharing, as the Knowledge page sends it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ScopeChange {
    /// private, own, peers or any; none: the scope stays as it is.
    #[serde(default)]
    scope: Option<String>,
    /// For peers: the peers (`@name`) and squads (`#name`) it goes to besides the owner's own.
    #[serde(default)]
    peers: Vec<String>,
    #[serde(default)]
    squads: Vec<String>,
    /// For a topic: mark it personal, or not; none: the mark stays as it is.
    #[serde(default)]
    personal: Option<bool>,
}

impl ScopeChange {
    /// The scope it gives, if it gives one.
    fn scope(&self) -> Result<Option<Scope>, ApiError> {
        match &self.scope {
            Some(name) => Scope::parse(name, &self.peers, &self.squads)
                .map(Some)
                .map_err(|e| bad_request(format!("{e:#}"))),
            None if !self.peers.is_empty() || !self.squads.is_empty() => {
                Err(bad_request("Peers and squads go with the scope peers."))
            }
            None => Ok(None),
        }
    }
}

fn not_found(error: String) -> ApiError {
    (StatusCode::NOT_FOUND, Json(json!({ "error": error })))
}

/// Fails unless the knowledge base has `topic`: 404 if it hasn't, 400 for a name no topic can
/// have.
fn topic_exists(s: &AppState, topic: &str) -> Result<(), ApiError> {
    let found = s
        .info
        .profile
        .knowledge()
        .read_if_exists(topic)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    match found {
        Some(_) => Ok(()),
        None => Err(not_found(format!("There is no topic '{topic}'."))),
    }
}

/// What `name`'s sharing is: one of the profile's own skills', none for a built-in or plugin
/// skill (400: those go with every step that names them), 404 for no skill.
fn skill_sharing(s: &AppState, name: &str) -> Result<Sharing, ApiError> {
    let skills = s.info.profile.skills();
    match skills.sharing(name).map_err(internal)? {
        Some(sharing) => Ok(sharing),
        None if skills.text(name).is_ok() => Err(bad_request(format!(
            "'{name}' isn't a skill of your own: built-in and plugin skills go with every step \
             that names them."
        ))),
        None => Err(not_found(format!("There is no skill '{name}'."))),
    }
}

/// A topic's sharing: `{"topic", "sharing": {"scope", "peers", "squads", "why", "personal"}}`.
pub(super) async fn topic_scope(
    State(s): State<AppState>,
    Path(topic): Path<String>,
) -> Result<Json<Value>, ApiError> {
    topic_exists(&s, &topic)?;
    let sharing = s
        .info
        .profile
        .knowledge()
        .sharing(&topic)
        .map_err(internal)?;
    Ok(Json(json!({ "topic": topic, "sharing": sharing })))
}

/// The owner marks a topic personal or not, or gives it a scope; answers its sharing now. A
/// topic marked personal is private until it gets another scope.
pub(super) async fn change_topic_scope(
    State(s): State<AppState>,
    Path(topic): Path<String>,
    body: Result<Json<ScopeChange>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|error| bad_request(error.body_text()))?;
    let scope = body.scope()?;
    if scope.is_none() && body.personal.is_none() {
        return Err(bad_request(
            "Give the topic a scope (private, own, peers or any), or say whether it is personal.",
        ));
    }
    topic_exists(&s, &topic)?;
    let sharing = s
        .info
        .profile
        .knowledge()
        .set_sharing(&topic, scope, body.personal)
        .map_err(internal)?;
    let personal = if sharing.personal {
        ", marked personal"
    } else {
        ""
    };
    s.system(
        "info",
        format!("Topic {topic}: sharing scope {}{personal}", sharing.scope),
    );
    // The knowledge list is part of the ops view.
    s.send(json!({ "type": "ops" }));
    Ok(Json(json!({ "topic": topic, "sharing": sharing })))
}

/// One of the profile's own skills' sharing: `{"skill", "sharing": {"scope", "peers",
/// "squads", "why"}}`.
pub(super) async fn skill_scope(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let sharing = skill_sharing(&s, &name)?;
    Ok(Json(json!({ "skill": name, "sharing": sharing })))
}

/// The owner gives one of the profile's own skills a scope; answers its sharing now.
pub(super) async fn change_skill_scope(
    State(s): State<AppState>,
    Path(name): Path<String>,
    body: Result<Json<ScopeChange>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|error| bad_request(error.body_text()))?;
    if body.personal.is_some() {
        return Err(bad_request("Only topics are marked personal."));
    }
    let Some(scope) = body.scope()? else {
        return Err(bad_request(
            "Give the skill a scope: private, own, peers or any.",
        ));
    };
    skill_sharing(&s, &name)?;
    let sharing = s
        .info
        .profile
        .skills()
        .set_scope(&name, scope)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    s.system(
        "info",
        format!("Skill {name}: sharing scope {}", sharing.scope),
    );
    s.send(json!({ "type": "tools" }));
    Ok(Json(json!({ "skill": name, "sharing": sharing })))
}
