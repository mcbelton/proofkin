//! The web UI's API for the owner's knowledge beyond its sharing scope (#1551, see
//! [`crate::agent::KnowledgeAsk`]): the approvals plan steps wait for to share a topic or skill
//! with a peer outside its scope, the owner's answers (share it this once or widen its scope for
//! good; refuse and run the step without it, or stop the step), the delegated knowledge
//! approvals setting, and the knowledge other people's agents shared in tasks here, which this
//! agent keeps only as its owner says. Behind the web UI's token, so only the owner answers:
//! the peer a share goes to has no way to. Everything is named by its name, size and hash,
//! never its text.

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, bad_request, internal};
use crate::agent::{KNOWLEDGE_OWNER, KnowledgeAnswer, KnowledgeAsk};
use crate::knowledge::scope::{Kind, Scope};

fn not_found(error: String) -> ApiError {
    (StatusCode::NOT_FOUND, Json(json!({ "error": error })))
}

/// The approvals plan steps wait for to share knowledge beyond its scope:
/// `{"approvals": [{"id", "run", "step", "kind", "name", "scope", "chars", "sha256", "peer",
/// "peer_id", "why"}]}`.
pub(super) async fn approvals(State(s): State<AppState>) -> Json<Value> {
    let approvals: Vec<Value> = s
        .agent
        .knowledge_asks()
        .into_iter()
        .map(|(id, ask)| {
            let mut value = json!(ask);
            value["id"] = json!(id);
            value
        })
        .collect();
    Json(json!({ "approvals": approvals }))
}

/// The owner's answer to a knowledge approval.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AnswerBody {
    /// Share it with the peer; false: refuse.
    share: bool,
    /// Shared: also widen its scope for good to this peer (`@name`) or squad (`#name`).
    #[serde(default)]
    widen: Option<String>,
    /// Refused: stop the step rather than run it without it.
    #[serde(default)]
    stop: bool,
}

/// The scope `ask`'s topic or skill gets when an approval widens it for good to `to` (see
/// [`Scope::widened`]), not written yet.
fn wider(s: &AppState, ask: &KnowledgeAsk, to: &str) -> Result<Scope, ApiError> {
    let profile = &s.info.profile;
    let now = match ask.kind {
        Kind::Topic => profile.knowledge().sharing(&ask.name).map_err(internal)?,
        Kind::Skill => profile
            .skills()
            .sharing(&ask.name)
            .map_err(internal)?
            .ok_or_else(|| not_found(format!("There is no skill '{}'.", ask.name)))?,
    };
    now.scope
        .widened(to)
        .map_err(|e| bad_request(format!("{e:#}")))
}

/// Gives `ask`'s topic or skill `scope` for good.
fn widen(s: &AppState, ask: &KnowledgeAsk, scope: Scope) -> anyhow::Result<()> {
    let profile = &s.info.profile;
    match ask.kind {
        Kind::Topic => profile
            .knowledge()
            .set_sharing(&ask.name, Some(scope), None)
            .map(|_| ()),
        Kind::Skill => profile.skills().set_scope(&ask.name, scope).map(|_| ()),
    }
}

/// The owner answers knowledge approval `id`: shares it (this once, or with its scope widened
/// for good), or refuses it (the step runs without it, or stops). Answers what was decided.
pub(super) async fn answer(
    State(s): State<AppState>,
    Path(id): Path<u64>,
    body: Result<Json<AnswerBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|error| bad_request(error.body_text()))?;
    if body.share && body.stop {
        return Err(bad_request(
            "Share it, or refuse it and stop the step: not both.",
        ));
    }
    if !body.share && body.widen.is_some() {
        return Err(bad_request("Only sharing it widens its scope."));
    }
    let ask = s.agent.knowledge_ask(id).ok_or_else(|| {
        not_found(format!(
            "There is no approval {id} waiting to share knowledge."
        ))
    })?;
    let wider = match body.widen.as_deref().map(str::trim) {
        Some("") => return Err(bad_request("Name a peer (@name) or a squad (#name).")),
        Some(to) => Some(wider(&s, &ask, to)?),
        None => None,
    };
    let widened = wider.as_ref().map(Scope::to_string);
    let answer = KnowledgeAnswer {
        share: body.share,
        by: KNOWLEDGE_OWNER.to_owned(),
        widened: widened.clone(),
        stop: body.stop,
    };
    // Answered before its scope widens: the step that asked takes the answer, and who gave
    // it, whether it looks before the wider scope is written or after.
    s.agent
        .answer_knowledge(id, answer.clone())
        .map_err(|e| not_found(format!("{e:#}")))?;
    let what = format!("{} {} with {}", ask.kind, ask.name, ask.peer);
    if let Some(scope) = wider
        && let Err(e) = widen(&s, &ask, scope)
    {
        let error = format!("You shared {what} this once, but its scope couldn't widen: {e:#}");
        s.system("error", error.clone());
        return Err(internal(error));
    }
    s.system(
        "info",
        match (&answer, &widened) {
            (a, Some(scope)) if a.share => {
                format!("You shared {what}, and widened its scope for good: {scope}")
            }
            (a, None) if a.share => format!("You shared {what} for step {}", ask.step),
            (a, _) if a.stop => format!("You refused to share {what}: step {} stops", ask.step),
            _ => format!(
                "You refused to share {what}: step {} runs without it",
                ask.step
            ),
        },
    );
    Ok(Json(json!({ "answered": id, "answer": answer })))
}

