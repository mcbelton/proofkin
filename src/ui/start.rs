//! Get started's page (ui/start.js): its steps (see [`crate::start`]), the GitHub account's
//! repositories to pick one from, sharing a local folder, and choosing this machine.

use axum::Json;
use axum::extract::{Query, State};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, bad_request, internal};
use crate::Access;

fn invalid(error: anyhow::Error) -> ApiError {
    bad_request(format!("{error:#}"))
}

/// Whether Get started shows (no linked repository or shared folder yet), its steps, and
/// what they're made from, with the GitHub CLI's accounts to sign in with.
pub(super) async fn state(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let accounts = tokio::task::spawn_blocking(crate::github::gh_accounts)
        .await
        .unwrap_or_default();
    let facts = crate::start::facts(&profile, &accounts).map_err(internal)?;
    Ok(Json(json!({
        "show": facts.show(),
        "steps": facts.steps(),
        "facts": facts,
        "accounts": accounts,
        "scopes": crate::start::SCOPES,
    })))
}

#[derive(Deserialize)]
pub(super) struct MachineBody {
    here: bool,
}

/// The owner chose this machine to run the work (or no longer does).
pub(super) async fn machine(
    State(s): State<AppState>,
    Json(body): Json<MachineBody>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    crate::start::set_here(&profile, body.here).map_err(internal)?;
    state(State(s)).await
}

#[derive(Deserialize)]
pub(super) struct RepoQuery {
    #[serde(default)]
    q: String,
}

/// The profile's GitHub account's repositories whose `owner/repo` has `q` in it, the latest
/// pushed first (30 at most, from its 100 latest).
pub(super) async fn repos(
    State(s): State<AppState>,
    Query(query): Query<RepoQuery>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let creds = profile.github().map_err(invalid)?;
    let answer = crate::tracker::GhApi::new(creds)
        .rest("GET", "user/repos?per_page=100&sort=pushed", None)
        .await
        .map_err(invalid)?;
    let wanted = query.q.trim().to_lowercase();
    let repos: Vec<Value> = answer
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|repo| {
            let slug = repo["full_name"].as_str()?;
            slug.to_lowercase().contains(&wanted).then(|| {
                json!({
                    "slug": slug,
                    "private": repo["private"].as_bool().unwrap_or(false),
                    "description": repo["description"].as_str().unwrap_or_default(),
                })
            })
        })
        .take(30)
        .collect();
    Ok(Json(json!({ "repos": repos })))
}

#[derive(Deserialize)]
pub(super) struct FolderBody {
    name: String,
    path: String,
    /// `name=command` lines.
    #[serde(default)]
    checks: Vec<String>,
}

/// Shares a local folder as `proofkin share add` does, for tasks that may edit its files.
pub(super) async fn share_folder(
    State(s): State<AppState>,
    Json(body): Json<FolderBody>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let checks: Vec<String> = body
        .checks
        .into_iter()
        .filter(|c| !c.trim().is_empty())
        .collect();
    let checks = crate::shares::parse_checks(&checks).map_err(invalid)?;
    let name = body.name.trim().to_owned();
    let path = std::path::PathBuf::from(body.path.trim());
    let (shared, shares) = profile
        .update_shares(|shares| {
            Ok(shares
                .add_with(&name, &path, Access::WorkspaceWrite, checks, false)?
                .path
                .clone())
        })
        .map_err(invalid)?;
    s.agent.set_shares(shares);
    s.system(
        "info",
        format!("Shared {} as folder {name}", shared.display()),
    );
    s.broadcast_peers();
    Ok(Json(
        json!({ "name": name, "path": shared.display().to_string() }),
    ))
}
