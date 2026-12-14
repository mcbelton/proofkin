//! The web UI's API for development lessons from verified work (#1550): whether they are on
//! for a linked repository and who merges its lessons pull requests (#2462), its lessons with
//! their evidence and state (waiting, in its open lessons pull request, or rejected), the
//! owner's approval of a merge the boss asks for, and each linked repository's open lessons
//! pull request for the Merging card; see [`crate::repo_lessons`]. The web UI also tends each
//! linked repository's lessons every hour: it follows their open pull request, and proposes
//! the lessons waiting once they are due.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, bad_request, factory, internal};
use crate::github::{Repo, RepoStore};
use crate::profile::Profile;
use crate::repo_lessons::{self, By, MergeMode};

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
    #[serde(default)]
    on: Option<bool>,
    /// Who merges its lessons pull requests (#2462): auto, ask (the default) or off.
    #[serde(default)]
    merge: Option<MergeMode>,
}

/// Turns development lessons on or off for linked repository `name`, as its owner asked here:
/// while they are off, its merged pull requests aren't gathered, sent to a model or proposed.
/// It also sets who merges its lessons pull requests (`merge`, #2462). Each change is audited.
pub(super) async fn set_lessons(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body: SwitchBody = serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    if body.on.is_none() && body.merge.is_none() {
        return Err(bad_request(
            "say on (true or false) or merge (auto, ask or off)",
        ));
    }
    let profile = s.profile_now();
    let repo = super::repo_skill::linked(&profile, &name)?;
    let by = owner(&s);
    if let Some(on) = body.on {
        let changed = repo_lessons::set_on(&profile, &repo, on, &by, "the web UI")
            .map_err(|e| internal(format!("{e:#}")))?;
        if changed {
            s.system(
                "info",
                if on {
                    format!("Turned development lessons on for {}", repo.slug)
                } else {
                    format!(
                        "Turned development lessons off for {}: its merged pull requests aren't \
                         gathered, sent to a model or proposed",
                        repo.slug
                    )
                },
            );
            s.send(json!({ "type": "lessons" }));
        }
    }
    if let Some(mode) = body.merge {
        let changed = repo_lessons::set_mode(&profile, &repo, mode, &by, "the web UI")
            .map_err(|e| internal(format!("{e:#}")))?;
        if changed {
            s.system("info", format!("{}: {}", repo.slug, merge_said(mode)));
            s.send(json!({ "type": "lessons" }));
        }
    }
    shown(&profile, &repo)
}

/// What merge setting `mode` does, in words.
fn merge_said(mode: MergeMode) -> &'static str {
    match mode {
        MergeMode::Auto => {
            "the boss merges its lessons pull requests once ready for an hour, unless you hold or \
             close them"
        }
        MergeMode::Ask => "the boss asks you to approve each ready lessons pull request's merge",
        MergeMode::Off => "you merge its lessons pull requests yourself",
    }
}

/// The owner, as this page acts for them.
fn owner(s: &Shared) -> By {
    By {
        name: factory::owner(s),
        id: s.agent.id().to_string(),
    }
}

#[derive(Deserialize)]
struct ApproveBody {
    /// The commit whose merge its owner approves, as the Merging card showed it.
    head: String,
}

/// Approves the merge the boss asks for of linked repository `name`'s open lessons pull
/// request at `head`, the commit its card showed, as its owner asked here (#2462): audited.
/// It is refused when the boss asks about another commit now. The boss then follows it at
/// once, and merges it if it is still ready at that commit.
pub(super) async fn approve_lessons(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body: ApproveBody =
        serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    let profile = s.profile_now();
    let repo = super::repo_skill::linked(&profile, &name)?;
    repo_lessons::approve(&profile, &repo, &body.head, &owner(&s), "the web UI").map_err(|e| {
        (
            StatusCode::CONFLICT,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    s.system(
        "info",
        format!(
            "Approved the merge of {}'s lessons pull request: the boss merges it once it is \
             still ready",
            repo.slug
        ),
    );
    let weak = Arc::downgrade(&s);
    tokio::spawn(async move {
        if let Some(s) = weak.upgrade() {
            tend(&s).await;
            s.send(json!({ "type": "lessons" }));
        }
    });
    shown(&profile, &repo)
}

#[derive(Deserialize)]
struct HoldBody {
    held: bool,
}

/// Holds linked repository `name`'s open lessons pull request, so that the boss doesn't merge
/// it, or releases it, as its owner asked here (#2462): audited.
pub(super) async fn hold_lessons(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body: HoldBody = serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    let profile = s.profile_now();
    let repo = super::repo_skill::linked(&profile, &name)?;
    let changed = repo_lessons::hold(&profile, &repo, body.held, &owner(&s), "the web UI")
        .map_err(|e| {
            (
                StatusCode::CONFLICT,
                Json(json!({ "error": format!("{e:#}") })),
            )
        })?;
    if changed {
        s.system(
            "info",
            if body.held {
                format!(
                    "Held {}'s lessons pull request: the boss doesn't merge it until you release it",
                    repo.slug
                )
            } else {
                format!("Released {}'s lessons pull request", repo.slug)
            },
        );
        s.send(json!({ "type": "lessons" }));
    }
    shown(&profile, &repo)
}

/// The open lessons pull request of each linked repository, with its merge setting and why it
/// waits, for the Merging card (#2462).
pub(super) async fn lessons_pulls(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let repos = RepoStore::load(&profile.repos_path()).map_err(internal)?;
    let mut pulls = Vec::new();
    for repo in &repos.repos {
        let listing =
            repo_lessons::listing(&profile, repo).map_err(|e| internal(format!("{e:#}")))?;
        if let Some(pull) = listing.pull_request.filter(|_| listing.on) {
            pulls.push(json!({
                "name": repo.name,
                "repository": listing.repository,
                "merge": listing.merge,
                "pull_request": pull,
            }));
        }
    }
    Ok(Json(json!({ "pulls": pulls })))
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
    let said = std::sync::atomic::AtomicBool::new(false);
    repo_lessons::tend_all(
        &s.profile_now(),
        &by,
        |line| {
            said.store(true, std::sync::atomic::Ordering::Relaxed);
            s.system("info", line)
        },
        |line| eprintln!("{line}"),
    )
    .await;
    if said.into_inner() {
        // The Merging card's lessons pull requests change.
        s.send(json!({ "type": "lessons" }));
    }
}
