//! Images with plans (#1401): the Plan box's request and a plan's steps, and From an idea.
//!
//! - The images sent in the Plan box go to the turn that writes the plan (`POST
//!   /api/plans/draft` with `images`, see [`super::draft_plan`]), as other turns' do.
//! - Running a plan (`POST /api/plans`), the request's images (`images`) are kept with the
//!   plan, and each step may carry some of them or new ones (`step_images`, by step id:
//!   `{"request": 0}` for the request's first, `{"name", "data"}` for a new one). A step's
//!   images can change until it runs (`PUT /api/plans/{id}/steps/{step}/images`).
//! - They are kept with the plan in the profile (see [`crate::profile::Profile::task_images`]),
//!   each step's under its task's id, never in the plan's text, the run's issues or knowledge.
//!   They go only with that step's task, to the peer that runs it (see
//!   [`crate::plan::StepImages`]), and only a step a model runs carries any, whose peer, or a
//!   member of whose squad, takes them; otherwise it is refused, saying why.
//! - An idea's problem keeps its images with its flow (see [`crate::idea::Ideas::images`]):
//!   they go with the turns that start each stage's plan from the idea, and are never posted
//!   to the tracker.

use std::collections::{BTreeMap, HashMap, HashSet};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, bad_request, internal};
use crate::attachments::AttachedText;
use crate::images::{ImageStore, NewImage, ShownImage};
use crate::llm::LlmTask;
use crate::plan::{Plan, Step, Target};

/// An image a plan step is given: one of its request's, by its place from 0
/// (`{"request": 0}`), or a new one (`{"name": "shot.png", "data": "<base64>"}`).
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub(super) enum StepImage {
    Request { request: usize },
    New(NewImage),
}

/// The images a plan starts with: its request's, sent with it in the Plan box and kept with
/// the plan, and those its steps carry, by step id.
#[derive(Debug, Clone, Default, Deserialize)]
pub(super) struct PlanImages {
    #[serde(default)]
    pub(super) images: Vec<NewImage>,
    #[serde(default)]
    pub(super) step_images: BTreeMap<String, Vec<StepImage>>,
    /// The text of the documents, topics and links steps carry, by step id (#1840): only From
    /// an idea gives any (its problem's, to the steps that start a stage's plan from it), never
    /// a request's body. Kept with each step's images, they go in its prompt to its peer only
    /// as far as that peer may have them (see [`crate::attachments::refusal`]).
    #[serde(skip)]
    pub(super) step_attachments: BTreeMap<String, Vec<AttachedText>>,
}

/// [`PlanImages`] checked: each keeps to the limits under the name it is told by, and each
/// step that carries some may.
#[derive(Debug, Default)]
pub(super) struct CheckedImages {
    request: Vec<NewImage>,
    steps: BTreeMap<String, Vec<NewImage>>,
    attached: BTreeMap<String, Vec<AttachedText>>,
}

/// What a plan and its steps show of the images they keep, and of their steps' attachments.
#[derive(Debug, Default)]
pub(super) struct KeptImages {
    pub(super) plan: Vec<ShownImage>,
    pub(super) steps: HashMap<String, Vec<ShownImage>>,
    pub(super) attached: HashMap<String, Vec<crate::attachments::Told>>,
}

/// Where the images kept with task (or plan) `id` are served.
fn link(id: u64) -> String {
    format!("/api/tasks/{id}/images")
}

/// `given`, with each of the request's images it names read by `request`.
fn resolve(
    given: &[StepImage],
    request: impl Fn(usize) -> Result<Option<NewImage>, String>,
) -> Result<Vec<NewImage>, String> {
    given
        .iter()
        .map(|image| match image {
            StepImage::New(image) => Ok(image.clone()),
            StepImage::Request { request: at } => request(*at)?
                .ok_or_else(|| format!("the request has no image {at} (they count from 0)")),
        })
        .collect()
}