/// The delegated knowledge approvals setting: `{"enabled"}`.
pub(super) async fn delegate_setting(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(bad_request)?;
    Ok(Json(
        json!({ "enabled": profile.config.delegate_knowledge }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DelegateBody {
    enabled: bool,
}

/// Turns delegated knowledge approvals on or off.
pub(super) async fn change_delegate_setting(
    State(s): State<AppState>,
    body: Result<Json<DelegateBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|error| bad_request(error.body_text()))?;
    s.info
        .profile
        .set_delegate_knowledge(body.enabled)
        .map_err(bad_request)?;
    let fresh = s.info.profile.reload().map_err(bad_request)?;
    s.system(
        "info",
        if fresh.config.delegate_knowledge {
            "Delegated knowledge approvals on: the boss approves sharing your topics without \
             labels that aren't marked personal"
        } else {
            "Delegated knowledge approvals off: you approve each share beyond its scope"
        },
    );
    s.send(json!({ "type": "plan-settings" }));
    Ok(Json(json!({ "enabled": fresh.config.delegate_knowledge })))
}

/// The knowledge other people's agents shared in tasks here, waiting for the owner:
/// `{"received": [{"id", "from", "from_id", "task_id", "at_ms", "parts": [{"kind", "name",
/// "chars", "sha256", "keepable"}], "lesson"}]}`.
pub(super) async fn received(State(s): State<AppState>) -> Json<Value> {
    Json(json!({ "received": s.agent.received_knowledge() }))
}

/// A topic shared here to keep as one of the owner's own.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SaveAs {
    /// The shared topic's name.
    name: String,
    /// The name of the topic it becomes; none: its own.
    #[serde(default, rename = "as")]
    topic: Option<String>,
}

/// What the owner keeps of received knowledge.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct KeepBody {
    /// Topics to keep as the owner's own.
    #[serde(default)]
    save: Vec<SaveAs>,
    /// Let this agent's memory learn from the task that carried it.
    #[serde(default)]
    learn: bool,
}

/// The owner keeps what received knowledge `id` carried, as they say: answers what was kept.
pub(super) async fn keep(
    State(s): State<AppState>,
    Path(id): Path<u64>,
    body: Result<Json<KeepBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|error| bad_request(error.body_text()))?;
    let save: Vec<(String, String)> = body
        .save
        .into_iter()
        .map(|save| {
            let topic = save.topic.unwrap_or_else(|| save.name.clone());
            (save.name, topic)
        })
        .collect();
    let kept = s
        .agent
        .keep_received(id, &s.info.profile.knowledge(), &save, body.learn)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    s.system("info", format!("You kept {}", kept.join("; ")));
    s.send(json!({ "type": "ops" }));
    Ok(Json(json!({ "kept": kept })))
}

/// The owner keeps nothing of received knowledge `id`.
pub(super) async fn drop_received(
    State(s): State<AppState>,
    Path(id): Path<u64>,
) -> Result<Json<Value>, ApiError> {
    if !s.agent.drop_received(id) {
        return Err(not_found(format!("There is no received knowledge {id}.")));
    }
    Ok(Json(json!({ "dropped": id })))
}
