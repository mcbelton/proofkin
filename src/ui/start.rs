//! Get started's page (ui/start.js): its steps (see [`crate::start`]), the GitHub account's
//! repositories to pick one from, sharing a local folder, and choosing this machine.

use std::time::Duration;

use axum::Json;
use axum::extract::{Query, State};
use serde::Deserialize;
use serde_json::{Value, json};

use super::cached::{Cached, Refresh};
use super::{ApiError, AppState, bad_request, internal};
use crate::Access;
use crate::gh_auth::GhAccount;
use crate::profile::Profile;

fn invalid(error: anyhow::Error) -> ApiError {
    bad_request(format!("{error:#}"))
}

/// How long Get started's steps are answered before a request works them out again: the page
/// asks every 30 s while it shows, and at once on the events that change them.
const STEPS_MAX_AGE: Duration = Duration::from_secs(5);

/// Get started's steps as last worked out: the GitHub CLI's accounts they were made from, and
/// the answer `GET /api/start` gives.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Steps {
    accounts: Vec<GhAccount>,
    answer: Value,
}

/// Get started's steps, kept (#3180): the GitHub CLI's accounts (`gh auth status`) and the
/// profile's files are read on a blocking thread, once they are stale while the page asks for
/// them, and when the checklist changes (a peer joins, a sign-in, a linked repository or
/// shared folder, see the callers of `start.changed()`).
pub(super) fn kept(profile: Profile) -> Cached<Result<Steps, String>> {
    Cached::fallible("Get started steps", STEPS_MAX_AGE, move || {
        let profile = profile.reload().map_err(|e| e.to_string())?;
        steps(&profile, super::github::kept_gh_accounts())
    })
    .before_catching_up(crate::github::forget_gh_accounts)
}

/// Tells the open pages to load Get started again when its steps changed.
pub(super) fn wire(s: &AppState) {
    let weak = std::sync::Arc::downgrade(s);
    s.start.on_change(move || {
        if let Some(s) = weak.upgrade() {
            s.send(json!({ "type": "start" }));
        }
    });
}

/// Whether Get started shows (no linked repository or shared folder yet), its steps, and
/// what they're made from, with the GitHub CLI's accounts to sign in with.
fn steps(profile: &Profile, accounts: Vec<GhAccount>) -> Result<Steps, String> {
    let facts = crate::start::facts(profile, &accounts).map_err(|e| e.to_string())?;
    let answer = json!({
        "show": facts.show(),
        "steps": facts.steps(),
        "facts": facts,
        "accounts": accounts,
        "scopes": crate::start::SCOPES,
    });
    Ok(Steps { accounts, answer })
}

/// Get started's steps (see [`steps`]) as last worked out (see [`kept`]), with when that was
/// (`state_at_ms`, null while there is none yet) and whether a refresh runs
/// (`state_refreshing`). `?refresh=1` works them out again now. While there are none yet it
/// answers every field, empty: it doesn't show, with no steps or accounts.
pub(super) async fn state(
    State(s): State<AppState>,
    Query(query): Query<Refresh>,
) -> Result<Json<Value>, ApiError> {
    answer(s.start.read(&query))
}

fn answer(kept: super::cached::Snapshot<Result<Steps, String>>) -> Result<Json<Value>, ApiError> {
    let mut answer = match &kept.value {
        None => json!({
            "show": false,
            "steps": [],
            "facts": crate::start::Facts::default(),
            "accounts": [],
            "scopes": crate::start::SCOPES,
        }),
        Some(Ok(steps)) => steps.answer.clone(),
        Some(Err(e)) => return Err(internal(e)),
    };
    kept.stamp(&mut answer);
    Ok(Json(answer))
}

#[derive(Deserialize)]
pub(super) struct MachineBody {
    here: bool,
}

/// The owner chose this machine to run the work (or no longer does). Answers the steps with
/// the choice in them at once, made with the GitHub CLI's accounts as last read.
pub(super) async fn machine(
    State(s): State<AppState>,
    Json(body): Json<MachineBody>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    crate::start::set_here(&profile, body.here).map_err(internal)?;
    let accounts = match s.start.get().value {
        Some(Ok(steps)) => Some(steps.accounts),
        _ => None,
    };
    let steps = tokio::task::spawn_blocking(move || {
        let profile = profile.reload().map_err(|e| e.to_string())?;
        steps(
            &profile,
            accounts.unwrap_or_else(crate::github::gh_accounts),
        )
    })
    .await
    .map_err(internal)?
    .map_err(internal)?;
    s.start.set(Ok(steps));
    answer(s.start.get())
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
    let checks: Vec<String> = body
        .checks
        .into_iter()
        .filter(|c| !c.trim().is_empty())
        .collect();
    let checks = crate::shares::parse_checks(&checks).map_err(invalid)?;
    let name = body.name.trim().to_owned();
    let path = std::path::PathBuf::from(body.path.trim());
    let folder = name.clone();
    let (shared, followed) = super::tools::change_shares(&s, move |shares| {
        Ok(shares
            .add_with(&folder, &path, Access::WorkspaceWrite, checks, false)?
            .path
            .clone())
    })
    .await?;
    s.agent.publish_shares(&s.info.profile);
    s.system(
        "info",
        format!("Shared {} as folder {name}", shared.display()),
    );
    s.broadcast_peers();
    s.start_changed();
    let answer = json!({ "name": name, "path": shared.display().to_string() });
    Ok(super::tools::say_followed(&s, &followed, answer))
}
