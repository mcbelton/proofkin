//! The web UI's API for development lessons from verified work (#1550): whether they are on
//! for a linked repository, and its lessons with their evidence and state (waiting, in its open
//! lessons pull request, or rejected); see [`crate::repo_lessons`]. The web UI also tends each
//! linked repository's lessons every hour: it follows their open pull request, and proposes
//! the lessons waiting once they are due.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, bad_request, factory, internal};
use crate::github::Repo;
use crate::profile::Profile;
use crate::repo_lessons::{self, By};

/// What the page shows of linked repository `repo`'s development lessons.
fn shown(profile: &Profile, repo: &Repo) -> Result<Json<Value>, ApiError> {
    let listing = repo_lessons::listing(profile, repo).map_err(|e| internal(format!("{e:#}")))?;
    let mut answer = json!(listing);
    answer["name"] = json!(repo.name);
    Ok(Json(answer))
}

pub(super) async fn get_lessons(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let repo = super::repo_skill::linked(&profile, &name)?;
    shown(&profile, &repo)
}

#[derive(Deserialize)]
struct SwitchBody {
    /// Development lessons on (the default) or off for the repository.
    on: bool,
}

/// Turns development lessons on or off for linked repository `name`, as its owner asked here:
/// while they are off, its merged pull requests aren't gathered, sent to a model or proposed.
/// The change is audited.
pub(super) async fn set_lessons(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body: SwitchBody = serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    let profile = s.profile_now();
    let repo = super::repo_skill::linked(&profile, &name)?;
    let by = By {
        name: factory::owner(&s),
        id: s.agent.id().to_string(),
    };
    let changed = repo_lessons::set_on(&profile, &repo, body.on, &by, "the web UI")
        .map_err(|e| internal(format!("{e:#}")))?;
    if changed {
        s.system(
            "info",
            if body.on {
                format!("Turned development lessons on for {}", repo.slug)
            } else {
                format!(
                    "Turned development lessons off for {}: its merged pull requests aren't \
                     gathered, sent to a model or proposed",
                    repo.slug
                )
            },
        );
    }
    shown(&profile, &repo)
}

/// Every hour (`PROOFKIN_REPO_LESSONS_SECS`; 0: never), tends each linked repository's
/// development lessons (see [`repo_lessons::tend_all`]), as this agent: what happened goes to
/// the activity, and what went wrong to the log, as the tracker's settling does.
pub(super) fn watch(shared: &AppState) {
    let secs = crate::profile::env_setting("REPO_LESSONS_SECS")
        .and_then(|v| v.parse().ok())
        .unwrap_or(3600);
    if secs == 0 {
        return;
    }
    let weak = Arc::downgrade(shared);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(secs));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let Some(s) = weak.upgrade() else { break };
            tend(&s).await;
        }
    });
}

async fn tend(s: &Shared) {
    let by = By {
        name: s.agent.name().to_owned(),
        id: s.agent.id().to_string(),
    };
    repo_lessons::tend_all(
        &s.profile_now(),
        &by,
        |line| s.system("info", line),
        |line| eprintln!("{line}"),
    )
    .await;
}
