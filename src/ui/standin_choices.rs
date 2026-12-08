//! What the Stand-in dialog's General tab picks from (see docs/stand-in.md): the models the
//! stand-in's provider offers that the profile allows, with the profile's default model, for
//! its Model picker; and the factory's stand-in agents, those whose active release the
//! stand-in can use, for its Stand-in agent picker. Choosing changes nothing: the dialog saves
//! what is picked with `PUT /api/standin`, checked as `proofkin standin model` and `agent`
//! check it.

use axum::Json;
use axum::extract::State;
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, internal};
use crate::factory::FactoryStore;
use crate::llm::Provider;
use crate::profile::Profile;
use crate::standin::agent_release;

/// The models and the stand-in agents the General tab offers.
pub(super) async fn choices(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    // The stand-in's model runs on the first provider the profile is signed in to.
    let models = match crate::plan_draft::signed_in(&profile).first().copied() {
        Some(provider) => models_of(&s, &profile, provider).await,
        None => json!({ "provider": null, "models": [], "default": null, "error": null }),
    };
    let agents = agents_of(&profile)?;
    Ok(Json(json!({ "model": models, "agents": agents })))
}

/// The models `provider` offers `profile`'s account that it allows (those it allows when the
/// provider lists none), the profile's default model for it (none: the provider's own), and
/// why listing them failed, if it did.
async fn models_of(s: &Shared, profile: &Profile, provider: Provider) -> Value {
    let choice = crate::models::choice(&profile.models(), provider);
    let (listed, errors) = super::models::listed(s, profile, &[provider]).await;
    let mut models: Vec<Value> = listed
        .get(&provider)
        .into_iter()
        .flatten()
        .filter(|m| m.policy.is_none() && choice.allows(&m.id))
        .map(|m| json!({ "id": m.id, "name": m.name }))
        .collect();
    if models.is_empty() {
        models = choice
            .allowed
            .iter()
            .map(|id| json!({ "id": id, "name": id }))
            .collect();
    }
    json!({
        "provider": provider,
        "models": models,
        "default": choice.pick(None).ok().flatten(),
        "error": errors.get(&provider),
    })
}

/// The factory's agents the stand-in can answer by (see [`agent_release`]), by name, each
/// with its active release and the model it was released on.
fn agents_of(profile: &Profile) -> Result<Vec<Value>, ApiError> {
    let names = FactoryStore::of(profile)
        .names()
        .map_err(|e| internal(format!("{e:#}")))?;
    Ok(names
        .iter()
        .filter_map(|name| agent_release(profile, name).ok())
        .map(|release| {
            json!({
                "name": release.name,
                "release": release.describe(),
                "model": release.route.to_string(),
            })
        })
        .collect())
}
