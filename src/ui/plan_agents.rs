//! The plan editor's recommended factory agents (#3048): which proven agents a plan's model
//! steps could act as, and accepting, changing or declining a recommendation
//! ([`crate::plan::agent_picks`]). A plan may name its peers by the names the owner shows them
//! by: they are read as their real names (#1890), and the plan comes back as it was sent, with
//! only the step's `agent=` added.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, PlanBody, Shared, bad_request, internal};
use crate::factory::store::FactoryStore;
use crate::factory::{RefusalKind, refusal_kind};
use crate::plan::Plan;
use crate::plan::agent_picks::{self, Choice, Declines, Picks};

#[derive(Deserialize)]
pub(super) struct PickBody {
    text: String,
    step: String,
    /// `name@version` as it was shown; to decline, its name will do.
    agent: String,
}

/// What plan `text`'s steps are recommended, its peers by their real names: none for a plan
/// that doesn't parse, for the check to say why.
pub(super) fn picks_of(s: &Shared, text: &str) -> Picks {
    let Ok(plan) = Plan::parse(text) else {
        return Picks::default();
    };
    let profile = s.profile_now();
    let store = FactoryStore::of(&profile);
    agent_picks::recommend(
        &plan,
        &agent_picks::candidates(&store, &s.agent.id().to_string()),
        &s.agent.peers(),
        &Declines::of(&store),
    )
    .with_releases(&profile.skills())
}

/// `POST /api/plans/agents`: what plan `text`'s model steps are recommended, and the steps
/// whose `agent=` is kept.
pub(super) async fn plan_agents(
    State(s): State<AppState>,
    Json(body): Json<PlanBody>,
) -> Json<Picks> {
    s.agent.settle_peers().await;
    let text = s.shown_names().real_targets(&body.text);
    Json(picks_of(&s, &text))
}

/// `POST /api/plans/agents/accept`: the plan with the step acting as the agent it is
/// recommended, the release that was shown.
pub(super) async fn accept_plan_agent(
    State(s): State<AppState>,
    Json(body): Json<PickBody>,
) -> Result<Json<Value>, ApiError> {
    assign(&s, body, Choice::Accept).await
}

/// `POST /api/plans/agents/change`: the plan with the step acting as another of the agents
/// that suit it.
pub(super) async fn change_plan_agent(
    State(s): State<AppState>,
    Json(body): Json<PickBody>,
) -> Result<Json<Value>, ApiError> {
    assign(&s, body, Choice::Change).await
}

/// Answers `{text, recommendations, kept}`: the plan as edited, and what it is recommended now.
async fn assign(s: &Shared, body: PickBody, choice: Choice) -> Result<Json<Value>, ApiError> {
    s.agent.settle_peers().await;
    let real = s.shown_names().real_targets(&body.text);
    let store = FactoryStore::of(&s.profile_now());
    let edited = agent_picks::assign(
        &body.text,
        &real,
        &body.step,
        &body.agent,
        choice,
        &agent_picks::candidates(&store, &s.agent.id().to_string()),
        &s.agent.peers(),
        &Declines::of(&store),
    )
    .map_err(refused)?;
    let picks = picks_of(s, &s.shown_names().real_targets(&edited));
    let mut answer = json!(picks);
    answer["text"] = json!(edited);
    Ok(Json(answer))
}

/// `POST /api/plans/agents/decline`: remembers that the step's words aren't to be recommended
/// the agent, and answers what the plan is recommended now.
pub(super) async fn decline_plan_agent(
    State(s): State<AppState>,
    Json(body): Json<PickBody>,
) -> Result<Json<Picks>, ApiError> {
    s.agent.settle_peers().await;
    let real = s.shown_names().real_targets(&body.text);
    let store = FactoryStore::of(&s.profile_now());
    agent_picks::decline(&store, &real, &body.step, &body.agent).map_err(refused)?;
    Ok(Json(picks_of(&s, &real)))
}

/// A refusal as the page shows it: 404 for an unknown step, 400 for a request that can't be
/// right, 409 for one things as they are refuse.
fn refused(e: anyhow::Error) -> ApiError {
    let message = format!("{e:#}");
    match refusal_kind(&e) {
        Some(RefusalKind::NotFound) => (StatusCode::NOT_FOUND, Json(json!({ "error": message }))),
        Some(RefusalKind::Invalid | RefusalKind::Unprocessable) => bad_request(message),
        Some(RefusalKind::Conflict) => (StatusCode::CONFLICT, Json(json!({ "error": message }))),
        None => internal(message),
    }
}
