//! Board items' backlog controls (#3616), and the backlog scheduler's wiring: the running
//! boss's drafter, runner and run journal.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow, ensure};
use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use serde_json::json;
use tokio::task::JoinSet;

use super::tools::err400;
use super::*;
use super::{AppState, Shared, draft_plan, plan_start, running_plans};
use crate::agent::WorkKind;
use crate::backlog::follow::Live;
use crate::backlog::scheduler::{self, Boss, Idle};
use crate::backlog::{Backlogs, Change, ReadyPlan};
use crate::plan::NamedIssue;
use crate::plan_draft::Ask;
use crate::profile::Profile;
use crate::pulls::reviews::Author;
use crate::tracker::{self, Item, ItemState, ItemsRead, Slot, Tracker, TrackerConfig};

struct Hands(AppState);

#[async_trait::async_trait]
impl Boss for Hands {
    fn now(&self) -> u64 {
        self.0.clock.secs()
    }

    fn live(&self, host: &str) -> Live {
        let s = &self.0;
        let default_host = s.profile_now().github_host();
        let mut running = running_plans(s);
        let mut written = HashMap::new();
        {
            let plans = s.plans.lock().unwrap();
            for plan in &mut running {
                let control = plans.get(&plan.plan);
                if control
                    .and_then(|p| p.written.tracking_host())
                    .or(default_host.as_deref())
                    .is_some_and(|h| !h.eq_ignore_ascii_case(host))
                {
                    plan.issues.clear();
                }
                if let Some(control) = control {
                    written.insert(plan.run.clone(), control.written.clone());
                }
            }
        }
        running.extend(s.ending.now());
        Live {
            running,
            written,
            peers: s.agent.peers(),
            squads: s.squads.lock().unwrap().clone(),
        }
    }

    async fn board(&self, repo: &str) -> Result<Tracker> {
        tracker::open_repo(&self.0.profile_now(), repo, Slot::Main).await
    }

    async fn kept_items(&self, repo: &str) -> Option<Vec<Item>> {
        let profile = self.0.profile_now();
        let config = TrackerConfig::for_board(&profile, Some(repo), Slot::Main).ok()?;
        // As Board items reads them, so both use what is kept once.
        let read = ItemsRead {
            state: Some(ItemState::Open),
            closed: false,
            depth: 1,
            ..Default::default()
        };
        let key = tracker::CacheKey::new(&profile.name, &config, &read);
        let repo = repo.to_owned();
        let connect: tracker::Connect = Arc::new(move || {
            let (profile, repo) = (profile.clone(), repo.clone());
            Box::pin(async move {
                let tracker = tracker::open_repo(&profile, &repo, Slot::Main).await?;
                Ok(Some(tracker))
            })
        });
        let kept = tracker::item_cache()
            .items(key, connect, false)
            .await
            .ok()?;
        (!kept.more).then_some(kept.items)
    }

    async fn outsider(&self, config: &TrackerConfig, authors: &[Author]) -> Result<Option<String>> {
        let creds = config
            .credentials(&self.0.profile_now(), &crate::repo_account::Cli::gh())
            .await?;
        let mut checked = HashMap::new();
        for author in authors {
            if !author.can_write(&config.repo, &creds, &mut checked).await? {
                return Ok(Some(author.login.clone()));
            }
        }
        Ok(None)
    }

    async fn draft(&self, ask: Ask) -> Result<Option<ReadyPlan>> {
        let Ok(_work) = self.0.agent.try_new_work(WorkKind::PlanDraft) else {
            return Ok(None);
        };
        let draft = draft_plan(&self.0, ask, "Backlog", false)
            .await
            .map_err(|(_, Json(body))| anyhow!("{}", body["error"]))?;
        ensure!(draft.questions.is_empty(), "{}", draft.questions.join("; "));
        ReadyPlan::checked(draft.plan, &draft.problems).map(Some)
    }

    async fn prepare(&self, text: &str) {
        self.0.agent.settle_peers().await;
        plan_start::bring_clones_up(&self.0, text).await;
    }

