//! New from an idea's Next (#1688): `POST /api/ideas/preview` previews the stages a flow
//! would run before Start (see [`crate::idea::preview`]), with the first stage's plan checked
//! like any other plan. It runs the dialog's check of the choices first, as Start does, and
//! makes nothing: no flow, no run, no repository, no issue.

use axum::Json;
use axum::extract::State;
use serde::Deserialize;
use serde_json::{Value, json};

use super::idea_check::{Choice, Place};
use super::ideas::{IdeaHost, reviewers_squad};
use super::{ApiError, AppState, Shared, bad_request, internal};
use crate::idea::{Idea, NewFlow};
use crate::repo_new::Starter;

#[derive(Deserialize)]
pub(super) struct PreviewBody {
    problem: String,
    #[serde(default)]
    users: String,
    #[serde(default)]
    constraints: String,
    peer: String,
    #[serde(default)]
    folder: Option<String>,
    /// Or a new repository by that name, made at Start.
    #[serde(default)]
    new_repo: Option<String>,
    #[serde(default)]
    starter: Starter,
    #[serde(default)]
    reviewers: Option<String>,
    #[serde(default)]
    test: Option<String>,
    #[serde(default)]
    lint: Option<String>,
    /// The knowledge topics the owner picked for the stages that write and build.
    #[serde(default)]
    knowledge: Vec<String>,
    /// The first stage's plan as the owner edited it: previewed and checked in place of the
    /// playbook's.
    #[serde(default)]
    plan: Option<String>,
}

/// `POST /api/ideas/preview`: the stages Start would run (`preview`), and the check of the
/// first stage's plan (`check`, as `POST /api/plans/check` answers). Refuses a choice that
/// can't work, in the words Start would.
pub(super) async fn route(
    State(s): State<AppState>,
    Json(body): Json<PreviewBody>,
) -> Result<Json<Value>, ApiError> {
    let given = |v: Option<String>| v.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
    let (folder, new_repo) = match (given(body.folder), given(body.new_repo)) {
        (Some(_), Some(_)) => {
            return Err(bad_request(
                "pick a folder or name a new repository, not both",
            ));
        }
        (None, None) => return Err(bad_request("pick a folder, or name a new repository")),
        (Some(folder), None) => (folder, false),
        (None, Some(repo)) => (repo, true),
    };
    let word = |v: &Option<String>, default: &'static str| {
        v.as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or(default)
            .to_owned()
    };
    let (test, lint) = (word(&body.test, "test"), word(&body.lint, "lint"));
    let choice = Choice {
        peer: body.peer.trim(),
        place: if new_repo {
            Place::New(body.starter)
        } else {
            Place::Folder(&folder)
        },
        reviewers: body.reviewers.as_deref(),
        test: &test,
        lint: &lint,
    };
    let problems = super::idea_check::problems(&s, &choice, None)
        .await
        .map_err(|e| internal(format!("{e:#}")))?;
    if let Some(why) = problems.blocking() {
        return Err(bad_request(why));
    }
    let reviewers = {
        let squads = s.squads.lock().unwrap();
        reviewers_squad(&squads, body.reviewers.as_deref()).map_err(bad_request)?
    };
    let new = NewFlow {
        idea: Idea {
            problem: body.problem,
            users: body.users,
            constraints: body.constraints,
        },
        peer: body.peer,
        folder: folder.clone(),
        reviewers: Some(reviewers),
        test: body.test,
        lint: body.lint,
        knowledge: body.knowledge,
        first_plan: body.plan,
    };
    let preview = crate::idea::preview::preview(&s.ideas, new, &IdeaHost(s.clone()), new_repo)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let first = preview
        .stages
        .first()
        .and_then(|stage| stage.plans.first())
        .map(|plan| plan.text.clone())
        .unwrap_or_default();
    let check = first_plan_check(&s, &first, new_repo.then_some(folder.as_str())).await;
    Ok(Json(json!({ "preview": preview, "check": check })))
}

/// The check of the first stage's plan `text`, as any plan's (`POST /api/plans/check`). With
/// a new repository, which Start makes before the plan runs, without its folder missing.
pub(super) async fn first_plan_check(s: &Shared, text: &str, new_repo: Option<&str>) -> Value {
    s.agent.settle_peers().await;
    let mut check = super::ops::plan_check(s, text).await;
    if let Some(folder) = new_repo
        && let Some(problems) = check["problems"].as_array_mut()
    {
        let missing = format!("shares no folder '{folder}'");
        problems.retain(|p| !p["message"].as_str().is_some_and(|m| m.contains(&missing)));
        let ok = !problems.iter().any(|p| p["error"] == json!(true));
        check["ok"] = json!(ok);
    }
    check
}

/// Why the first stage's plan `text`, as the owner edited it, can't run: the first error its
/// check finds.
pub(super) async fn first_plan_refusal(
    s: &Shared,
    text: &str,
    new_repo: Option<&str>,
) -> Option<String> {
    let check = first_plan_check(s, text, new_repo).await;
    if check["ok"] == json!(true) {
        return None;
    }
    let problems = check["problems"].as_array().cloned().unwrap_or_default();
    let first = problems
        .iter()
        .find(|p| p["error"] == json!(true))
        .and_then(|p| {
            let message = p["message"].as_str()?;
            Some(match p["step"].as_str() {
                Some(step) => format!("step {step}: {message}"),
                None => message.to_owned(),
            })
        })
        .unwrap_or_else(|| "its check found errors".to_owned());
    Some(format!(
        "the first stage's plan you edited can't run: {first}"
    ))
}
