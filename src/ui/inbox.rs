//! The owner's routes for the Inbox (#2192, see [`crate::inbox`]): its requests, where each
//! was asked with the link there, its triage and why, and its state; ignoring one and having it
//! triaged again; the owner's grades of triage and how often it was right, per kind; each
//! connected repository's Inbox settings; and the daily digest. Like every route of the web
//! UI's API but the sign-in ones, they answer only the owner's own session: no peer, and no
//! agent connected over MCP or A2A, reads or changes the Inbox. A digital worker has none: its
//! owner's agent has it.
//!
//! Nothing here acts on a request: ignoring, triaging again and grading change only the Inbox.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde_json::{Map, Value, json};

use super::standin::{list, object, only, refused, text};
use super::{ApiError, AppState, internal};
use crate::inbox::{
    self, ChannelRef, InboxRepos, RepoChange, Requests, State as RequestState, WorkItems, digest,
    repos, triage, view,
};
use crate::profile::Profile;
use crate::repo_account::RepoAccounts;

/// The profile as it is now, refused if it is a digital worker's: the Inbox is its owner's.
fn owners(s: &AppState) -> Result<Profile, ApiError> {
    let profile = s.profile_now();
    inbox::owners_only(&profile).map_err(|e| {
        (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    Ok(profile)
}

fn failed(e: anyhow::Error) -> ApiError {
    internal(format!("{e:#}"))
}

fn no_request(id: &str) -> ApiError {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": format!("there is no request {id:?} in the Inbox"), "field": "id" })),
    )
}

/// Whether `profile`'s Inbox is on: a connected repository is on for it.
fn inbox_on(profile: &Profile) -> Result<bool, ApiError> {
    let repos = InboxRepos::load(profile).map_err(failed)?;
    let accounts = RepoAccounts::load(&profile.dir).map_err(failed)?;
    Ok(!repos.on(&accounts).is_empty())
}

/// The requests, those waiting for the owner first, without their messages; how many are in
/// each state; how often triage was right per kind, by the owner's grades; and whether the
/// Inbox is on.
pub(super) async fn list_requests(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = owners(&s)?;
    let requests = Requests::load(&profile).map_err(failed)?;
    let listed: Vec<Value> = view::sorted(&requests.requests)
        .into_iter()
        .map(|request| view::request_json(request, false))
        .collect();
    let mut counts = Map::new();
    for state in [
        RequestState::Waiting,
        RequestState::New,
        RequestState::Triaged,
        RequestState::Ignored,
    ] {
        let count = requests
            .requests
            .iter()
            .filter(|r| r.state == state)
            .count();
        counts.insert(view::state_name(state).to_owned(), json!(count));
    }
    Ok(Json(json!({
        "on": inbox_on(&profile)?,
        "requests": listed,
        "counts": counts,
        "tallies": triage::tallies(&requests),
    })))
}

/// One request in full, with its messages.
pub(super) async fn get_request(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = owners(&s)?;
    let requests = Requests::load(&profile).map_err(failed)?;
    match requests.get(&id) {
        Some(request) => Ok(Json(view::request_json(request, true))),
        None => Err(no_request(&id)),
    }
}

/// Makes `change` to request `id` of the profile's Inbox, and answers it as changed, in full,
/// with how often triage was right per kind.
fn change_request(
    s: &AppState,
    id: &str,
    change: impl FnOnce(&mut Requests) -> anyhow::Result<()>,
) -> Result<Json<Value>, ApiError> {
    let profile = owners(s)?;
    if Requests::load(&profile).map_err(failed)?.get(id).is_none() {
        return Err(no_request(id));
    }
    let requests = Requests::update(&profile, |requests| {
        change(requests)?;
        Ok(requests.clone())
    })
    .map_err(|e| refused("id", format!("{e:#}")))?;
    let Some(request) = requests.get(id) else {
        return Err(no_request(id));
    };
    Ok(Json(json!({
        "request": view::request_json(request, true),
        "tallies": triage::tallies(&requests),
    })))
}

/// Ignores the request, as `proofkin inbox ignore` does.
pub(super) async fn ignore(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    change_request(&s, &id, |requests| requests.ignore(&id))
}

/// Has the request triaged again, ignored or not, as `proofkin inbox retriage` does: the agent
/// triages it at its next look.
pub(super) async fn retriage(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    change_request(&s, &id, |requests| requests.retriage(&id))
}

/// The owner's grade of the request's triage, `{"kind_right": bool, "repo_right": bool}`: a
/// later grade of the same triage replaces it. Refuses a request with no triage yet, and
/// another body, naming the field.
pub(super) async fn grade(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("grade", &body)?;
    only("grade", body, &["kind_right", "repo_right"])?;
    let right = |field: &str| match body.get(field) {
        Some(Value::Bool(right)) => Ok(*right),
        _ => Err(refused(field, format!("{field} is true or false"))),
    };
    let (kind_right, repo_right) = (right("kind_right")?, right("repo_right")?);
    let now = crate::runs::unix_now();
    change_request(&s, &id, |requests| {
        requests.grade(&id, now, kind_right, repo_right)
    })
}

fn repos_of(profile: &Profile) -> Result<Value, ApiError> {
    let settings = InboxRepos::load(profile).map_err(failed)?;
    let accounts = RepoAccounts::load(&profile.dir).map_err(failed)?;
    Ok(view::repos_json(&settings, &accounts))
}

/// Each connected repository's Inbox settings (see [`view::repos_json`]).
pub(super) async fn list_repos(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = owners(&s)?;
    Ok(Json(json!({ "repos": repos_of(&profile)? })))
}

/// `value`, the field `field`, as true or false.
fn switch(field: &str, value: &Value) -> Result<bool, ApiError> {
    value
        .as_bool()
        .ok_or_else(|| refused(field, format!("{field} is true or false")))
}

/// The change a `PUT /api/inbox/repos` body asks for: each field given is set, the others stay.
fn change_of(body: &Map<String, Value>) -> Result<RepoChange, ApiError> {
    let mut change = RepoChange::default();
    if let Some(on) = body.get("on") {
        change.on = Some(switch("on", on)?);
    }
    if let Some(work) = body.get("work") {
        change.work = Some(switch("work", work)?);
    }
    if let Some(description) = body.get("description") {
        change.description = Some(text("description", description)?);
    }
    if let Some(keywords) = body.get("keywords") {
        change.keywords = Some(list("keywords", keywords)?);
    }
    if let Some(channels) = body.get("channels") {
        let channels: Vec<ChannelRef> = serde_json::from_value(channels.clone()).map_err(|_| {
            refused(
                "channels",
                "channels is a list of {team, channel, team_id, channel_id}",
            )
        })?;
        change.channels = Some(channels);
    }
    if let Some(work_items) = body.get("work_items") {
        change.work_items = Some(match work_items {
            Value::Null => None,
            given => Some(
                serde_json::from_value::<WorkItems>(given.clone()).map_err(|_| {
                    refused(
                        "work_items",
                        "work_items is null (its own), {kind: azure-boards, organization, \
                         project, area_paths} or {kind: github, repo}",
                    )
                })?,
            ),
        });
    }
    Ok(change)
}

/// Changes a connected repository's Inbox settings, as `proofkin inbox repo set` does: `repo`
/// names it (`host/slug`, or its URL), and each other field given is set (`on`, `description`,
/// `keywords`, `channels`, `work_items`, `work`). Refuses a repository not connected, and
/// settings that aren't valid, changing nothing.
pub(super) async fn set_repo(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let profile = owners(&s)?;
    let body = object("repo", &body)?;
    only(
        "repo",
        body,
        &[
            "repo",
            "on",
            "description",
            "keywords",
            "channels",
            "work_items",
            "work",
        ],
    )?;
    let Some(name) = body.get("repo") else {
        return Err(refused("repo", "name the repository: repo is host/slug"));
    };
    let name = text("repo", name)?;
    let change = change_of(body)?;
    let accounts = RepoAccounts::load(&profile.dir).map_err(failed)?;
    let repo = repos::named(&accounts, &name).map_err(|e| refused("repo", format!("{e:#}")))?;
    let set = repos::set(&profile, &repo, change).map_err(|e| refused("repo", format!("{e:#}")))?;
    Ok(Json(json!({
        "repo": set.repo.to_string(),
        "line": view::describe_repo(&set, true),
        "repos": repos_of(&profile)?,
    })))
}

fn digest_of(profile: &Profile) -> Result<Value, ApiError> {
    let (now, state) = digest::now(profile).map_err(failed)?;
    Ok(json!({
        "daily": state.daily,
        "setting": digest::describe_setting(profile, &state),
        "last": state.last.as_ref().map(digest::Sent::to_json),
        "digest": now.to_json(),
    }))
}

/// The daily digest: what it would hold now, whether it is on, where it goes and where the last
/// one went, as `proofkin inbox digest` shows it.
pub(super) async fn get_digest(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = owners(&s)?;
    Ok(Json(digest_of(&profile)?))
}

/// Turns the daily digest on or off, `{"daily": bool}`, as `proofkin inbox digest --daily`
/// does.
pub(super) async fn set_digest(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let profile = owners(&s)?;
    let body = object("digest", &body)?;
    only("digest", body, &["daily"])?;
    let Some(daily) = body.get("daily") else {
        return Err(refused("daily", "daily is true or false"));
    };
    digest::set_daily(&profile, switch("daily", daily)?).map_err(failed)?;
    Ok(Json(digest_of(&profile)?))
}