    fn start(&self, id: &str, text: String) -> Result<bool> {
        let Ok(work) = self.0.agent.try_work(WorkKind::PlanRun) else {
            return Ok(false);
        };
        plan_start::start_backlog(&self.0, text, id, work).map_err(|why| anyhow!(why))?;
        Ok(true)
    }
}

#[derive(serde::Serialize, PartialEq, Eq)]
pub(super) struct Attention {
    repository: String,
    number: u64,
    why: String,
    run: Option<String>,
}

fn attention(s: &Shared, saved: &Backlogs) {
    let mut items = Vec::new();
    for (key, run) in saved.iter().filter(|(_, r)| r.settings.enabled) {
        for (number, why) in run.needs_you() {
            items.push(Attention {
                repository: key.clone(),
                number,
                why: crate::redact::redact(why).0,
                run: run.run_id(number).map(str::to_owned),
            });
        }
    }
    let mut shown = s.backlog_needs_you.lock().unwrap();
    if *shown != items {
        for item in &items {
            if !shown.contains(item) {
                s.system(
                    "warn",
                    format!(
                        "Backlog {}#{} needs you: {}",
                        item.repository, item.number, item.why
                    ),
                );
            }
        }
        *shown = items;
        s.send(json!({"type":"backlog-needs-you", "backlog_needs_you":*shown}));
    }
}

pub(super) fn start(s: &AppState) {
    if s.info.profile.config.owner.is_some() {
        return;
    }
    let weak = Arc::downgrade(s);
    let agent = s.agent.clone();
    tokio::spawn(async move {
        let mut jobs = JoinSet::new();
        let mut busy = HashMap::new();
        let idle: Arc<Mutex<HashMap<String, Idle>>> = Arc::default();
        let mut interval = tokio::time::interval(Duration::from_secs(10));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                () = agent.wait_stopped() => return,
                Some(done) = jobs.join_next_with_id(), if !jobs.is_empty() => {
                    let (id, result) = done.unwrap_or_else(|e| (e.id(), Err(anyhow!(e))));
                    if let Some(key) = busy.remove(&id)
                        && let Err(error) = result
                    {
                        eprintln!("Backlog {key}: {}", crate::redact::redact(&format!("{error:#}")).0);
                    }
                }
                _ = interval.tick() => {
                    let Some(s) = weak.upgrade() else { return };
                    let profile = s.profile_now();
                    let saved = match Backlogs::load(&profile) {
                        Ok(saved) => saved,
                        Err(error) => {
                            eprintln!("Reading backlogs: {}", crate::redact::redact(&format!("{error:#}")).0);
                            continue;
                        }
                    };
                    attention(&s, &saved);
                    for (key, run) in saved.iter() {
                        if !run.settings.enabled || busy.values().any(|k| k == key) {
                            continue;
                        }
                        let (hands, repo, profile) = (Hands(s.clone()), key.clone(), profile.clone());
                        let idle = idle.clone();
                        let job = jobs.spawn(async move {
                            let mut last = idle.lock().unwrap().remove(&repo);
                            let result = scheduler::tick(&profile, &repo, &hands, &mut last).await;
                            if let Some(last) = last {
                                idle.lock().unwrap().insert(repo, last);
                            }
                            result
                        });
                        busy.insert(job.id(), key.clone());
                    }
                }
            }
        }
    });
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Board {
    repo: Option<String>,
}

type Selection = Result<Query<Board>, QueryRejection>;

fn selected(s: &Shared, query: Selection) -> Result<(Profile, TrackerConfig), ApiError> {
    let Query(board) = query.map_err(|e| bad_request(e.body_text()))?;
    let profile = s.info.profile.reload().map_err(internal)?;
    let repo = board.repo.as_deref().map(str::trim);
    let config = TrackerConfig::for_board(&profile, repo, Slot::Main).map_err(err400)?;
    Ok((profile, config))
}

