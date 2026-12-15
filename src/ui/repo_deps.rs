//! The web UI's API for taking over dependency bots' pull requests (#2529): whether the boss
//! takes over a linked repository's Dependabot and Renovate pull requests, kept with its merge
//! settings, what it did with each, and taking one over now; see [`crate::repo_deps`]. The web
//! UI also looks at them every half hour: it takes over those whose CI fails, and merges those
//! whose CI passes once their diff passes the review.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, bad_request, draft_plan, factory, internal, start_plan};
use crate::github::{Repo, RepoStore};
use crate::profile::Profile;
use crate::repo_deps::{self, Github, Planner};
use crate::repo_lessons::{self, By};

/// What the page shows of linked repository `repo`'s dependency bot pull requests.
fn shown(profile: &Profile, repo: &Repo) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        listed(profile, repo).map_err(|e| internal(format!("{e:#}")))?,
    ))
}

fn listed(profile: &Profile, repo: &Repo) -> Result<Value> {
    let on = repo_lessons::deps_on(profile, repo)?;
    let pulls: Vec<Value> = repo_deps::handled(profile, repo)?
        .into_iter()
        .map(|(number, handled)| {
            let mut pull = json!(handled);
            pull["number"] = json!(number);
            pull
        })
        .collect();
    Ok(json!({
        "name": repo.name,
        "repository": repo.slug,
        "on": on,
        "pulls": pulls,
    }))
}

pub(super) async fn get_deps(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let repo = super::repo_skill::linked(&profile, &name)?;
    shown(&profile, &repo)
}

#[derive(Deserialize)]
struct SwitchBody {
    /// Whether the boss takes over the repository's Dependabot and Renovate pull requests.
    on: bool,
}

/// Turns taking over linked repository `name`'s dependency bot pull requests on or off, as its
/// owner asked here: audited.
pub(super) async fn set_deps(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body: SwitchBody = serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    let profile = s.profile_now();
    let repo = super::repo_skill::linked(&profile, &name)?;
    let changed = repo_lessons::set_deps(&profile, &repo, body.on, &owner(&s), "the web UI")
        .map_err(|e| internal(format!("{e:#}")))?;
    if changed {
        s.system(
            "info",
            if body.on {
                format!(
                    "The boss takes over {}'s Dependabot and Renovate pull requests whose CI \
                     fails, and merges those whose CI passes once their diff passes its review; \
                     major version updates wait for you",
                    repo.slug
                )
            } else {
                format!(
                    "The boss no longer takes over {}'s Dependabot and Renovate pull requests",
                    repo.slug
                )
            },
        );
        s.send(json!({ "type": "deps" }));
    }
    shown(&profile, &repo)
}

#[derive(Deserialize)]
struct TakeBody {
    /// The bot's pull request's number.
    pull: u64,
}