/// Why step `step` of `plan` (as prepared) can't carry images, if it can't: it runs no
/// model, or its peer, or every member of its squad, doesn't take images with its provider
/// and model. A peer not connected now is decided when the step is sent: it goes only to a
/// peer that takes them.
pub(super) fn refusal(s: &Shared, plan: &Plan, step: &Step) -> Option<String> {
    if !step.runs_model() {
        return Some(format!(
            "step {} runs no model (a sign-off, pull request, team, availability or @workiq \
             step): only a step a model runs carries images",
            step.id
        ));
    }
    let model = step.model.as_deref().or(plan.model.as_deref());
    let takes = match &step.target {
        Target::Peer(name) => match s.agent.peers().into_iter().find(|p| &p.name == name) {
            Some(peer) => s.agent.takes_images(peer.id, step.provider, model),
            None => Ok(()),
        },
        Target::Squad(squad) => {
            let squads = s.squads.lock().unwrap().clone();
            let mut task = LlmTask::new(step.provider, "");
            task.model = model.map(str::to_owned);
            crate::plan::squad_choice_with(&s.agent, &squads, squad, &task, &HashSet::new(), true)
                .map(drop)
        }
        Target::Workiq => Ok(()),
    };
    takes.err().map(|e| format!("step {}: {e:#}", step.id))
}

/// Checks `images` for plan `ready` (prepared to run) before anything of it is kept: the
/// request's and each step's keep to the limits, and each step that carries some may (see
/// [`refusal`]). What is wrong, if anything, in the owner's words.
pub(super) fn check(s: &Shared, ready: &Plan, images: PlanImages) -> Result<CheckedImages, String> {
    let told = crate::images::check(&images.images).map_err(|e| format!("{e:#}"))?;
    let request = crate::images::as_told(&images.images, &told);
    let mut steps = BTreeMap::new();
    for (id, given) in images.step_images {
        if given.is_empty() {
            continue;
        }
        let step = ready
            .steps
            .iter()
            .find(|step| step.id == id)
            .ok_or_else(|| format!("the plan has no step {id} to give images to"))?;
        let images = resolve(&given, |at| Ok(request.get(at).cloned()))?;
        let told = crate::images::check(&images).map_err(|e| format!("step {id}: {e:#}"))?;
        if let Some(why) = refusal(s, ready, step) {
            return Err(super::images::refusal(why));
        }
        steps.insert(id, crate::images::as_told(&images, &told));
    }
    let mut attached = BTreeMap::new();
    for (id, given) in images.step_attachments {
        if given.is_empty() {
            continue;
        }
        let step = ready
            .steps
            .iter()
            .find(|step| step.id == id)
            .ok_or_else(|| format!("the plan has no step {id} to give attachments to"))?;
        if !step.runs_model() {
            return Err(format!(
                "step {id} runs no model: only a step a model runs carries attachments"
            ));
        }
        attached.insert(id, given);
    }
    Ok(CheckedImages {
        request,
        steps,
        attached,
    })
}

/// Keeps `images` with plan `plan`, and each step's with its task (`ids`, by step), its
/// attachments beside them: what each shows of them. Should one fail, none is kept.
pub(super) fn keep(
    s: &Shared,
    plan: u64,
    ids: &HashMap<String, u64>,
    images: &CheckedImages,
) -> Result<KeptImages, String> {
    let store = s.info.profile.task_images();
    let mut keys = Vec::new();
    let kept = (|| -> anyhow::Result<KeptImages> {
        let mut kept = KeptImages::default();
        if !images.request.is_empty() {
            keys.push(plan.to_string());
            let told = store.save(&plan.to_string(), &images.request)?;
            kept.plan = crate::images::shown(&told, &link(plan));
        }
        let steps: std::collections::BTreeSet<&String> =
            images.steps.keys().chain(images.attached.keys()).collect();
        for step in steps {
            let id = ids[step];
            keys.push(id.to_string());
            let step_images = images.steps.get(step).map_or(&[][..], Vec::as_slice);
            let attached = images.attached.get(step).map_or(&[][..], Vec::as_slice);
            let told = store.save_with(&id.to_string(), step_images, attached)?;
            if !told.is_empty() {
                kept.steps
                    .insert(step.clone(), crate::images::shown(&told, &link(id)));
            }
            if !attached.is_empty() {
                kept.attached
                    .insert(step.clone(), crate::attachments::told(attached));
            }
        }
        Ok(kept)
    })();
    kept.map_err(|e| {
        super::forget_images(&store, &keys);
        format!("the plan's images couldn't be kept: {e:#}")
    })
}