fn issue(number: &str) -> Result<u64, ApiError> {
    crate::plan::issue_number(number).ok_or_else(|| bad_request("expected a positive issue number"))
}

pub(super) async fn status(
    State(s): State<AppState>,
    query: Selection,
) -> Result<Json<Value>, ApiError> {
    let (profile, config) = selected(&s, query)?;
    let live = Hands(s).live(&config.host);
    let tracker = config.connect(&profile).await.map_err(err400)?;
    let status = tracker
        .backlog_status_of(&profile, &live, crate::runs::unix_now())
        .await
        .map_err(err400)?;
    let mut answer = json!(status);
    answer["repo"] = json!(tracker.config.repo);
    Ok(Json(answer))
}

pub(super) async fn change(
    State(s): State<AppState>,
    query: Selection,
    body: Result<Json<Change>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(change) = body.map_err(|e| bad_request(e.body_text()))?;
    let (profile, config) = selected(&s, query)?;
    let settings = change.save(&profile, &config).map_err(err400)?;
    Ok(Json(json!({ "repo": config.repo, "settings": settings })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Blocker {
    blocker: NamedIssue,
    blocked: bool,
}

pub(super) async fn blocked_by(
    State(s): State<AppState>,
    Path(number): Path<String>,
    query: Selection,
    body: Result<Json<Blocker>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let number = issue(&number)?;
    let Json(change) = body.map_err(|e| bad_request(e.body_text()))?;
    let (profile, config) = selected(&s, query)?;
    let tracker = config.connect(&profile).await.map_err(err400)?;
    tracker
        .set_blocked_by(number, &change.blocker, change.blocked)
        .await
        .map_err(err400)?;
    Ok(Json(json!({
        "repo": tracker.config.repo, "number": number,
        "blocker": change.blocker, "blocked": change.blocked,
    })))
}

pub(super) async fn plan(
    State(s): State<AppState>,
    Path(number): Path<String>,
    query: Selection,
) -> Result<Json<Value>, ApiError> {
    let number = issue(&number)?;
    let (profile, config) = selected(&s, query)?;
    let runs = Backlogs::load(&profile).map_err(internal)?;
    let plan = runs.get(&config).and_then(|run| run.plan(number));
    Ok(Json(
        json!({ "repo": config.repo, "number": number, "plan": plan }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PlanText {
    text: String,
}

pub(super) async fn save_plan(
    State(s): State<AppState>,
    Path(number): Path<String>,
    query: Selection,
    body: Result<Json<PlanText>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let number = issue(&number)?;
    let Json(PlanText { text }) = body.map_err(|e| bad_request(e.body_text()))?;
    // It starts from what is saved, so save the names its steps really run on.
    let text = s.shown_names().real_targets(&text);
    let (profile, config) = selected(&s, query)?;
    let Json(answer) = check_plan(
        State(s),
        Json(super::ops::CheckPlanBody {
            text: text.clone(),
            revision: None,
        }),
    )
    .await;
    let plan = ReadyPlan::from_plan_check(text, answer).map_err(internal)?;
    Backlogs::update(&profile, &config, |run| {
        run.save_plan(number, plan.clone(), false);
        Ok(())
    })
    .map_err(internal)?;
    Ok(Json(
        json!({ "repo": config.repo, "number": number, "plan": plan }),
    ))
}

pub(super) async fn approve(
    State(s): State<AppState>,
    Path(number): Path<String>,
    query: Selection,
    body: Result<Json<PlanText>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let number = issue(&number)?;
    let Json(PlanText { text }) = body.map_err(|e| bad_request(e.body_text()))?;
    let names = s.shown_names();
    let (profile, config) = selected(&s, query)?;
    let plan = Backlogs::update(&profile, &config, |run| {
        run.approve_shown(number, &text, &names)?;
        Ok(run.plan(number).cloned())
    })
    .map_err(err400)?;
    Ok(Json(
        json!({ "repo": config.repo, "number": number, "plan": plan }),
    ))
}
