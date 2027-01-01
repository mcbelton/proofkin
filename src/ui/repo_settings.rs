//! The web UI's API for Settings' repositories (#2197, see [`crate::repo_settings`]):
//!
//! - `GET /api/repo-accounts`: the owner's accounts per host (`hosts`), each with the
//!   repositories mapped to it; each repository's one account and its tracker (`repos`), and for
//!   one linked on GitHub, whether its merges wait for a worker's review, as below; each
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
//! - `GET` and `PUT /api/repos/{name}/release-auto`: read or change a linked repository's
//!   automatic release settings. Omitted fields stay as they were. Only the owner changes a
//!   protected repository's, but anyone signed in may turn its releases off.
//! - `GET` and `PUT /api/repos/{name}/merge-after-review`: read or change whether a linked
//!   repository's pull requests merge only after a worker reviewed the head
//!   (`merge_after_peer_review`), and for how many minutes a merge waits for that review
//!   (`peer_review_limit_minutes`, #4770). Omitted fields stay as they were.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::{Value, json};

use super::cached::{self, Cached, Refresh};
use super::{ApiError, AppState, bad_request, factory, internal, repo_skill, sessions};
use crate::profile::Profile;
use crate::repo_account::{Cli, OsCredentialStore, RepoAccount, az_signed_in};
use crate::repo_lessons::{By, release_auto};
use crate::repo_settings::{MergeAfterReview, MergeAfterReviewChange};

pub(super) async fn release_auto(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<release_auto::Shown>, ApiError> {
    let profile = s.profile_now();
    let repo = repo_skill::linked(&profile, &name)?;
    release_auto::Shown::read(&profile, &repo)
        .map(Json)
        .map_err(internal)
}

pub(super) async fn change_release_auto(
    State(s): State<AppState>,
    Path(name): Path<String>,
    caller: Option<Extension<sessions::Caller>>,
    body: Result<Json<release_auto::Change>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<release_auto::Shown>, ApiError> {
    let Json(change) = body.map_err(|e| bad_request(e.body_text()))?;
    let caller = caller.map(|Extension(c)| c);
    let profile = s.profile_now();
    let repo = repo_skill::linked(&profile, &name)?;
    let owner = if change.needs_owner(&profile, &repo).map_err(internal)? {
        super::release_flow::permission_owner(&s, caller).await?
    } else if change.enabled == Some(false) {
        super::release_flow::asker_name(&s, caller).await
    } else {
        factory::owner(&s)
    };
    let by = By {
        name: owner,
        id: s.agent.id().to_string(),
    };
    let refused = |e| bad_request(format!("{e:#}"));
    let role = change.role(&profile, &repo).await.map_err(refused)?;
    change
        .save_with(role.as_ref(), &profile, &repo, &by, "the web UI")
        .map_err(refused)?;
    super::release_flow::refresh(&s);
    release_auto::Shown::read(&profile, &repo)
        .map(Json)
        .map_err(internal)
}

pub(super) async fn merge_after_review(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<MergeAfterReview>, ApiError> {
    let profile = s.profile_now();
    let repo = repo_skill::linked(&profile, &name)?;
    MergeAfterReview::read(&profile, &repo)
        .map(Json)
        .map_err(internal)
}

pub(super) async fn change_merge_after_review(
    State(s): State<AppState>,
    Path(name): Path<String>,
    caller: Option<Extension<sessions::Caller>>,
    body: Result<Json<MergeAfterReviewChange>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<MergeAfterReview>, ApiError> {
    let Json(change) = body.map_err(|e| bad_request(e.body_text()))?;
    let profile = s.profile_now();
    let repo = repo_skill::linked(&profile, &name)?;
    let caller = caller.map(|Extension(c)| c);
    let by = By {
        name: super::release_flow::asker_name(&s, caller).await,
        id: s.agent.id().to_string(),
    };
    let saved = change
        .save(&profile, &repo, &by, "the web UI")
        .map_err(|e| bad_request(format!("{e:#}")))?;
    s.repo_accounts.changed();
    Ok(Json(saved))
}

/// Share the snapshot so a read only copies a pointer under the cache's lock.
pub(super) type AccountsFound = Result<Arc<Value>, String>;

pub(super) fn kept(profile: &Profile) -> Cached<AccountsFound> {
    let profile = profile.clone();
    Cached::fallible("repository accounts", Duration::from_secs(30), move || {
        accounts_found(&profile)
            .map(Arc::new)
            .map_err(|e| format!("{e:#}"))
    })
    .before_catching_up(crate::github::forget_gh_accounts)
}

/// The CLI checks and file reads all run on the refresh's blocking thread.
fn accounts_found(profile: &Profile) -> anyhow::Result<Value> {
    let profile = profile.reload()?;
    let gh = super::github::kept_gh_accounts();
    let az = if crate::repo_settings::has_azure(&profile)? {
        cached::block_on(az_signed_in(&Cli::az()))
    } else {
        None
    };
    let settings = crate::repo_settings::read(&profile, &gh, az.as_deref())?;
    let events = super::settings::github_events_shown(&profile, crate::github_events::hub())?;
    let mut shown = json!(settings);
    shown["events"] = json!(events);
    Ok(shown)
}

/// What Settings shows from the last refresh, with every field empty until the first.
pub(super) async fn repo_accounts(
    State(s): State<AppState>,
    Query(query): Query<Refresh>,
) -> Result<Json<Value>, ApiError> {
    answer(s.repo_accounts.read(&query))
}

pub(super) fn answer(found: cached::Snapshot<AccountsFound>) -> Result<Json<Value>, ApiError> {
    let mut shown = match &found.value {
        Some(Ok(state)) => state.as_ref().clone(),
        Some(Err(e)) => return Err(bad_request(e)),
        None => json!({ "default": null, "hosts": [], "repos": [], "trackers": [], "events": [] }),
    };
    found.stamp(&mut shown);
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
    s.repo_accounts.changed();
    // Which projects' documents can be read.
    s.broadcast_peers();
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
    s.repo_accounts.changed();
    // A project may be tracked as this repository is.
    s.broadcast_peers();
    Ok(Json(json!({
        "repo": linked.repo,
        "tracker": linked.tracker.to_string(),
    })))
}
