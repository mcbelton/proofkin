//! From an idea (#1047) in the web UI: the flows' routes, and the [`Host`] their drivers
//! run plans and ask the owner through. A flow's plans are ordinary plans of this agent, so
//! they show on the Tasks page, pause and resume, and resume after a restart; its approvals
//! are the owner's approval requests.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::Result;
use axum::Json;
use axum::extract::{Path, State};
use serde::Deserialize;
use serde_json::{Value, json};

use super::plan_images::{PlanImages, StepImage};
use super::{
    ApiError, AppState, PlanProgress, Shared, bad_request, internal, pause_plan,
    start_plan_with_images,
};
use crate::agent::{ApprovalAsk, Delivered};
use crate::idea::{Flow, Host, Idea, NewFlow, RunEnd};
use crate::images::NewImage;
use crate::repo_new::{NewRepo, Starter};
use crate::runs::RunRecord;

/// The web UI's agent, as a flow sees it.
pub(super) struct IdeaHost(pub(super) AppState);

#[async_trait::async_trait]
impl Host for IdeaHost {
    fn takes_pull_requests(&self, peer: &str, folder: &str) -> bool {
        self.0
            .agent
            .peers()
            .iter()
            .find(|p| p.name == peer)
            .is_some_and(|p| crate::plan::pull_request_refusal(p, folder).is_none())
    }

    async fn start(
        &self,
        text: String,
        images: BTreeMap<String, Vec<NewImage>>,
    ) -> Result<(u64, String), String> {
        self.0.agent.settle_peers().await;
        let images = PlanImages {
            images: Vec::new(),
            step_images: images
                .into_iter()
                .map(|(step, images)| (step, images.into_iter().map(StepImage::New).collect()))
                .collect(),
        };
        let started = start_plan_with_images(&self.0, text, images).await?;
        Ok((started.plan, started.run))
    }

    fn ended(&self, run: &str) -> Option<RunEnd> {
        let record = RunRecord::load(&self.0.info.profile.runs_dir(), run).ok()?;
        Some(RunEnd {
            passed: record.passed(),
            cancelled: record.cancelled(),
            verdict: record.verdict_line(),
        })
    }

    fn running(&self, plan: u64) -> bool {
        // An ended plan keeps its progress file until its run is saved.
        self.0.plans.lock().unwrap().contains_key(&plan)
            || PlanProgress::path(&self.0.info.profile.runs_in_progress_dir(), plan).is_file()
    }

    fn new_id(&self) -> u64 {
        self.0.agent.new_task_id()
    }

    async fn ask(&self, id: u64, ask: ApprovalAsk, again: bool) -> Result<Delivered> {
        if again {
            self.0.agent.rejoin_approval(None, id, &ask).await
        } else {
            self.0.agent.request_approval_as(None, id, &ask).await
        }
    }