/// Takes over pull request `pull` of linked repository `name`, which Dependabot or Renovate
/// opened, as its owner asked (`proofkin repo deps take`): drafts the plan that supersedes it and
/// starts it. A major version update may be taken over so.
pub(super) async fn take_deps(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body: TakeBody = serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    let profile = s.profile_now();
    let repo = super::repo_skill::linked(&profile, &name)?;
    let hands = Hands { s: s.clone() };
    let taken = repo_deps::take(
        &profile,
        &Github { profile: &profile },
        &hands,
        &repo,
        body.pull,
        &owner(&s),
        "the web UI",
    )
    .await
    .map_err(|e| {
        (
            StatusCode::CONFLICT,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    let message = format!(
        "Took over {}'s pull request {}#{}: plan {} (run {}) redoes its update in its own pull \
         request, which supersedes it",
        taken.bot, repo.slug, body.pull, taken.plan, taken.run
    );
    s.system("info", message.clone());
    s.send(json!({ "type": "deps" }));
    Ok(Json(json!({
        "message": message,
        "plan": taken.plan,
        "run": taken.run,
    })))
}

/// Each linked repository whose dependency bot pull requests the boss takes over, or handled,
/// with what it did with each, for the Merging card.
pub(super) async fn deps_pulls(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let repos = RepoStore::load(&profile.repos_path()).map_err(internal)?;
    let mut shown = Vec::new();
    for repo in &repos.repos {
        let listed = listed(&profile, repo).map_err(|e| internal(format!("{e:#}")))?;
        let handled = listed["pulls"].as_array().is_some_and(|p| !p.is_empty());
        if listed["on"] == json!(true) || handled {
            shown.push(listed);
        }
    }
    Ok(Json(json!({ "repos": shown })))
}

/// The owner, as this page acts for them.
fn owner(s: &Shared) -> By {
    By {
        name: factory::owner(s),
        id: s.agent.id().to_string(),
    }
}

/// What taking over a bot's pull request needs of this agent.
struct Hands {
    s: AppState,
}

#[async_trait::async_trait]
impl Planner for Hands {
    async fn draft(&self, ask: crate::plan_draft::Ask) -> Result<String> {
        let drafted = draft_plan(&self.s, ask, repo_deps::BY, false)
            .await
            .map_err(|(_, Json(body))| {
                anyhow!(
                    "{}",
                    body["error"].as_str().unwrap_or("drafting the plan failed")
                )
            })?;
        let errors: Vec<String> = drafted
            .problems
            .iter()
            .filter(|p| p.error)
            .map(|p| match &p.step {
                Some(step) => format!("step {step}: {}", p.message),
                None => p.message.clone(),
            })
            .collect();
        if !errors.is_empty() {
            bail!("the drafted plan doesn't check out: {}", errors.join("; "));
        }
        Ok(drafted.plan)
    }

    /// Starts plan `text` as Run plan does, saying it came via [`repo_deps::VIA`].
    async fn start(&self, text: String) -> Result<(u64, String)> {
        let started = start_plan(&self.s, text, Some(repo_deps::VIA))
            .await
            .map_err(|e| anyhow!("{e}"))?;
        Ok((started.plan, started.run))
    }

    fn superseding(&self, slug: &str, number: u64) -> bool {
        self.s
            .plans
            .lock()
            .unwrap()
            .values()
            .any(|control| control.written.supersedes_pull(slug, number))
    }

    fn tell(&self, level: &str, text: &str) {
        self.s.system(level, text);
    }
}

/// Every half hour (`PROOFKIN_REPO_DEPS_SECS`; 0: never), the first a while after the agent
/// starts, looks at the linked repositories' dependency bot pull requests (see
/// [`repo_deps::look`]), as this agent: what it did goes to the activity, and what it couldn't
/// read to the log once until it changes.
pub(super) fn watch(shared: &AppState) {
    let secs = crate::profile::env_setting("REPO_DEPS_SECS")
        .and_then(|v| v.parse().ok())
        .unwrap_or(repo_deps::TICK_SECS);
    if secs == 0 {
        return;
    }
    let weak = Arc::downgrade(shared);
    tokio::spawn(async move {
        let every = Duration::from_secs(secs);
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut said: Vec<String> = Vec::new();
        loop {
            tick.tick().await;
            let Some(s) = weak.upgrade() else { break };
            let problems = look(&s).await;
            if problems != said {
                for problem in &problems {
                    eprintln!("Dependency bots: {}", crate::redact::redact(problem).0);
                }
                said = problems;
            }
        }
    });
}

async fn look(s: &AppState) -> Vec<String> {
    let profile = s.profile_now();
    let by = By {
        name: s.agent.name().to_owned(),
        id: s.agent.id().to_string(),
    };
    let hands = Hands { s: s.clone() };
    let github = Github { profile: &profile };
    match repo_deps::look(&profile, &github, &github, &hands, &by).await {
        Ok(looked) => looked.problems,
        Err(e) => vec![format!("{e:#}")],
    }
}
