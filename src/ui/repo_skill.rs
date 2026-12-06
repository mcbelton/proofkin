//! The web UI's API for Learn this repository (#1157): the profile's own model drafts a skill
//! for a linked repository from its docs and build files (see [`crate::repo_skill`]), and
//! its owner reviews, edits and saves it, or discards it. Only a saved skill goes with tasks.

use std::time::SystemTime;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, bad_request, factory, internal};
use crate::factory::draft::DraftModel;
use crate::github::{Repo, RepoStore};
use crate::llm::Provider;
use crate::profile::Profile;
use crate::repo_skill::{self, FolderSkill};

/// The repository `name` linked to `profile`.
fn linked(profile: &Profile, name: &str) -> Result<Repo, ApiError> {
    RepoStore::load(&profile.repos_path())
        .map_err(internal)?
        .get(name)
        .cloned()
        .map_err(|e| {
            (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": format!("{e:#}") })),
            )
        })
}

/// The skill saved for folder `name`, if there is one.
fn saved(profile: &Profile, name: &str) -> Result<Option<FolderSkill>, ApiError> {
    Ok(profile
        .shares()
        .map_err(internal)?
        .get(name)
        .and_then(|share| share.skill.clone()))
}

/// What the page shows of folder `name`'s skill: the one saved, and the draft kept for its
/// owner to review.
fn shown(profile: &Profile, name: &str) -> Result<Value, ApiError> {
    let draft = repo_skill::load_draft(&profile.dir, name).map_err(internal)?;
    Ok(json!({ "name": name, "saved": saved(profile, name)?, "draft": draft }))
}

pub(super) async fn get_skill(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    linked(&profile, &name)?;
    shown(&profile, &name).map(Json)
}

/// The model that drafts: the provider's default unless the request names one.
#[derive(Debug, Default, Deserialize)]
struct DraftAsk {
    #[serde(default)]
    provider: Option<Provider>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
}

pub(super) async fn draft_skill(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let ask = serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    let by = factory::owner(&s);
    draft(&s, &name, ask, &by).await?;
    shown(&s.profile_now(), &name).map(Json)
}

/// The provider whose model drafts: `asked`, if the profile is signed in to it, else the
/// first it is signed in to.
fn provider(profile: &Profile, asked: Option<Provider>) -> Result<Provider, ApiError> {
    let conflict = |error: String| (StatusCode::CONFLICT, Json(json!({ "error": error })));
    if asked.is_some() {
        return crate::plan_draft::provider_for(profile, asked)
            .map_err(|e| conflict(format!("{e:#}")));
    }
    crate::plan_draft::signed_in(profile)
        .first()
        .copied()
        .ok_or_else(|| {
            conflict(format!(
                "profile '{}' isn't signed in to a provider whose model could draft the skill: \
                 proofkin auth login copilot --profile {0}",
                profile.name
            ))
        })
}

/// Has the profile's own model draft a skill for linked repository `name`, which `by` asked
/// for, from its docs and build files, starting from the skill saved for it if there is one.
/// The draft is kept for its owner to review, and recorded in the activity and the audit; it
/// is never used. Its progress goes out as `repo-skill` events.
async fn draft(
    s: &Shared,
    name: &str,
    ask: DraftAsk,
    by: &str,
) -> Result<repo_skill::Draft, ApiError> {
    let started = SystemTime::now();
    let profile = s.profile_now();
    let repo = linked(&profile, name)?;
    let provider = provider(&profile, ask.provider)?;
    let model = DraftModel::pick(
        &profile.models(),
        provider,
        ask.model.as_deref(),
        ask.effort.as_deref(),
    )
    .map_err(|e| bad_request(format!("{e:#}")))?;
    let before = saved(&profile, name)?;
    let (executor, own) = factory::executor_for(s, provider).await?;
    let progress =
        |line: String| s.send(json!({ "type": "repo-skill", "name": name, "progress": line }));
    let drafted = repo_skill::draft(
        executor.as_ref(),
        model,
        &repo.path,
        name,
        before.as_ref().map(|skill| skill.text.as_str()),
        &progress,
    )
    .await;
    if let Some(own) = own {
        own.stop().await;
    }
    let drafted = drafted.map_err(|e| internal(format!("{e:#}")))?;
    repo_skill::save_draft(&profile.dir, name, &drafted).map_err(internal)?;
    repo_skill::record(
        &profile,
        &drafted,
        name,
        by,
        &s.agent.id().to_string(),
        started,
    );
    s.system("info", repo_skill::activity(&drafted, name, by));
    Ok(drafted)
}

pub(super) async fn discard_draft(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    linked(&profile, &name)?;
    repo_skill::remove_draft(&profile.dir, &name).map_err(internal)?;
    shown(&profile, &name).map(Json)
}

#[derive(Deserialize)]
struct SaveBody {
    /// The skill, as its owner edited it.
    text: String,
    /// Also commit it as AGENTS.md on a new branch, for a pull request.
    #[serde(default)]
    agents_md: bool,
}

/// Saves the skill its owner reviewed for linked repository `name`: the model tasks in the
/// folder follow it from now on, unless their steps follow skills of their own. With
/// `agents_md`, it is also committed as AGENTS.md on a new task branch first. The draft goes.
pub(super) async fn save_skill(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body: SaveBody = serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    let profile = s.profile_now();
    let repo = linked(&profile, &name)?;
    let mut skill = FolderSkill::new(&body.text).map_err(|e| bad_request(format!("{e:#}")))?;
    let mut unchanged = false;
    if body.agents_md {
        let branch = format!(
            "p2p/{}/agents-md-{}",
            crate::worktree::branch_part(&profile.name),
            skill.saved_ms / 1000
        );
        skill.agents_md = repo_skill::commit_agents_md(
            &repo.path,
            &profile.worktrees_dir().join(&name),
            &branch,
            &skill.text,
        )
        .await
        .map_err(|e| bad_request(format!("committing AGENTS.md: {e:#}")))?;
        unchanged = skill.agents_md.is_none();
    }
    let (_, shares) = profile
        .update_shares(|shares| shares.set_skill(&name, Some(skill.clone())))
        .map_err(|e| bad_request(format!("{e:#}")))?;
    s.agent.set_shares(shares);
    repo_skill::remove_draft(&profile.dir, &name).map_err(internal)?;
    let committed = match (&skill.agents_md, unchanged) {
        (Some(branch), _) => format!(", and committed it as AGENTS.md on branch {branch}"),
        (None, true) => " (its AGENTS.md says that already)".to_owned(),
        (None, false) => String::new(),
    };
    s.system(
        "info",
        format!(
            "Saved the skill for folder {name}{committed}: its model tasks follow it, unless \
             their steps name skills of their own"
        ),
    );
    let mut answer = shown(&profile, &name)?;
    answer["branch"] = json!(skill.agents_md);
    answer["unchanged"] = json!(unchanged);
    Ok(Json(answer))
}

/// Stops using the skill saved for linked repository `name`: its tasks follow none again.
pub(super) async fn remove_skill(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    linked(&profile, &name)?;
    let (_, shares) = profile
        .update_shares(|shares| shares.set_skill(&name, None))
        .map_err(|e| bad_request(format!("{e:#}")))?;
    s.agent.set_shares(shares);
    s.system(
        "info",
        format!("Stopped using the skill saved for folder {name}"),
    );
    shown(&profile, &name).map(Json)
}