    async fn wait(&self) {
        tokio::select! {
            () = self.0.changed.notified() => {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            () = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
    }

    fn changed(&self, id: &str) {
        self.0.send(json!({ "type": "ideas", "id": id }));
    }
}

/// Moves flow `id` along until it is done, unless something here already does.
fn drive(s: &AppState, id: &str) {
    if !s.ideas.begin_driving(id) {
        return;
    }
    let (s, id) = (s.clone(), id.to_owned());
    tokio::spawn(async move {
        let host = IdeaHost(s.clone());
        tokio::select! {
            () = crate::idea::drive(&s.ideas, &id, &host) => {}
            () = s.agent.wait_stopped() => {}
        }
        s.ideas.end_driving(&id);
    });
}

/// Carries on with every flow not done yet: run once the plans stopped by a restart resume.
pub(super) fn resume(s: &AppState) {
    for flow in s.ideas.list() {
        if !flow.done() {
            drive(s, &flow.id);
        }
    }
}

/// Flow `flow` as the page shows it, with the open approval request of its stage, and the
/// images sent with its problem, each with the link that serves it.
fn view(s: &Shared, flow: &Flow) -> Value {
    let approvals = s.agent.approvals();
    let mut view = flow.view(|title| approvals.iter().find(|a| a.title == title).map(|a| a.id));
    if let Ok(told) = s.ideas.images().list(&flow.id)
        && !told.is_empty()
    {
        let link = format!("/api/ideas/{}/images", flow.id);
        view["images"] = json!(crate::images::shown(&told, &link));
    }
    view
}

fn refused(e: anyhow::Error) -> ApiError {
    bad_request(format!("{e:#}"))
}

/// `GET /api/ideas`: every flow, newest first, and them in words for the CLI.
pub(super) async fn list(State(s): State<AppState>) -> Json<Value> {
    let flows = s.ideas.list();
    let message = if flows.is_empty() {
        "No flows from an idea yet: start one with `proofkin idea new` or New from an idea."
            .to_owned()
    } else {
        flows
            .iter()
            .map(|f| format!("{}  {}\n  {}", f.id, f.title, f.status_text()))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let ideas: Vec<Value> = flows.iter().map(|f| view(&s, f)).collect();
    Json(json!({ "ideas": ideas, "message": message }))
}

/// `GET /api/ideas/{id}`.
pub(super) async fn get(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let flow = s
        .ideas
        .get(&id)
        .map_err(refused)?
        .ok_or_else(|| bad_request(format!("there is no idea {id}")))?;
    Ok(Json(
        json!({ "idea": view(&s, &flow), "message": flow.status_text() }),
    ))
}

#[derive(Deserialize)]
pub(super) struct NewBody {
    problem: String,
    #[serde(default)]
    users: String,
    #[serde(default)]
    constraints: String,
    peer: String,
    /// A folder the peer shares.
    #[serde(default)]
    folder: Option<String>,
    /// Or a new GitHub repository by that name, as a folder of the peer: a digital worker of
    /// the owner's, or a connected worker that links it for this agent.
    #[serde(default)]
    new_repo: Option<String>,
    /// The new repository's starter, owner, visibility (private unless `false`), license
    /// and whether it has the spec and design starters.
    #[serde(default)]
    starter: Starter,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default = "super::yes")]
    private: bool,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    spec: bool,
    /// The owner confirmed the new repository's name, visibility and owner: nothing is
    /// made without it.
    #[serde(default)]
    confirmed: bool,
    #[serde(default)]
    reviewers: Option<String>,
    #[serde(default)]
    test: Option<String>,
    #[serde(default)]
    lint: Option<String>,
    /// The images sent with the problem (#1401), each `{"name", "data"}` with the content in
    /// base64: kept with the flow, and given to the turns that start its stages' plans from
    /// the idea.
    #[serde(default)]
    images: Vec<NewImage>,
}

/// `POST /api/ideas`: a new flow. Its first plan starts now (a plan that can't start
/// leaves no flow behind), or, with a new repository, once the worker shares it.
pub(super) async fn create(
    State(s): State<AppState>,
    Json(body): Json<NewBody>,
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
    let new = NewFlow {
        idea: Idea {
            problem: body.problem,
            users: body.users,
            constraints: body.constraints,
        },
        peer: body.peer,
        folder,
        reviewers: body.reviewers,
        test: body.test,
        lint: body.lint,
    };
    // Checked before anything is made.
    let checked = Flow::new("idea-0".to_owned(), new.clone()).map_err(refused)?;
    // Its images too, and that the turns they go to take them (#1401).
    let told = super::images::checked(&body.images)?;
    let images = crate::images::as_told(&body.images, &told);
    if !images.is_empty() {
        let text = checked.plan_text(0, false).map_err(refused)?;
        let plan = crate::plan::Plan::parse(&text).map_err(refused)?;
        if let Some(why) = plan
            .steps
            .iter()
            .filter(|step| step.after.is_empty() && step.runs_model())
            .find_map(|step| super::plan_images::refusal(&s, &plan, step))
        {
            return Err(super::images::refused(why));
        }
    }
    let mut said = String::new();
    if new_repo {
        if !body.confirmed {
            return Err(bad_request(
                "confirm the new repository's name, visibility and owner first: nothing was \
                 created",
            ));
        }
        let repo = NewRepo {
            name: checked.folder.clone(),
            owner: body.owner,
            private: body.private,
            starter: body.starter,
            license: body.license,
            spec: body.spec,
            folder: Some(checked.folder.clone()),
        };
        said = new_repository(&s, &checked, &repo).await.map_err(refused)?;
    }
    let flow = s.ideas.create(new).map_err(refused)?;
    if let Err(e) = s.ideas.images().save(&flow.id, &images) {
        let _ = s.ideas.remove(&flow.id);
        return Err(internal(format!("{e:#}")));
    }
    if !new_repo
        && let Err(error) = crate::idea::start_stage(&s.ideas, &flow.id, &IdeaHost(s.clone())).await
    {
        let _ = s.ideas.remove(&flow.id);
        s.send(json!({ "type": "ideas" }));
        return Err(bad_request(error));
    }
    drive(&s, &flow.id);
    let flow = s.ideas.get(&flow.id).map_err(refused)?.unwrap_or(flow);
    s.system(
        "info",
        format!(
            "Started {} from an idea: {}. Its spec and prototype come first; you approve \
             each stage before the next.",
            flow.id, flow.title
        ),
    );
    s.send(json!({ "type": "ideas", "id": flow.id }));
    let message = format!(
        "Started {}: {}. {}{said}",
        flow.id,
        flow.title,
        flow.status_text()
    );
    Ok(Json(
        json!({ "id": flow.id, "idea": view(&s, &flow), "message": message }),
    ))
}

/// Makes the new GitHub repository `repo` with the owner's account and has the peer of
/// `flow` link it, taking pull request steps: a digital worker of the owner's, with full
/// access for the owner, or a connected worker that links it for this agent (see
/// [`super::repo_links::make_new_repo`]). What to tell the owner.
async fn new_repository(s: &Shared, flow: &Flow, repo: &NewRepo) -> Result<String> {
    let me = s.info.profile.reload()?;
    let peer = flow.peer.as_str();
    let (made, worker) = super::repo_links::make_new_repo(s, &me, peer, repo).await?;
    let (slug, name) = (&made.slug, &made.folder);
    s.system("info", crate::repo_new::made_text(&made, peer));
    let missing: Vec<&str> = [flow.test.as_str(), flow.lint.as_str()]
        .into_iter()
        .filter(|check| !made.checks.contains_key(*check))
        .collect();
    let checks = if missing.is_empty() {
        String::new()
    } else {
        format!(
            " It has no check {} yet: add it to folder {name} before the implementation runs.",
            missing.join(" or ")
        )
    };
    Ok(match worker {
        Some(worker) if worker.is_running() => format!(
            " Made {slug} as folder {name} on {peer}: restart {peer} so it lets you use the \
             folder; the spec starts once it does.{checks}"
        ),
        Some(_) => format!(
            " Made {slug} as folder {name} on {peer}: start {peer}; the spec starts once it \
             runs.{checks}"
        ),
        None => format!(
            " Made {slug} as folder {name} on {peer}, which shares it with you; the spec \
             starts once it does.{checks}"
        ),
    })
}

/// `POST /api/ideas/{id}/pause`: no stage or plan of it starts, and the owner isn't asked,
/// until it is resumed; its running plan pauses too.
pub(super) async fn pause(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let plan = s.ideas.pause(&id, "you").map_err(refused)?;
    let mut message =
        format!("Paused {id}: nothing of it starts and you aren't asked until you resume it.");
    if let Some(plan) = plan
        && let Ok(paused) = pause_plan(&s, plan, None, false, "you")
    {
        message = format!("{message} {paused}");
    }
    changed(&s, &id, message)
}

/// `POST /api/ideas/{id}/resume`: it goes on where it left off, its running plan too.
pub(super) async fn resume_route(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let plan = s.ideas.resume(&id).map_err(refused)?;
    let mut message = format!("Resumed {id}.");
    if let Some(plan) = plan
        && let Ok(resumed) = pause_plan(&s, plan, None, true, "you")
    {
        message = format!("{message} {resumed}");
    }
    drive(&s, &id);
    changed(&s, &id, message)
}

#[derive(Deserialize)]
pub(super) struct RedoBody {
    #[serde(default)]
    note: String,
}

/// `POST /api/ideas/{id}/redo`: does its rejected or failed stage again, with the owner's
/// note on what to change.
pub(super) async fn redo(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<RedoBody>,
) -> Result<Json<Value>, ApiError> {
    s.ideas.redo(&id, &body.note).map_err(refused)?;
    drive(&s, &id);
    changed(&s, &id, format!("Doing {id}'s stage again."))
}

fn changed(s: &Shared, id: &str, message: String) -> Result<Json<Value>, ApiError> {
    s.send(json!({ "type": "ideas", "id": id }));
    let flow = s
        .ideas
        .get(id)
        .map_err(internal)?
        .ok_or_else(|| bad_request(format!("there is no idea {id}")))?;
    Ok(Json(json!({ "idea": view(s, &flow), "message": message })))
}