/// Message `from`'s images and attachments in `store`, kept again as message `to`'s: what is
/// told of its images.
fn copy(store: &ImageStore, from: &str, to: &str) -> anyhow::Result<Vec<crate::images::ImageRef>> {
    let told = store.list(from)?;
    let attached = store.attached(from)?;
    if told.is_empty() && attached.is_empty() {
        return Ok(told);
    }
    let mut images = Vec::with_capacity(told.len());
    for at in 0..told.len() {
        if let Some((image, data)) = store.read(from, at)? {
            images.push(NewImage::new(image.name, data));
        }
    }
    store.save_with(to, &images, &attached)
}

/// A run that resumes plan `earlier` (as plan `plan`, its steps' tasks `ids`) keeps its
/// images: the request's, and those of each step that runs again (`runs`), as long as their
/// tasks are still kept. What each step shows of them.
pub(super) fn carry(
    s: &Shared,
    earlier: Option<u64>,
    plan: u64,
    ids: &HashMap<String, u64>,
    runs: impl Fn(&str) -> bool,
) -> HashMap<String, Vec<ShownImage>> {
    let mut shown = HashMap::new();
    let Some(earlier) = earlier else {
        return shown;
    };
    let before: HashMap<String, u64> = s
        .tasks
        .lock()
        .unwrap()
        .iter()
        .filter(|t| t.plan == Some(earlier))
        .filter_map(|t| Some((t.step.clone()?, t.id)))
        .collect();
    let store = s.info.profile.task_images();
    let mut moves = vec![(earlier.to_string(), plan.to_string(), None)];
    for (step, id) in ids {
        if let Some(old) = before.get(step).filter(|_| runs(step)) {
            moves.push((old.to_string(), id.to_string(), Some((step, *id))));
        }
    }
    for (from, to, step) in moves {
        match copy(&store, &from, &to) {
            Ok(told) if !told.is_empty() => {
                if let Some((step, id)) = step {
                    shown.insert(step.clone(), crate::images::shown(&told, &link(id)));
                }
            }
            Ok(_) => {}
            Err(e) => s.system(
                "warn",
                format!("The images of plan {earlier} didn't go with its resumed run: {e:#}"),
            ),
        }
    }
    shown
}

#[derive(Deserialize)]
pub(super) struct StepImagesBody {
    #[serde(default)]
    images: Vec<StepImage>,
}

/// `PUT /api/plans/{id}/steps/{step}/images` with `{"images": [...]}` (each `{"request": n}`,
/// one of the plan's request's, or `{"name", "data"}`, a new one; none: it carries none):
/// the images step `step` of running plan `id` carries, in place of those it had, while it
/// hasn't run. A 404 for a plan not running here or an unknown step, a 409 for a step that
/// has started, and a 400 for images over the limits or a step that can't carry them.
pub(super) async fn put_step_images(
    State(s): State<AppState>,
    Path((plan, step)): Path<(u64, String)>,
    Json(body): Json<StepImagesBody>,
) -> Result<Json<Value>, ApiError> {
    let not_found = |what: String| (StatusCode::NOT_FOUND, Json(json!({ "error": what })));
    let control = s
        .plans
        .lock()
        .unwrap()
        .get(&plan)
        .cloned()
        .ok_or_else(|| not_found(format!("plan {plan} isn't running here")))?;
    let (Some(task), Some(prepared)) = (
        control.steps.get(&step).copied(),
        control.plan.steps.iter().find(|s| s.id == step),
    ) else {
        return Err(not_found(format!("plan {plan} has no step {step}")));
    };
    let waiting = s.tasks.lock().unwrap().iter().any(|t| {
        t.id == task
            && t.status == "waiting"
            && t.finished_ms.is_none()
            && t.output.is_none()
            && t.redo.is_none()
    });
    if !waiting {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({
                "error": format!(
                    "step {step} has already started: its images change only before it runs"
                ),
            })),
        ));
    }
    let store = s.info.profile.task_images();
    let request = |at| match store.read(&plan.to_string(), at) {
        Ok(read) => Ok(read.map(|(image, data)| NewImage::new(image.name, data))),
        Err(e) => Err(format!("{e:#}")),
    };
    let images = resolve(&body.images, request).map_err(bad_request)?;
    let told = super::images::checked(&images)?;
    if !told.is_empty()
        && let Some(why) = refusal(&s, &control.plan, prepared)
    {
        return Err(super::images::refused(why));
    }
    // The attachments it carries stay with it.
    let attached = store.attached(&task.to_string()).map_err(internal)?;
    let told = store
        .save_with(
            &task.to_string(),
            &crate::images::as_told(&images, &told),
            &attached,
        )
        .map_err(internal)?;
    let shown = crate::images::shown(&told, &link(task));
    s.update_task(task, |t| t.images = shown.clone());
    let n = shown.len();
    let message = match n {
        0 => format!("Step {step} of plan {plan} carries no images."),
        1 => format!("Step {step} of plan {plan} carries 1 image, to the peer that runs it."),
        _ => format!("Step {step} of plan {plan} carries {n} images, to the peer that runs it."),
    };
    Ok(Json(json!({ "images": shown, "message": message })))
}

