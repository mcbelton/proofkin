//! The web UI's API for Settings' repositories (#2197, see [`crate::repo_settings`]):
//!
//! - `GET /api/repo-accounts`: the owner's accounts per host (`hosts`), each with the
//!   repositories mapped to it; each repository's one account and its tracker (`repos`); each
//!   tracker with its repositories (`trackers`); the profile's GitHub account (`default`),
//!   the default for linking new repositories on its host; and each repository's GitHub event
//!   subscription (`events`, #2522), listening or looking and why. Changes nothing.
//! - `POST /api/repo-accounts/account` `{repo, account, token?}`: Change sets the repository's
//!   account (`{"kind": "gh-auth", "user": "..."}`, `{"kind": "github-token"}` with `token`, and
//!   on Azure DevOps `az-login` or `azure-token`) once it reaches the repository again, as
//!   Connect checks it. One that can't is refused with why, and nothing changes.
//! - `POST /api/repo-accounts/tracker` `{repo, tracker, project?, account?}`: Change maps the
//!   repository to `tracker` (`own`, `off`, `host/owner/repo` or `ado:<organization>/<project>`),
//!   as `proofkin tracker link <tracker> --repo <repo>` does, with the same privacy guard.

use axum::Json;
use axum::extract::State;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, bad_request};
use crate::repo_account::{Cli, OsCredentialStore, RepoAccount, az_signed_in};

/// What Settings shows of the owner's repositories, their accounts and their trackers.
pub(super) async fn repo_accounts(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let gh = tokio::task::spawn_blocking(crate::github::gh_accounts)
        .await
        .unwrap_or_default();
    let az = match crate::repo_settings::has_azure(&profile) {
        Ok(true) => az_signed_in(&Cli::az()).await,
        Ok(false) => None,
        Err(e) => return Err(bad_request(format!("{e:#}"))),
    };
    let settings = crate::repo_settings::read(&profile, &gh, az.as_deref())
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let events = super::settings::github_events_shown(&profile, crate::github_events::hub())?;
    let mut shown = json!(settings);
    shown["events"] = json!(events);
    Ok(Json(shown))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountBody {
    repo: String,
    account: RepoAccount,
    #[serde(default)]
    token: Option<String>,
}

/// Change: sets a repository's account once it reaches the repository again.
pub(super) async fn change_account(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body: AccountBody =
        serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    let profile = s.profile_now();
    let owner = profile
        .account_profile()
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let store = OsCredentialStore::new(owner);
    let cli = Cli::for_host(body.account.host());
    let (repo, reach) = crate::repo_settings::change_account(
        &profile,
        &body.repo,
        body.account.clone(),
        body.token.as_deref(),
        &store,
        &cli,
    )
    .await
    .map_err(|e| bad_request(format!("{e:#}")))?;
    s.system(
        "info",
        format!("{repo} now uses {}", body.account.describe(&repo)),
    );
    Ok(Json(json!({ "repo": repo, "reach": reach })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrackerBody {
    repo: String,
    tracker: String,
    /// A GitHub Project's board for a GitHub tracker.
    #[serde(default)]
    project: Option<String>,
    /// A gh auth login on the tracker's host, kept as its repository's account.
    #[serde(default)]
    account: Option<String>,
}

/// Change: maps a repository to a tracker, as `proofkin tracker link --repo` does.
pub(super) async fn change_tracker(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body: TrackerBody =
        serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    let profile = s.profile_now();
    let linked = crate::tracker::link_repo(
        &profile,
        &body.tracker,
        &body.repo,
        body.project.as_deref(),
        body.account.as_deref(),
    )
    .await
    .map_err(|e| bad_request(format!("{e:#}")))?;
    let said = match linked.tracker {
        crate::tracker::TrackerRef::Off => format!("{}'s runs aren't tracked", linked.repo),
        ref tracker => format!("{}'s runs are tracked in: {tracker}", linked.repo),
    };
    s.system("info", said);
    Ok(Json(json!({
        "repo": linked.repo,
        "tracker": linked.tracker.to_string(),
    })))
}