/// `GET /api/ideas/{id}/images/{n}`: image `n` (from 0) sent with idea `id`'s problem.
pub(super) async fn idea_image(
    State(s): State<AppState>,
    Path((id, at)): Path<(String, usize)>,
) -> Result<Response, ApiError> {
    s.ideas
        .get(&id)
        .ok()
        .flatten()
        .ok_or_else(super::images::no_image)?;
    super::images::serve(s.ideas.images().read(&id, at))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use anyhow::Result;
    use async_trait::async_trait;
    use serde_json::{Value, json};

    use super::super::TaskView;
    use super::super::ideas::IdeaHost;
    use super::super::images::tests::{Boss, boss, model, screenshot};
    use crate::audit::AuditLog;
    use crate::evidence::sha256_hex;
    use crate::idea::{Host, Idea, NewFlow};
    use crate::images::NewImage;
    use crate::images::tests::png;
    use crate::llm::copilot::fake_cli::FakeCli;
    use crate::llm::{Executor, LlmTask, Provider, Ran, TaskContext};

    /// A model that records the tasks it is given, and answers each once the test lets it.
    struct Held {
        got: Mutex<Vec<LlmTask>>,
        go: tokio::sync::Semaphore,
    }

    impl Held {
        fn new() -> Self {
            Self {
                got: Mutex::new(Vec::new()),
                go: tokio::sync::Semaphore::new(0),
            }
        }
    }

    #[async_trait]
    impl Executor for Held {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, task: &LlmTask, _: &TaskContext) -> Result<Ran> {
            self.got.lock().unwrap().push(task.clone());
            self.go.acquire().await?.forget();
            Ok(Ran::new("hello", None))
        }
    }

    /// Waits until `done` holds, or fails the test after a minute.
    async fn until(what: &str, done: impl Fn() -> bool) {
        for _ in 0..1200 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never: {what}");
    }

    /// Task `id` as the boss's web UI shows it.
    fn task(boss: &Boss, id: u64) -> TaskView {
        let tasks = boss.server.shared.tasks.lock().unwrap();
        tasks
            .iter()
            .find(|t| t.id == id)
            .cloned()
            .expect("the task")
    }

    /// Task `id` once it has ended.
    async fn ended(boss: &Boss, id: u64) -> TaskView {
        until(&format!("task {id} ends"), || {
            task(boss, id).finished_ms.is_some()
        })
        .await;
        task(boss, id)
    }

    /// The attachments of each message the fake CLI got: each one's name and the SHA-256 of
    /// what its file held while the model ran.
    fn attachments(sent: &[Vec<Value>]) -> Vec<Vec<(String, String)>> {
        sent.iter()
            .map(|message| {
                message
                    .iter()
                    .map(|file| {
                        let name = file["attachment"]["displayName"].as_str().unwrap_or("?");
                        let held = file["held"].as_str().unwrap_or("none");
                        (name.to_owned(), held.to_owned())
                    })
                    .collect()
            })
            .collect()
    }

    /// #1401: a plan run from the Plan box (`POST /api/plans` with `{"text", "images",
    /// "step_images": {"look": [{"request": 0}]}}`) keeps the request's image with the plan and
    /// gives it to step `look` only: it reaches the Copilot runner of the peer that runs that
    /// step as a file attachment, and its answer names it. Step `fix`, after it on the same
    /// peer, gets look's results but not its image: only the image it was given while it
    /// waited (`PUT /api/plans/{id}/steps/fix/images`), which a step that ran or runs can't
    /// be. The other peer's step gets nothing, and a step on that peer, whose model doesn't
    /// take images, is refused them, keeping nothing.
    #[tokio::test]
    async fn a_plan_steps_images_reach_only_that_steps_runner() {
        let boss = boss().await;
        let root = tempfile::tempdir().unwrap();
        let (seer, seen) =
            FakeCli::start(root.path().to_path_buf(), false, vec![model("sees", true)]).executor();
        let seer = boss.peer("seer", seer, vec![model("sees", true)]).await;
        let held = Arc::new(Held::new());
        let blind = boss
            .peer("blind", held.clone(), vec![model("sees", false)])
            .await;
        let (data, image) = screenshot();
        let hash = sha256_hex(&data);
        let text = [
            "look @seer model=sees What is wrong on this screen?",
            "hold @blind model=sees Say hello.",
            "fix after look,hold @seer model=sees Say what to fix.",
        ]
        .join("\n");
        let plan_with =
            |steps: Value| json!({ "text": text, "images": [image.clone()], "step_images": steps });
        let kept = boss.server.shared.info.profile.task_images();

        // To the peer whose model doesn't take images, or an image the request hasn't got:
        // refused, keeping nothing.
        let (status, refused) = boss
            .post(
                "/api/plans",
                plan_with(json!({ "hold": [{ "request": 0 }] })),
            )
            .await;
        assert_eq!(status, 400, "{refused}");
        let error = refused["error"].as_str().unwrap();
        assert!(
            error.starts_with("step hold: blind can't take images: sees doesn't take images")
                && error.contains("Send the message without its images"),
            "{error}"
        );
        let (status, refused) = boss
            .post(
                "/api/plans",
                plan_with(json!({ "look": [{ "request": 1 }] })),
            )
            .await;
        assert_eq!(status, 400, "{refused}");
        assert_eq!(
            refused["error"],
            "the request has no image 1 (they count from 0)"
        );
        assert!(kept.messages().unwrap().is_empty(), "nothing kept");

        let (status, started) = boss
            .post(
                "/api/plans",
                plan_with(json!({ "look": [{ "request": 0 }] })),
            )
            .await;
        assert_eq!(status, 200, "{started}");
        let plan = started["plan"].as_u64().unwrap();
        let step = |name: &str| started["steps"][name].as_u64().unwrap();
        assert_eq!(
            started["images"][0]["url"],
            format!("/api/tasks/{plan}/images/0")
        );
        let url = format!("/api/tasks/{}/images/0", step("look"));
        let shown = task(&boss, step("look")).images;
        assert_eq!(shown[0].url, url);
        assert_eq!(shown[0].image.sha256, hash);
        assert!(task(&boss, step("fix")).images.is_empty());

        let look = ended(&boss, step("look")).await;
        assert_eq!(look.status, "done", "{:?}", look.output);
        let output = look.output.unwrap();
        assert!(
            output.contains(&format!("screen.png (sha256 {hash})")),
            "its answer names the image: {output}"
        );
        until("the other peer runs its step", || {
            !held.got.lock().unwrap().is_empty() && task(&boss, step("hold")).status == "running"
        })
        .await;

        // A step's images change only before it runs.
        let put = |name: &str, images: Value| {
            let path = format!("/api/plans/{plan}/steps/{name}/images");
            let boss = &boss;
            async move {
                boss.call(reqwest::Method::PUT, &path, json!({ "images": images }))
                    .await
            }
        };
        assert_eq!(put("look", json!([])).await.0, 409, "it ran");
        assert_eq!(put("hold", json!([])).await.0, 409, "it runs");
        let sketch = png(64);
        let new = json!([{ "name": "sketch.png", "data": data_encoding::BASE64.encode(&sketch) }]);
        let (status, given) = put("fix", new).await;
        assert_eq!(status, 200, "{given}");
        assert_eq!(given["images"][0]["name"], "sketch.png");
        assert_eq!(task(&boss, step("fix")).images.len(), 1);
        held.go.add_permits(1);
        let fix = ended(&boss, step("fix")).await;
        assert_eq!(fix.status, "done", "{:?}", fix.output);

        // The runner got the image with look's task only, and fix's own with fix's.
        let sent = attachments(&seen.lock().unwrap());
        assert_eq!(
            sent,
            [
                vec![("screen.png".to_owned(), hash.clone())],
                vec![("sketch.png".to_owned(), sha256_hex(&sketch))],
            ]
        );
        let got = held.got.lock().unwrap().clone();
        assert_eq!(got.len(), 1);
        assert!(got[0].images.is_empty(), "the other peer got no image");
        let audited = AuditLog::read(&seer.audit, 10).unwrap();
        let named: Vec<Vec<&str>> = audited
            .iter()
            .map(|entry| entry.images.iter().map(|i| i.name.as_str()).collect())
            .collect();
        assert!(
            named.contains(&vec!["screen.png"]) && named.contains(&vec!["sketch.png"]),
            "{named:?}"
        );
        let (status, kind, _, served) = boss.image(&url, true).await;
        assert_eq!((status, kind.as_str()), (200, "image/png"));
        assert!(served == data, "served as it was sent");
        seer.agent.shutdown().await;
        blind.agent.shutdown().await;
        boss.agent.shutdown().await;
    }

    /// #1401: the images sent with an idea's problem are kept with its flow, and the plan of
    /// its stage starts with them on the step that plans from the idea, as the flow's host
    /// starts it: they reach that step's runner as file attachments, and no later step's.
    /// Neither the plan's text nor the flow's file holds them.
    #[tokio::test]
    async fn an_ideas_images_reach_the_turn_that_plans_from_it() {
        let boss = boss().await;
        let root = tempfile::tempdir().unwrap();
        let (seer, seen) =
            FakeCli::start(root.path().to_path_buf(), false, vec![model("sees", true)]).executor();
        let seer = boss.peer("seer", seer, vec![model("sees", true)]).await;
        let s = boss.server.shared.clone();
        let flow = s
            .ideas
            .create(NewFlow {
                idea: Idea {
                    problem: "Shoppers can't find their past orders".to_owned(),
                    ..Idea::default()
                },
                peer: "seer".to_owned(),
                folder: "data".to_owned(),
                ..NewFlow::default()
            })
            .unwrap();
        let (data, _) = screenshot();
        let hash = sha256_hex(&data);
        s.ideas
            .images()
            .save(&flow.id, &[NewImage::new("orders.png", data)])
            .unwrap();
        // A stage's plan, as a flow writes one: its first step plans from the idea.
        let text = format!(
            "spec @seer model=sees Write the spec for: {}\n{}\n",
            flow.idea.problem, "review after spec @seer model=sees Review the spec."
        );
        let images = s.ideas.stage_images(&flow, &text).unwrap();
        assert_eq!(images.keys().collect::<Vec<_>>(), ["spec"]);
        let (plan, _) = IdeaHost(s.clone())
            .start(text.clone(), images, Default::default())
            .await
            .unwrap();
        let steps: Vec<(String, u64)> = s
            .tasks
            .lock()
            .unwrap()
            .iter()
            .filter(|t| t.plan == Some(plan))
            .map(|t| (t.step.clone().unwrap(), t.id))
            .collect();
        assert_eq!(steps.len(), 2);
        for (_, id) in &steps {
            let done = ended(&boss, *id).await;
            assert_eq!(done.status, "done", "{:?}", done.output);
        }
        let spec = steps.iter().find(|(name, _)| name == "spec").unwrap().1;
        assert_eq!(task(&boss, spec).images[0].image.name, "orders.png");
        let sent = attachments(&seen.lock().unwrap());
        assert_eq!(
            sent,
            [vec![("orders.png".to_owned(), hash.clone())], vec![]]
        );
        let file = std::fs::read_to_string(
            s.info
                .profile
                .dir
                .join("ideas")
                .join(format!("{}.json", flow.id)),
        )
        .unwrap();
        assert!(!file.contains(&hash) && !text.contains(&hash));
        seer.agent.shutdown().await;
        boss.agent.shutdown().await;
    }
}
