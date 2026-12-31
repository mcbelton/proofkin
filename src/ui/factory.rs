//! The web UI's agent factory (docs/agent-factory.md, section 14), as its contract says
//! (docs/agent-factory/spec/openapi.json): the templates, drafts and their checks, the
//! factory's agents, and evaluations: what one would run, running it on the owner's
//! evaluation worker, its progress and report, and cancelling it. Behind the web UI's
//! token; other agents reach the same functions over MCP ([`super::connect`]), and what
//! they do is recorded as theirs (`by`).

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use futures_util::FutureExt;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, bad_request, internal};
use crate::agent::MAX_CONCURRENT_TASKS;
use crate::factory::blueprint::{Catalog, Problem, from_value, has_errors, name_problem};
use crate::factory::report::{EvalState, Evaluation, Thresholds};
use crate::factory::routing::Route;
use crate::factory::runner::{self, Judges, Request, Runner};
use crate::factory::store::{
    Draft, DraftStatus, FactoryStore, ImprovementStatus, Lifecycle, Provenance, UNDO_MS, now,
};
use crate::factory::{capabilities, draft, improve, observe, reuse, templates};
use crate::llm::{Executor, ExecutorConfig, Provider, SdkExecutor};

fn status(code: StatusCode, message: impl ToString) -> ApiError {
    (code, Json(json!({ "error": message.to_string() })))
}

fn not_found(message: impl ToString) -> ApiError {
    status(StatusCode::NOT_FOUND, message)
}

fn conflict(message: impl ToString) -> ApiError {
    status(StatusCode::CONFLICT, message)
}

/// Who did it, as the factory records it: the profile's owner here, or another agent.
pub(super) fn owner(s: &Shared) -> String {
    s.info.profile.name.clone()
}

/// What a check found, as the contract shows it.
fn check_result(problems: &[Problem], increases: Vec<String>) -> Value {
    json!({ "passed": !has_errors(problems), "problems": problems, "increases": increases })
}

/// A draft as the contract shows it: its blueprint, problems, provenance and tries.
fn draft_json(draft: &Draft, problems: &[Problem]) -> Value {
    json!({
        "blueprint": draft.blueprint,
        "problems": problems,
        "provenance": draft.provenance,
        "tries": draft.tries,
    })
}

fn catalog_of(s: &Shared, name: &str) -> Result<Catalog, ApiError> {
    Catalogs::new(s).without(name)
}

/// The profile's catalog for one answer, read once (it reads many files) however many
/// agents' drafts the answer checks against it.
struct Catalogs<'a> {
    s: &'a Shared,
    read: Option<Catalog>,
}

impl<'a> Catalogs<'a> {
    fn new(s: &'a Shared) -> Self {
        Self { s, read: None }
    }

    /// The catalog for checking `name`'s own draft (see [`Catalog::without`]).
    fn without(&mut self, name: &str) -> Result<Catalog, ApiError> {
        let catalog = match self.read.take() {
            Some(catalog) => catalog,
            None => Catalog::of(&self.s.profile_now()).map_err(internal)?,
        };
        self.read = Some(catalog.clone());
        Ok(catalog.without(name))
    }
}

pub(super) async fn list_templates() -> Json<Value> {
    Json(json!({ "templates": templates::list() }))
}

/// A new draft, as asked for: by description (the profile's model writes it), from a
/// template, or both.
#[derive(Debug, Default, Deserialize)]
pub(super) struct NewDraft {
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub template: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    /// The provider whose model writes it (default: the first the profile is signed in to).
    #[serde(default)]
    pub provider: Option<Provider>,
    /// What it must have, as a goal's needs say it (`access:full`, `mcp:pdf/read_pdf`): the
    /// model's draft asks for each, and the agents offered first are matched against them.
    #[serde(default)]
    pub needs: Vec<String>,
    /// Draft it even when an agent here already fits its goal: a variant made on purpose.
    #[serde(default)]
    pub variant: bool,
}

pub(super) async fn create_draft(
    State(s): State<AppState>,
    Json(body): Json<NewDraft>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (code, answer) = new_draft(&s, body, DraftFor::Page).await?;
    Ok((code, Json(answer)))
}

/// What a goal asks of an agent, to find the agents that already fit it.
#[derive(Debug, Deserialize)]
pub(super) struct MatchAsk {
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub needs: Vec<String>,
}

/// The matches `found`, as the contract shows them, with the offer to make the owner.
fn matches_json(found: &reuse::Found) -> Value {
    let mut value = serde_json::to_value(found).unwrap_or_default();
    value["offer"] = json!(found.offer());
    value
}

/// The owner's identity key, which signs the releases and reports a match must have here.
fn owner_id(s: &Shared) -> String {
    s.agent.id().to_string()
}

/// `POST /api/factory/matches`: the factory's agents that fit a goal, best first, with the
/// one to reuse when exactly one fits it wholly (#3046).
pub(super) async fn match_agents(
    State(s): State<AppState>,
    Json(body): Json<MatchAsk>,
) -> Result<Json<Value>, ApiError> {
    let goal =
        reuse::Goal::new(&body.goal, &body.needs).map_err(|e| bad_request(format!("{e:#}")))?;
    let store = FactoryStore::of(&s.profile_now());
    let found = reuse::find(&store, &owner_id(&s), &goal).map_err(internal)?;
    Ok(Json(matches_json(&found)))
}

/// Something that starts in a task of its own, and what stops it. Dropped before it started,
/// it still starts to its end and is then stopped, so nothing it began is left running.
struct Starting<T, S>
where
    T: Send + 'static,
    S: Future<Output = ()> + Send + 'static,
{
    running: Option<tokio::task::JoinHandle<anyhow::Result<T>>>,
    stop: fn(T) -> S,
}

impl<T, S> Starting<T, S>
where
    T: Send + 'static,
    S: Future<Output = ()> + Send + 'static,
{
    fn new(
        start: impl Future<Output = anyhow::Result<T>> + Send + 'static,
        stop: fn(T) -> S,
    ) -> Self {
        Self {
            running: Some(tokio::spawn(start)),
            stop,
        }
    }

    /// What started, now the caller's to stop.
    async fn started(mut self) -> anyhow::Result<T> {
        let running = self.running.as_mut().expect("it is starting");
        let started = running.await;
        self.running = None;
        started.context("the start ended unexpectedly")?
    }
}

impl<T, S> Drop for Starting<T, S>
where
    T: Send + 'static,
    S: Future<Output = ()> + Send + 'static,
{
    fn drop(&mut self) {
        let Some(running) = self.running.take() else {
            return;
        };
        let stop = self.stop;
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if let Ok(Ok(started)) = running.await {
                    stop(started).await;
                }
            });
        }
    }
}

/// An executor that runs `provider`: the agent's, when it serves it, else one started for
/// the purpose (`true`: stop it when done). When this is dropped while one starts, that one is
/// stopped once it has started.
pub(super) async fn executor_for(
    s: &Shared,
    provider: Provider,
) -> Result<(Arc<dyn Executor>, Option<Arc<SdkExecutor>>), ApiError> {
    if let Some(executor) = &s.executor
        && executor.providers().contains(&provider)
    {
        return Ok((executor.clone(), None));
    }
    let start = SdkExecutor::start(ExecutorConfig {
        providers: vec![provider],
        bridge_script: crate::setup::resolve_bridge(
            crate::profile::env_setting_os("BRIDGE").map(std::path::PathBuf::from),
        ),
        profile: s.profile_now(),
    });
    let stop = |executor: Arc<SdkExecutor>| async move { executor.stop().await };
    let started = Starting::new(start, stop)
        .started()
        .await
        .map_err(|e| internal(format!("starting {provider}: {e:#}")))?;
    Ok((started.clone(), Some(started)))
}

pub(super) enum DraftFor<'a> {
    Page,
    Mcp(&'a str),
}

enum DraftSource {
    Model {
        description: String,
        template: Option<String>,
        needs: Vec<reuse::Need>,
        provider: Provider,
    },
    Template {
        template: String,
        blueprint: Value,
    },
}

/// The page gets an acknowledgement; the MCP tool still returns the finished draft.
/// Either may first get a reuse offer with no draft (#3046).
pub(super) async fn new_draft(
    s: &AppState,
    body: NewDraft,
    caller: DraftFor<'_>,
) -> Result<(StatusCode, Value), ApiError> {
    let profile = s.profile_now();
    let catalog = Catalog::of(&profile).map_err(internal)?;
    let template = body
        .template
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    if let Some(template) = template {
        templates::get(template).map_err(|e| bad_request(format!("{e:#}")))?;
    }
    let name = body
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .or(template)
        .ok_or_else(|| bad_request("name the agent"))?
        .to_owned();
    if let Some(problem) = name_problem(&name, &catalog) {
        return Err(if problem.code == "name_taken" {
            conflict(format!("{}: pick another name", problem.message))
        } else {
            bad_request(problem.message)
        });
    }
    let description = match body.description.as_deref().map(str::trim) {
        Some("") => {
            return Err(bad_request(
                "the description is empty: say what the agent should do",
            ));
        }
        Some(d) if d.chars().count() > draft::MAX_DESCRIPTION => {
            return Err(bad_request(format!(
                "the description is over {} characters: say it in fewer words",
                draft::MAX_DESCRIPTION
            )));
        }
        d => d,
    };
    if description.is_none() && template.is_none() {
        return Err(bad_request(
            "describe what the agent should do, or start from a template",
        ));
    }
    let needs = body
        .needs
        .iter()
        .map(|n| reuse::Need::parse(n))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| bad_request(format!("{e:#}")))?;
    if needs.len() > reuse::MAX_NEEDS {
        return Err(bad_request(format!(
            "a draft has at most {} needs",
            reuse::MAX_NEEDS
        )));
    }
    if !needs.is_empty() && description.is_none() {
        return Err(bad_request(
            "describe what the agent should do: what it must have goes to the model that \
             writes it from your description",
        ));
    }
    let store = FactoryStore::of(&profile);
    store
        .check_not_drafting(&name)
        .map_err(super::releases::refused)?;
    let goal = reuse::goal_of_draft(template, description, &needs);
    let id = || Ok(owner_id(s));
    if let Some(found) =
        reuse::before_draft(&store, id, goal.as_ref(), body.variant).map_err(internal)?
    {
        return Ok((StatusCode::OK, matches_json(&found)));
    }
    let source = match description {
        Some(description) => {
            let provider = match body.provider {
                Some(p) if catalog.providers.contains(&p) => p,
                Some(p) => {
                    return Err(conflict(format!(
                        "profile '{}' isn't signed in to {p}: {}",
                        profile.name,
                        profile.login_hint(p)
                    )));
                }
                None => *catalog.providers.first().ok_or_else(|| {
                    conflict(format!(
                        "profile '{}' isn't signed in to a provider whose model could write the draft: proofkin auth login copilot --profile {0}",
                        profile.name
                    ))
                })?,
            };
            DraftSource::Model {
                description: description.to_owned(),
                template: template.map(str::to_owned),
                needs,
                provider,
            }
        }
        None => {
            let template = template.ok_or_else(|| bad_request("choose a template"))?;
            DraftSource::Template {
                template: template.to_owned(),
                blueprint: templates::instantiate(template, &name, &catalog)
                    .map_err(|e| conflict(format!("{e:#}")))?,
            }
        }
    };
    if let DraftFor::Mcp(by) = caller {
        let (draft, what) = write_draft(s, &name, source, &catalog)
            .await
            .map_err(|e| internal(format!("{e:#}")))?;
        store
            .create_draft(&name, &draft, by, &what)
            .map_err(|e| conflict(format!("{e:#}")))?;
        if let Some(template) = template {
            templates::write_fixtures(template, &store.fixtures_dir(&name))
                .map_err(|e| internal(format!("writing its fixtures: {e:#}")))?;
        }
        let problems =
            runner::draft_problems(&store, &name, &draft.blueprint, &catalog.without(&name));
        s.send(json!({ "type": "factory" }));
        return Ok((StatusCode::CREATED, draft_json(&draft, &problems)));
    }

    let work = super::new_work(&s.agent, crate::agent::WorkKind::Task)?;
    store.begin_draft(&name).map_err(super::releases::refused)?;
    let answer = draft_status_json(&name, &DraftStatus::Drafting);
    draft_event(s, &name, &DraftStatus::Drafting);
    let s = s.clone();
    tokio::spawn(async move {
        let writing = write_draft(&s, &name, source, &catalog);
        let result = std::panic::AssertUnwindSafe(writing)
            .catch_unwind()
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("drafting stopped unexpectedly; try again")));
        let shared = s.clone();
        save_end(&s, format!("draft status for {name}"), move || {
            let _work = &work;
            store.finish_draft(&name, &owner(&shared), &result, |status| {
                draft_event(&shared, &name, status)
            })
        });
    });
    Ok((StatusCode::ACCEPTED, answer))
}

/// Saves how a job ended with `save`. After an error (its files are locked or can't be read
/// now) it goes on trying: until that is saved, the job counts as running and can't be asked
/// for again. A refusal ends it, as the job's draft or agent is gone.
fn save_end(
    s: &AppState,
    what: String,
    mut save: impl FnMut() -> anyhow::Result<()> + Send + 'static,
) {
    let Err(e) = save() else { return };
    let gone = |e: &anyhow::Error| crate::factory::refusal_kind(e).is_some();
    if gone(&e) {
        s.system("error", format!("Could not save {what}: {e:#}"));
        return;
    }
    s.system(
        "error",
        format!("Could not save {what}, trying again: {e:#}"),
    );
    tokio::spawn(async move {
        let mut wait = Duration::from_millis(500);
        loop {
            tokio::time::sleep(wait).await;
            match save() {
                Err(e) if !gone(&e) => wait = (wait * 2).min(Duration::from_secs(30)),
                _ => return,
            }
        }
    });
}

async fn start_model(
    s: &Shared,
    provider: Provider,
    deadline: tokio::time::Instant,
    timeout: &'static str,
) -> anyhow::Result<(Arc<dyn Executor>, Option<Arc<SdkExecutor>>)> {
    tokio::time::timeout_at(deadline, executor_for(s, provider))
        .await
        .context(timeout)?
        .map_err(|(_, Json(body))| {
            anyhow::anyhow!(
                "{}",
                body["error"].as_str().unwrap_or("the model couldn't start")
            )
        })
}

async fn stop_model(s: &Shared, name: &str, started: Option<Arc<SdkExecutor>>) {
    if let Some(started) = started
        && tokio::time::timeout(Duration::from_secs(30), started.stop())
            .await
            .is_err()
    {
        s.system(
            "warn",
            format!("The model for {name} didn't stop in 30 seconds"),
        );
    }
}

async fn write_draft(
    s: &Shared,
    name: &str,
    source: DraftSource,
    catalog: &Catalog,
) -> anyhow::Result<(Draft, String)> {
    match source {
        DraftSource::Model {
            description,
            template,
            needs,
            provider,
        } => {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(2 * 60 * 60);
            let timeout = "the draft took longer than 2 hours; try again";
            let (executor, started) = start_model(s, provider, deadline, timeout).await?;
            let request = draft::Request {
                name,
                description: &description,
                template: template.as_deref(),
                needs: &needs,
                provider,
            };
            let progress = |line: String| {
                s.send(json!({ "type": "factory", "draft": name, "progress": line }));
            };
            let written = tokio::time::timeout_at(
                deadline,
                draft::write(executor.as_ref(), &request, catalog, &progress),
            )
            .await;
            stop_model(s, name, started).await;
            let written = written.context(timeout)??;
            let model = written
                .draft
                .provenance
                .model
                .clone()
                .unwrap_or_else(|| "its default".into());
            let what = format!(
                "drafted by {provider}'s model ({model}) from a description{}",
                template
                    .map(|t| format!(" and template {t}"))
                    .unwrap_or_default()
            );
            Ok((written.draft, what))
        }
        DraftSource::Template {
            template,
            blueprint,
        } => {
            let draft = Draft {
                blueprint,
                provenance: Provenance {
                    source: "template".into(),
                    template: Some(template.clone()),
                    at: now(),
                    ..Provenance::default()
                },
                tries: 0,
            };
            Ok((draft, format!("drafted from template {template}")))
        }
    }
}

fn draft_status_json(name: &str, status: &DraftStatus) -> Value {
    let mut value = json!(status);
    value["name"] = json!(name);
    value
}

pub(super) fn draft_event(s: &Shared, name: &str, status: &DraftStatus) {
    let mut event = json!(status);
    event["type"] = json!("factory");
    event["agent"] = json!(name);
    event["draft"] = json!(name);
    s.send(event);
}

fn draft_of(store: &FactoryStore, name: &str) -> Result<Draft, ApiError> {
    store
        .draft(name)
        .ok()
        .flatten()
        .ok_or_else(|| not_found(format!("the factory has no draft '{name}'")))
}

pub(super) async fn get_draft(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let store = FactoryStore::of(&s.info.profile);
    if !crate::profile::name_ok(&name) {
        return Err(not_found(format!("the factory has no draft '{name}'")));
    }
    if let Some(status) = store.draft_status(&name).map_err(internal)? {
        return Ok(Json(draft_status_json(&name, &status)));
    }
    let draft = store
        .draft(&name)
        .map_err(internal)?
        .ok_or_else(|| not_found(format!("the factory has no draft '{name}'")))?;
    let problems = runner::draft_problems(&store, &name, &draft.blueprint, &catalog_of(&s, &name)?);
    let mut value = draft_json(&draft, &problems);
    value["name"] = json!(name);
    value["state"] = json!("ready");
    Ok(Json(value))
}

pub(super) async fn save_draft(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(blueprint): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let by = owner(&s);
    Ok(Json(put_draft(&s, &name, blueprint, &by)?))
}

/// Saves `blueprint` as draft `name`'s; `by` changed it. It is kept with its problems,
/// as long as it is a blueprint.
pub(super) fn put_draft(
    s: &Shared,
    name: &str,
    blueprint: Value,
    by: &str,
) -> Result<Value, ApiError> {
    let store = FactoryStore::of(&s.info.profile);
    let draft = draft_of(&store, name)?;
    if blueprint.get("name").and_then(Value::as_str) != Some(name) {
        return Err(bad_request(format!(
            "the blueprint's name must stay \"{name}\": for another name, start a new draft"
        )));
    }
    if let Err(p) = from_value(&blueprint) {
        let at = p.path.as_deref().filter(|x| !x.is_empty());
        return Err(bad_request(match at {
            Some(at) => format!("{at}: {}", p.message),
            None => p.message,
        }));
    }
    store
        .edit_draft(
            name,
            &Draft {
                blueprint: blueprint.clone(),
                ..draft
            },
            by,
            "edited",
        )
        .map_err(super::releases::refused)?;
    let problems = runner::draft_problems(&store, name, &blueprint, &catalog_of(s, name)?);
    s.send(json!({ "type": "factory" }));
    // No release yet to ask for more than (see crate::factory::capabilities::increases).
    Ok(check_result(&problems, Vec::new()))
}

/// `DELETE /api/factory/drafts/{name}`: deletes an agent with no release (a draft, or an
/// import that never became active) to the factory's trash, from which
/// `POST /api/factory/drafts/{name}/restore` ([`restore_draft`]) brings it back unchanged for
/// [`UNDO_MS`]. An agent with releases is refused (it is retired instead), as is one whose
/// evaluation runs. A failed draft with no agent is dismissed: there is nothing to undo.
pub(super) async fn delete_draft(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let by = owner(&s);
    if crate::profile::validate_name(&name).is_err() {
        return Err(not_found(format!("the factory has no agent '{name}'")));
    }
    let store = FactoryStore::of(&s.info.profile);
    if let Some(id) = evaluating(&s, &store, &name) {
        return Err(conflict(format!(
            "evaluation {id} of {name} runs: cancel it first, then delete {name}"
        )));
    }
    if store
        .dismiss_draft(&name)
        .map_err(super::releases::refused)?
    {
        s.send(json!({ "type": "factory" }));
        return Ok(Json(json!({
            "name": name, "by": by, "at": now(), "undo_ms": 0, "undo_until": null,
        })));
    }
    let trashed = store
        .trash(&name, &by, chrono::Utc::now())
        .map_err(super::releases::refused)?;
    s.system(
        "info",
        format!(
            "{by} deleted {name}: Undo brings it back for {} minutes",
            UNDO_MS / 60_000
        ),
    );
    s.send(json!({ "type": "factory", "agent": name, "deleted": true, "by": by }));
    Ok(Json(json!({
        "name": name,
        "by": trashed.by,
        "at": trashed.at,
        "undo_ms": UNDO_MS,
        "undo_until": trashed
            .until()
            .map(|u| u.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
    })))
}

/// `POST /api/factory/drafts/{name}/restore`: brings back agent `name`, deleted with
/// [`delete_draft`] less than [`UNDO_MS`] ago, as it was. Refused when the factory has an
/// agent of that name again.
pub(super) async fn restore_draft(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let by = owner(&s);
    if crate::profile::validate_name(&name).is_err() {
        return Err(not_found(format!("the factory has no agent '{name}'")));
    }
    let trashed = FactoryStore::of(&s.info.profile)
        .restore(&name, &by, chrono::Utc::now())
        .map_err(super::releases::refused)?;
    s.system("info", format!("{by} restored {name}"));
    s.send(json!({ "type": "factory", "agent": name, "restored": true, "by": by }));
    Ok(Json(json!({
        "name": name,
        "by": by,
        "deleted_by": trashed.by,
        "deleted_at": trashed.at,
    })))
}

/// The evaluation of agent `name` this agent runs, if any.
fn evaluating(s: &Shared, store: &FactoryStore, name: &str) -> Option<String> {
    let running: Vec<String> = s.evaluations.lock().unwrap().keys().cloned().collect();
    running.into_iter().find(|id| {
        store
            .evaluation(id)
            .ok()
            .flatten()
            .is_some_and(|e| e.agent == name)
    })
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct CheckBody {
    #[serde(default)]
    pub folders: Option<Vec<String>>,
}

pub(super) async fn check_draft(
    State(s): State<AppState>,
    Path(name): Path<String>,
    body: Option<Json<CheckBody>>,
) -> Result<Json<Value>, ApiError> {
    let folders = body.and_then(|Json(b)| b.folders);
    Ok(Json(checked(&s, &name, folders)?))
}

/// Draft `name`'s problems, with what it asks for resolved in `folders` (default: its
/// deploy folders): what each would give it, and errors for what none offers.
pub(super) fn checked(
    s: &Shared,
    name: &str,
    folders: Option<Vec<String>>,
) -> Result<Value, ApiError> {
    let store = FactoryStore::of(&s.info.profile);
    let draft = draft_of(&store, name)?;
    let catalog = catalog_of(s, name)?;
    let mut problems = runner::draft_problems(&store, name, &draft.blueprint, &catalog);
    let mut grants = Vec::new();
    if let Ok(bp) = from_value(&draft.blueprint) {
        let folders = folders.unwrap_or_else(|| bp.deploy.folders.clone());
        let resolution = capabilities::resolve(&bp, &folders, &catalog);
        for problem in resolution.problems {
            if !problems.contains(&problem) {
                problems.push(problem);
            }
        }
        problems.sort_by_key(|p| !p.error);
        grants = resolution
            .grants
            .iter()
            .map(|g| {
                json!({ "folder": g.folder, "access": g.access, "mcp": g.mcp, "checks": g.checks })
            })
            .collect();
    }
    let mut result = check_result(&problems, Vec::new());
    result["grants"] = json!(grants);
    Ok(result)
}

/// An evaluation in a line, for lists.
fn evaluation_brief(e: &Evaluation, running: bool) -> Value {
    let e = e.for_display();
    json!({
        "id": e.id,
        "build": e.build,
        "repetitions": e.repetitions,
        "state": e.state,
        "running": running && e.state == EvalState::Running,
        "started": e.started,
        "finished": e.finished,
        "done": e.done(),
        "total": e.runs.len(),
        "gate": e.gate,
        // Each model's own gate, its reasons not prefixed with the model.
        "gates": e.results.iter().map(|r| json!({
            "candidate": r.candidate,
            "passed": r.gate.passed,
            "reasons": r.gate.reasons,
        })).collect::<Vec<_>>(),
        "recommended": e.recommended,
        "by": e.by,
        // Why it stopped before it ended (cancelled, or its runner stopped).
        "error": e.error,
        // A deployment's canary: its smoke cases only, never a release's evaluation.
        "canary": e.canary,
    })
}

/// How many observations an agent's page shows, newest first.
const SHOWN_OBSERVATIONS: usize = 50;

/// An agent's failure monitoring for the page: whether it is on, the estimate its owner
/// accepted, and its newest observations.
pub(super) fn monitoring_view(m: &observe::Monitoring) -> Value {
    json!({
        "enabled": m.enabled,
        "since": m.since,
        "by": m.by,
        "accepted": m.accepted,
        "total": m.observations.len(),
        "observations": m.observations.iter().take(SHOWN_OBSERVATIONS).collect::<Vec<_>>(),
    })
}

/// An agent as the contract lists it, with its draft's problems and its latest
/// evaluations.
fn agent_json(
    store: &FactoryStore,
    s: &Shared,
    catalogs: &mut Catalogs,
    name: &str,
    all: bool,
) -> Result<Value, ApiError> {
    if let Some(status) = store.draft_status(name).map_err(internal)? {
        let mut row = draft_status_json(name, &status);
        row["title"] = json!("");
        row["has_draft"] = json!(false);
        row["versions"] = json!([]);
        row["deployments"] = json!([]);
        return Ok(row);
    }
    let draft = store.draft(name).map_err(internal)?;
    let state = store.state(name).map_err(internal)?;
    if draft.is_none() && state.is_none() {
        return Err(not_found(format!("the factory has no agent '{name}'")));
    }
    let title = draft
        .as_ref()
        .and_then(|d| d.blueprint.get("title"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let problems = match &draft {
        Some(d) => runner::draft_problems(store, name, &d.blueprint, &catalogs.without(name)?),
        None => Vec::new(),
    };
    let running = store.evaluation_running();
    let evaluations = store.evaluations(name).map_err(internal)?;
    let shown = if all { evaluations.len() } else { 1 };
    let lifecycle = state.as_ref().map_or(Lifecycle::Draft, |st| st.state);
    let improvement = state.as_ref().and_then(|st| st.improvement.as_ref());
    let activity = if state.as_ref().is_some_and(|st| st.web_evaluation.is_some()) {
        Some("evaluating")
    } else if matches!(improvement, Some(ImprovementStatus::Improving)) {
        Some("improving")
    } else {
        None
    };
    let releases: Vec<Value> = if all {
        crate::factory::release::releases(store, name)
            .map_err(internal)?
            .iter()
            .map(|(version, found)| match found {
                Ok(r) => super::releases::release_view(store, r),
                Err(e) => {
                    Ok(json!({ "version": version, "state": "broken", "error": format!("{e:#}") }))
                }
            })
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    let waiting = state
        .as_ref()
        .map(|st| {
            st.versions
                .iter()
                .filter(|v| crate::factory::release::is_waiting(store, name, v))
                .count()
        })
        .unwrap_or(0);
    let monitoring = observe::monitoring(store, name).map_err(internal)?;
    let watch_status = observe::status(state.as_ref(), &monitoring);
    Ok(json!({
        "name": name,
        "title": title,
        // An import never has one: its blueprint is its publisher's.
        "has_draft": draft.is_some(),
        "state": lifecycle,
        "activity": activity,
        "improvement": improvement,
        "active_version": state.as_ref().and_then(|st| st.active_version.clone()),
        "versions": state.as_ref().map(|st| st.versions.clone()).unwrap_or_default(),
        "replacement": state.as_ref().and_then(|st| st.replacement.clone()),
        "purge_after": state.as_ref().and_then(|st| st.purge_after.clone()),
        "deployments": state.as_ref().map(|st| st.deployments.iter().map(|d| super::releases::deployment_view(s, d)).collect::<Vec<_>>()).unwrap_or_default(),
        "waiting": waiting,
        "errors": problems.iter().filter(|p| p.error).count(),
        "warnings": problems.iter().filter(|p| !p.error).count(),
        "builds": store.builds(name).map_err(internal)?,
        "evaluations": evaluations.iter().filter(|e| all || e.canary.is_none()).take(shown).map(|e| evaluation_brief(e, running)).collect::<Vec<_>>(),
        "releases": releases,
        "proposals": if all {
            improve::proposals(store, name)
                .map_err(internal)?
                .iter()
                .take(10)
                .map(|p| proposal_view(store, name, p))
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        },
        "publication": state.as_ref().and_then(|st| st.publication.as_ref()).map(|_| {
            crate::factory::catalog::publication(store, &s.agent.trusted(), name).ok()
        }),
        "imported": state.as_ref().and_then(|st| st.imported.as_ref()).map(|o| json!({
            "publisher": o.publisher,
            "publisher_id": o.publisher_id,
            "versions": o.versions.iter().map(|v| json!({
                "version": v.version,
                "state": crate::factory::catalog::import_state(store, name, &v.version),
                "accepted_report": v.accepted_report,
                "at": v.at,
            })).collect::<Vec<_>>(),
        })),
        "watch": match state.as_ref().and_then(|st| st.watch.as_ref()) {
            Some(w) if all => super::releases::watch_view(&s.info.profile, name, w),
            Some(w) => json!({ "when": w.when, "fail_after": w.fail_after, "enabled": w.enabled, "incident_open": w.incident.is_some(), "last": w.last }),
            None => Value::Null,
        },
        // Whether its real failures are watched (failure monitoring, its drift watch), and
        // what was observed of them: references and drafted regression cases, never text.
        "watch_status": watch_status,
        "monitoring": if all { monitoring_view(&monitoring) } else { Value::Null },
        "history": if all {
            state.as_ref().map(|st| st.history.iter().rev().take(30).cloned().collect::<Vec<_>>()).unwrap_or_default()
        } else {
            Vec::new()
        },
    }))
}

pub(super) async fn list_agents(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    Ok(Json(agents(&s)?))
}

/// The factory's agents, each as [`agent_json`] says with its latest evaluation.
pub(super) fn agents(s: &Shared) -> Result<Value, ApiError> {
    let store = FactoryStore::of(&s.info.profile);
    // Retired agents whose retention passed lose their releases and reports now.
    let _ = crate::factory::lifecycle::purge_due(&store, chrono::Utc::now());
    let mut catalogs = Catalogs::new(s);
    // Jobs first: a draft that finishes between reads must still appear, just once.
    let mut names = store.draft_jobs().map_err(internal)?;
    names.extend(store.names().map_err(internal)?);
    names.sort();
    names.dedup();
    let agents = names
        .iter()
        .map(|name| agent_json(&store, s, &mut catalogs, name, false))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "agents": agents }))
}

pub(super) async fn get_agent(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let store = FactoryStore::of(&s.info.profile);
    if crate::profile::validate_name(&name).is_err() {
        return Err(not_found(format!("the factory has no agent '{name}'")));
    }
    let mut catalogs = Catalogs::new(&s);
    let mut agent = agent_json(&store, &s, &mut catalogs, &name, true)?;
    // The models it would be evaluated on now, and those left out; what its blueprint may
    // name, for the form that configures it.
    if let Some(draft) = store.draft(&name).map_err(internal)?
        && let Ok(bp) = from_value(&draft.blueprint)
    {
        let offers = eval_peer(&s).map(|p| p.offers);
        let catalog = catalogs.without(&name)?;
        let routes = crate::factory::routing::candidates(&bp, &catalog, offers.as_ref(), true);
        agent["candidates"] = json!(routes.candidates);
        agent["left_out"] = routes
            .left_out
            .iter()
            .map(|l| json!({ "candidate": l.route, "why": l.why }))
            .collect();
        agent["choices"] = choices(&catalog, &s.info.profile);
    }
    // An import has no draft: its blueprint is its bundle's, and it is evaluated here on the
    // models of this profile's accounts (again, when it was released on its publisher's report).
    if let Ok(Some((version, build))) = crate::factory::catalog::to_evaluate(&store, &name)
        && let Ok(bp) = runner::blueprint_of(&build)
    {
        let offers = eval_peer(&s).map(|p| p.offers);
        let catalog = catalogs.without(&name)?;
        let routes = crate::factory::routing::candidates(&bp, &catalog, offers.as_ref(), true);
        agent["candidates"] = json!(routes.candidates);
        agent["left_out"] = routes
            .left_out
            .iter()
            .map(|l| json!({ "candidate": l.route, "why": l.why }))
            .collect();
        agent["imported_version"] = json!(version);
        agent["blueprint"] = serde_json::to_value(&bp).map_err(internal)?;
    } else if store.draft(&name).map_err(internal)?.is_none()
        && let Some(version) = agent["active_version"].as_str().map(str::to_owned)
        && let Ok(bp) = crate::factory::release::blueprint_of(&store, &name, &version)
    {
        // A released agent whose draft went (an import made active): its release's.
        agent["blueprint"] = serde_json::to_value(&bp).map_err(internal)?;
    }
    Ok(Json(agent))
}

/// What a blueprint may name here, for the form that configures it: skills, knowledge
/// topics, the shared folders it could be deployed to with their checks and the MCP servers
/// they offer now, providers signed in, Work IQ, and the allowlist's names who may sign off
/// its releases (teammates: not `owner`'s own digital workers).
fn choices(c: &Catalog, owner: &crate::profile::Profile) -> Value {
    let workers: std::collections::BTreeSet<String> = crate::workers::workers_of(owner)
        .unwrap_or_default()
        .into_iter()
        .map(|w| w.name)
        .collect();
    let folders: Vec<Value> = c
        .folders
        .iter()
        .filter(|(name, _)| name.as_str() != crate::shares::DATA_SHARE)
        .map(|(name, f)| {
            json!({
                "name": name,
                "access": f.access,
                "checks": f.checks,
                "mcp": f.mcp.iter().filter(|(_, o)| o.live()).map(|(server, o)| json!({ "server": server, "tools": o.tools })).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({
        "skills": c.skills.iter().map(|(name, about)| json!({ "name": name, "description": about })).collect::<Vec<_>>(),
        "topics": c.topics,
        "folders": folders,
        "providers": c.providers,
        "workiq": c.workiq,
        "peers": c.peers.iter().filter(|p| !workers.contains(*p)).collect::<Vec<_>>(),
    })
}

/// The evaluation worker, as connected now.
fn eval_peer(s: &Shared) -> Option<crate::agent::PeerInfo> {
    let name = runner::worker_name(&s.info.profile.name);
    s.agent.peers().into_iter().find(|p| p.name == name)
}

/// What starting an evaluation asks for.
#[derive(Debug, Default, Deserialize)]
pub(super) struct EvaluationBody {
    #[serde(default)]
    pub candidates: Vec<Route>,
    #[serde(default)]
    pub repetitions: Option<u32>,
    #[serde(default)]
    pub peer: Option<String>,
    pub confirm: bool,
}

pub(super) async fn start_evaluation(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<EvaluationBody>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let by = owner(&s);
    let (code, value) = evaluate(&s, &name, body, &by, false)?;
    Ok((code, Json(value)))
}

/// Evaluates draft `name` as `body` asks: its estimate (`confirm` false), or the evaluation
/// started (`confirm`) on the owner's evaluation worker; `by` started it.
pub(super) fn evaluate(
    s: &Arc<Shared>,
    name: &str,
    body: EvaluationBody,
    by: &str,
    after_improvement: bool,
) -> Result<(StatusCode, Value), ApiError> {
    let profile = s.profile_now();
    let store = FactoryStore::of(&profile);
    let known = crate::profile::validate_name(name).is_ok()
        && (store.draft(name).ok().flatten().is_some()
            || crate::factory::catalog::to_evaluate(&store, name)
                .ok()
                .flatten()
                .is_some());
    if !known {
        return Err(not_found(format!("the factory has no draft '{name}'")));
    }
    if body.confirm
        && !after_improvement
        && let Some(st) = store.state(name).map_err(internal)?
    {
        st.check_idle().map_err(super::releases::refused)?;
    }
    let worker_name = runner::worker_name(&profile.name);
    if let Some(peer) = body.peer.as_deref().filter(|p| *p != worker_name) {
        return Err(bad_request(format!(
            "evaluations run on your evaluation worker {worker_name}, not on {peer}: other peers aren't supported yet"
        )));
    }
    let peer = eval_peer(s);
    let mut planned = runner::plan(
        &profile,
        name,
        &body.candidates,
        body.repetitions,
        peer.as_ref().map(|p| &p.offers),
    )
    .map_err(|refused| {
        if refused.conflict {
            conflict(refused.message)
        } else {
            bad_request(refused.message)
        }
    })?;
    // A stopped CLI evaluation resumes its original journal. Don't confirm a
    // different number of runs from the one the owner chose and estimated.
    let lock = body
        .confirm
        .then(|| store.lock_evaluation())
        .transpose()
        .map_err(|e| conflict(format!("{e:#}")))?;
    let resumable = runner::unfinished(&store, name, &planned.build.hash).map_err(internal)?;
    if let Some(e) = &resumable {
        if e.repetitions != planned.repetitions {
            return Err(conflict(format!(
                "Evaluation {} stopped before it ended. Set Runs per case to {} to resume it.",
                e.id, e.repetitions
            )));
        }
        planned.candidates.clone_from(&e.candidates);
    }
    let slots = peer
        .as_ref()
        .and_then(|p| p.load)
        .map(|l| l.slots as usize)
        .filter(|n| *n > 0)
        .unwrap_or(MAX_CONCURRENT_TASKS);
    let estimate = runner::estimate(
        &planned.blueprint,
        planned.candidates.len(),
        planned.repetitions,
        slots,
    );
    if !body.confirm {
        let mut value = json!(estimate);
        if let Some(why) = Thresholds::of(&planned.blueprint).smoke_check(planned.repetitions) {
            value["smoke_check"] = json!(why);
        }
        value["build"] = json!(planned.build.hash);
        value["candidate_routes"] = json!(planned.candidates);
        value["left_out"] = planned
            .left_out
            .iter()
            .map(|l| json!({ "candidate": l.route, "why": l.why }))
            .collect();
        value["worker"] = json!(worker_name);
        return Ok((StatusCode::OK, value));
    }
    let supervisor = s.info.workers.clone().ok_or_else(|| {
        conflict("this agent can't run your evaluation worker (a digital worker can't own workers)")
    })?;
    let work = super::new_work(&s.agent, crate::agent::WorkKind::Task)?;
    let mut providers: Vec<Provider> = planned.candidates.iter().map(|c| c.provider).collect();
    providers.sort();
    providers.dedup();
    let worker = runner::eval_worker(&profile, s.agent.addr(), &s.agent.trusted(), &providers)
        .map_err(|e| conflict(format!("{e:#}")))?;
    if let Some(entry) = &worker.entry {
        s.allow_saved_peer(entry.clone())?;
        s.broadcast_peers();
    }
    let folders = profile.shares().map_err(internal)?;
    let evaluation = match resumable {
        Some(e) => e,
        None => runner::journal(
            &store,
            &Request {
                blueprint: &planned.blueprint,
                build: &planned.build,
                candidates: planned.candidates,
                repetitions: planned.repetitions,
                by: by.to_owned(),
                worker: worker.profile.name.clone(),
                worker_id: worker.id,
                folders: &folders,
            },
        )
        .map_err(|e| bad_request(format!("{e:#}")))?,
    };
    let key = profile.identity().map_err(internal)?;
    let id = evaluation.id.clone();
    let shown = view(&evaluation, true);
    // Register before a fast worker can finish, or a client can cancel the journal.
    let mut running = s.evaluations.lock().unwrap();
    store
        .begin_web_evaluation(&evaluation, after_improvement)
        .map_err(super::releases::refused)?;
    evaluation_event(s, &evaluation);
    s.system("info", format!("Evaluating {name} ({id})"));
    let shared = s.clone();
    let (stop, mut cancelled) = tokio::sync::mpsc::channel::<String>(1);
    tokio::spawn(async move {
        let _work = work;
        let _lock = lock;
        let s = shared;
        let catalog = Catalog::of(&s.profile_now()).ok();
        let judges = match (&s.executor, &catalog) {
            (Some(executor), Some(catalog)) => Judges::of(
                executor.clone(),
                catalog,
                eval_peer(&s).map(|p| p.offers).as_ref(),
            ),
            _ => Judges::default(),
        };
        let runner = Runner {
            agent: s.agent.clone(),
            key: key.clone(),
            signer: s.info.profile.name.clone(),
            worker: worker.id,
            store: store.clone(),
            judges,
            ready_wait: runner::READY_WAIT,
        };
        let id = evaluation.id.clone();
        // What is told of it if its report can't be saved.
        let mut unsaved = evaluation.clone();
        let run = async {
            let setup = runner::resume(&store, evaluation, &planned.blueprint, &folders)?;
            runner::install(&worker.profile, &setup.share)?;
            runner::start_worker(&supervisor, &s.agent, &worker).await?;
            let on_change = |e: &Evaluation| {
                if e.state == EvalState::Running {
                    evaluation_event(&s, e);
                }
            };
            runner.run(setup.evaluation, &setup.share, on_change).await
        };
        // The boss owns cancellation too: drop all delegations before signing the partial
        // report, and hold the evaluation lock through cleanup even if DELETE disconnects.
        let outcome = tokio::select! {
            biased;
            Some(by) = cancelled.recv() => {
                runner::cancel(&store, &id, &format!("{by} cancelled it"), &profile.name, &key)
            }
            result = std::panic::AssertUnwindSafe(run).catch_unwind() => {
                result.unwrap_or_else(|_| Err(anyhow::anyhow!("evaluation stopped unexpectedly; try again")))
            }
        };
        if let Err(e) = runner::clean(&store, Some(&worker.profile)) {
            s.system("warn", format!("Could not clean up evaluation {id}: {e:#}"));
        }
        if let Err(why) = supervisor.stop(&worker.profile.name).await {
            s.system("warn", format!("{why:#}"));
        }
        let ended = match outcome {
            Ok(evaluation) => evaluation,
            Err(e) => match runner::fail(
                &store,
                &id,
                &format!("it stopped: {e:#}"),
                &s.info.profile.name,
                &key,
            ) {
                Ok(evaluation) => evaluation,
                Err(error) => {
                    s.system(
                        "error",
                        format!("Could not save evaluation {id}: {error:#}"),
                    );
                    s.evaluations.lock().unwrap().remove(&id);
                    unsaved.state = EvalState::Failed;
                    unsaved.error = Some(
                        crate::redact::redact(&format!(
                            "it stopped: {e:#}; its report couldn't be saved: {error:#}"
                        ))
                        .0,
                    );
                    finish_evaluation(&s, &store, unsaved);
                    return;
                }
            },
        };
        // An import that passed here becomes active (once its owner signs off what it asks for).
        match crate::factory::catalog::after_evaluation(&store, &s.info.profile.name, &key, &ended)
        {
            Ok(Some(r)) => s.system(
                "info",
                format!(
                    "Imported {} {} passed here: {}",
                    r.manifest.agent,
                    r.manifest.version,
                    if r.state == crate::factory::release::ReleaseState::Released {
                        "it is active".to_owned()
                    } else {
                        "it waits for your sign-off of what it asks for".to_owned()
                    }
                ),
            ),
            Ok(None) => {}
            Err(e) => s.system("error", format!("{} wasn't activated: {e:#}", ended.agent)),
        }
        s.system(
            if ended.gate.passed { "info" } else { "warn" },
            format!(
                "Evaluation of {} {}{}",
                ended.agent,
                ended.state,
                ended
                    .recommended
                    .as_ref()
                    .map(|r| format!(": it recommends {r}"))
                    .or_else(|| ended.gate.reasons.first().map(|r| format!(": {r}")))
                    .unwrap_or_default()
            ),
        );
        s.evaluations.lock().unwrap().remove(&id);
        finish_evaluation(&s, &store, ended);
    });
    running.insert(id, stop);
    Ok((StatusCode::ACCEPTED, shown))
}

/// Clears the marker of evaluation `e`, which ended, and tells the open pages.
fn finish_evaluation(s: &AppState, store: &FactoryStore, e: Evaluation) {
    let (shared, store) = (s.clone(), store.clone());
    save_end(s, format!("the end of {}", e.id), move || {
        let cleared = store.web_work(
            &e.agent,
            |st| {
                st.evaluation_ended(&e.id);
                Ok(())
            },
            || evaluation_event(&shared, &e),
        );
        match cleared {
            // No agent, no marker.
            Err(error)
                if crate::factory::refusal_kind(&error)
                    == Some(crate::factory::RefusalKind::NotFound) =>
            {
                evaluation_event(&shared, &e);
                Ok(())
            }
            cleared => cleared,
        }
    });
}

fn evaluation_status(value: &mut Value, e: &Evaluation) {
    if e.state == EvalState::Running {
        value["state"] = json!("evaluating");
    } else if e.state == EvalState::Failed {
        let reason = e.error.as_ref().or_else(|| e.gate.reasons.first());
        value["reason"] = json!(reason.map(|r| e.seeds.redact(r)));
    }
}

pub(super) fn evaluation_event(s: &Shared, e: &Evaluation) {
    let e = e.for_display();
    let mut event = json!({
        "type": "factory", "agent": e.agent, "evaluation": e.id, "state": e.state,
        "done": e.done(), "total": e.runs.len(), "repetitions": e.repetitions,
    });
    evaluation_status(&mut event, &e);
    s.send(event);
}

/// An evaluation for the page: its record without what doesn't belong there (the canary,
/// its runs' tasks and evidence, passing runs' outputs: `proofkin factory report ID --json`
/// has the signed record), with its progress and, once ended, whether it verifies.
pub(super) fn view(e: &Evaluation, running: bool) -> Value {
    let shown = e.for_display();
    let mut value = serde_json::to_value(&*shown).unwrap_or(Value::Null);
    if let Some(object) = value.as_object_mut() {
        object.remove("seeds");
        object.remove("signature");
    }
    if let Some(runs) = value["runs"].as_array_mut() {
        for run in runs {
            let passed = run["passed"].as_bool().unwrap_or(false);
            if let Some(run) = run.as_object_mut() {
                run.remove("sent");
                run.remove("evidence");
                if passed {
                    run.remove("output");
                }
            }
        }
    }
    value["done"] = json!(e.done());
    value["total"] = json!(e.runs.len());
    value["running"] = json!(running && e.state == EvalState::Running);
    value["name"] = json!(e.agent);
    if running || e.state != EvalState::Running {
        evaluation_status(&mut value, &shown);
    }
    if e.state != EvalState::Running {
        value["verified"] = json!(e.verify().is_ok());
    }
    let text = e.seeds.redact(&value.to_string());
    serde_json::from_str(&text).unwrap_or(value)
}

pub(super) async fn get_evaluation(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(evaluation(&s, &id)?))
}

/// Evaluation `id`, for the page (see [`view`]).
pub(super) fn evaluation(s: &Shared, id: &str) -> Result<Value, ApiError> {
    let store = FactoryStore::of(&s.info.profile);
    let e = store
        .evaluation(id)
        .ok()
        .flatten()
        .ok_or_else(|| not_found(format!("there is no evaluation {id}")))?;
    let running = s.evaluations.lock().unwrap().contains_key(id);
    Ok(view(&e, running))
}

pub(super) async fn cancel_evaluation(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let by = owner(&s);
    Ok(Json(cancel(&s, &id, &by).await?))
}

/// Cancels evaluation `id` (`by` cancelled it): its runs still out stop on the worker, and
/// its report says what ran. One that stopped when its agent did ends here too.
pub(super) async fn cancel(s: &AppState, id: &str, by: &str) -> Result<Value, ApiError> {
    let profile = s.profile_now();
    let store = FactoryStore::of(&profile);
    let e = store
        .evaluation(id)
        .ok()
        .flatten()
        .ok_or_else(|| not_found(format!("there is no evaluation {id}")))?;
    if e.state != EvalState::Running {
        return Err(conflict(format!(
            "evaluation {id} ended already ({})",
            e.state
        )));
    }
    let stop = s.evaluations.lock().unwrap().get(id).cloned();
    if let Some(stop) = stop {
        stop.try_send(by.to_owned())
            .map_err(|_| conflict(format!("evaluation {id} is already stopping")))?;
        stop.closed().await;
        let result = evaluation(s, id)?;
        if result["state"] == "running" {
            return Err(internal(format!("could not cancel evaluation {id}")));
        }
        return Ok(result);
    }
    let key = profile.identity().map_err(internal)?;
    let ended = runner::cancel(
        &store,
        id,
        &format!("{by} cancelled it"),
        &profile.name,
        &key,
    )
    .map_err(internal)?;
    let worker = crate::workers::worker_of(&profile, &e.worker).ok();
    if !store.evaluation_running() {
        let _ = runner::clean(&store, worker.as_ref());
    }
    // A canary's worker is a deployment: it keeps running (its canary waits again).
    if let (Some(supervisor), Some(worker), None) = (&s.info.workers, &worker, &e.canary)
        && let Err(why) = supervisor.stop(&worker.name).await
    {
        s.system("warn", format!("{why:#}"));
    }
    s.system("info", format!("Cancelled evaluation {id}"));
    let shown = view(&ended, false);
    finish_evaluation(s, &store, ended);
    Ok(shown)
}

/// What an improvement asks for, as the contract has it (and the provider whose model writes
/// it, and whether it is evaluated next, as the page asks).
#[derive(Debug, Deserialize)]
pub(super) struct ImprovementBody {
    #[serde(default)]
    pub cases: Vec<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub provider: Option<Provider>,
    #[serde(default = "yes")]
    pub evaluate: bool,
    /// Observations of the agent's real failures to improve on (see
    /// [`crate::factory::observe`]): the cases their regression drafts come from join `cases`.
    #[serde(default)]
    pub observations: Vec<String>,
}

fn yes() -> bool {
    true
}

/// A factory refusal as the improvements contract answers it: 404 for an unknown agent, 409
/// for anything else it can't do.
fn improvement_refused(e: anyhow::Error) -> ApiError {
    match crate::factory::refusal_kind(&e) {
        Some(crate::factory::RefusalKind::NotFound) => not_found(format!("{e:#}")),
        Some(_) => conflict(format!("{e:#}")),
        None => internal(format!("{e:#}")),
    }
}

/// A proposal for the page: without the draft it replaced (or its fingerprint), with its
/// evaluation's state and its comparison with the active release's evaluation.
pub(super) fn proposal_view(store: &FactoryStore, name: &str, p: &improve::Proposal) -> Value {
    let mut value = json!(p);
    if let Some(object) = value.as_object_mut() {
        object.remove("previous_draft");
        object.remove("draft_sha256");
        object.insert(
            "evaluation".into(),
            improve::evaluation_of(store, name, p)
                .map(|e| evaluation_brief(&e, store.evaluation_running()))
                .unwrap_or(Value::Null),
        );
        object.insert("comparison".into(), json!(improve::compare(store, name, p)));
    }
    value
}

/// What declining a proposal says, as the contract has it.
#[derive(Debug, Deserialize)]
pub(super) struct DeclineBody {
    #[serde(default)]
    pub note: Option<String>,
}

/// The owner declines a proposal: its draft goes back to what it replaced, and what runs
/// stays as it was.
pub(super) async fn decline_proposal(
    State(s): State<AppState>,
    Path((name, id)): Path<(String, String)>,
    Json(body): Json<DeclineBody>,
) -> Result<Json<Value>, ApiError> {
    let by = owner(&s);
    let store = FactoryStore::of(&s.profile_now());
    let declined =
        improve::decline(&store, &name, &id, &by, body.note.as_deref()).map_err(|e| {
            match crate::factory::refusal_kind(&e) {
                Some(crate::factory::RefusalKind::NotFound) => not_found(format!("{e:#}")),
                Some(crate::factory::RefusalKind::Invalid) => bad_request(format!("{e:#}")),
                Some(_) => conflict(format!("{e:#}")),
                None => internal(format!("{e:#}")),
            }
        })?;
    s.system(
        "info",
        format!(
            "Improvement {id} of {name} declined: {}; what runs stays as it was",
            if declined.declined.as_ref().is_some_and(|d| d.restored) {
                "its draft went back to the one it replaced"
            } else {
                "the draft, changed since, stays"
            }
        ),
    );
    s.send(json!({ "type": "factory", "agent": name }));
    Ok(Json(proposal_view(&store, &name, &declined)))
}

pub(super) fn improvement_event(s: &Shared, name: &str, status: &ImprovementStatus) {
    let mut event = json!(status);
    event["type"] = json!("factory");
    event["agent"] = json!(name);
    event["improvement"] = json!(name);
    s.send(event);
}

pub(super) async fn get_improvement(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let store = FactoryStore::of(&s.info.profile);
    let missing = || not_found(format!("the factory has no agent '{name}'"));
    if !crate::profile::name_ok(&name) {
        return Err(missing());
    }
    let agent = store.state(&name).map_err(internal)?.ok_or_else(missing)?;
    let Some(status) = agent.improvement else {
        return Ok(Json(json!({ "name": name, "state": "idle" })));
    };
    let mut value = json!(status);
    value["name"] = json!(name);
    if let ImprovementStatus::Ready { proposal_id, .. } = status {
        let proposal =
            improve::proposal(&store, &name, &proposal_id).map_err(improvement_refused)?;
        value["proposal"] = proposal_view(&store, &name, &proposal);
    }
    Ok(Json(value))
}

pub(super) async fn propose_improvement(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<ImprovementBody>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let profile = s.profile_now();
    let store = FactoryStore::of(&profile);
    let material = improve::material(
        &profile,
        &name,
        &body.cases,
        body.note.as_deref(),
        &body.observations,
    )
    .map_err(improvement_refused)?;
    let catalog = Catalog::of(&profile).map_err(internal)?.without(&name);
    let provider = match body.provider {
        Some(p) if catalog.providers.contains(&p) => p,
        Some(p) => {
            return Err(conflict(format!(
                "profile '{}' isn't signed in to {p}: {}",
                profile.name,
                profile.login_hint(p)
            )));
        }
        None => *catalog.providers.first().ok_or_else(|| {
            conflict(format!(
                "profile '{}' isn't signed in to a provider whose model could write the proposal: proofkin auth login copilot --profile {0}",
                profile.name
            ))
        })?,
    };
    let work = super::new_work(&s.agent, crate::agent::WorkKind::Task)?;
    improve::reserve(&store, &material, || {
        improvement_event(&s, &name, &ImprovementStatus::Improving)
    })
    .map_err(improvement_refused)?;
    let answer = json!({ "name": name, "state": "improving" });
    tokio::spawn(async move {
        let writing = write_improvement(&s, &store, &material, &catalog, provider, body);
        let status = std::panic::AssertUnwindSafe(writing)
            .catch_unwind()
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("improving stopped unexpectedly; try again")))
            .unwrap_or_else(|e| ImprovementStatus::Failed {
                reason: crate::redact::redact(&format!("{e:#}")).0,
            });
        let shared = s.clone();
        save_end(&s, format!("improvement status for {name}"), move || {
            let _work = &work;
            store.web_work(
                &name,
                |st| {
                    st.improvement = Some(status.clone());
                    Ok(())
                },
                || improvement_event(&shared, &name, &status),
            )
        });
    });
    Ok((StatusCode::ACCEPTED, Json(answer)))
}

async fn write_improvement(
    s: &AppState,
    store: &FactoryStore,
    material: &improve::Material,
    catalog: &Catalog,
    provider: Provider,
    body: ImprovementBody,
) -> anyhow::Result<ImprovementStatus> {
    let name = &material.name;
    let by = owner(s);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2 * 60 * 60);
    let timeout = "the improvement took longer than 2 hours; try again";
    let (executor, started) = start_model(s, provider, deadline, timeout).await?;
    let progress = |line: String| {
        s.send(json!({ "type": "factory", "agent": name, "improvement": name, "progress": line }));
    };
    let proposed = tokio::time::timeout_at(
        deadline,
        improve::propose(
            executor.as_ref(),
            store,
            material,
            catalog,
            provider,
            &progress,
        ),
    )
    .await;
    stop_model(s, name, started).await;
    let proposed = proposed.context(timeout)??;
    let proposal =
        improve::keep_reserved(store, material, &proposed, &by, &s.info.profile.skills())?;
    observe::mark_proposed(store, name, &body.observations, &proposal.id)?;
    s.system(
        "info",
        format!(
            "Improvement {} of {name}: a new draft version of {} ({} change{}); what runs stays until you release it",
            proposal.id,
            material.basis_of,
            proposal.diff.len(),
            if proposal.diff.len() == 1 { "" } else { "s" }
        ),
    );
    let mut evaluation_id = None;
    let mut evaluation_error = None;
    // It is evaluated next, on the model its active release runs on.
    if body.evaluate && !crate::factory::blueprint::has_errors(&proposed.problems) {
        let candidates: Vec<Route> = improve::candidate_of(store, name)
            .and_then(|c| runner::parse_candidate(&c).ok())
            .into_iter()
            .collect();
        let asked = EvaluationBody {
            candidates,
            repetitions: None,
            peer: None,
            confirm: true,
        };
        match evaluate(s, name, asked, &by, true) {
            Ok((_, evaluation)) => evaluation_id = evaluation["id"].as_str().map(str::to_owned),
            Err((_, Json(why))) => {
                evaluation_error = why["error"].as_str().map(|r| crate::redact::redact(r).0);
            }
        }
    }
    Ok(ImprovementStatus::Ready {
        proposal_id: proposal.id,
        evaluation_id,
        evaluation_error,
    })
}

#[cfg(test)]
mod tests {
    use tokio::sync::oneshot;

    use super::*;

    /// #4403: a start given up on halfway goes on to its end, and what it started is then
    /// stopped. One waited for is the caller's, and isn't stopped.
    #[tokio::test]
    async fn an_executor_given_up_on_while_it_starts_is_stopped_once_it_started() {
        // What starts says so on this channel when it is stopped.
        let stop = |stopped: oneshot::Sender<()>| async move { stopped.send(()).unwrap() };

        let (go, ready) = oneshot::channel::<()>();
        let (stops, stopped) = oneshot::channel();
        let start = async move {
            ready.await?;
            Ok(stops)
        };
        let waiting = Starting::new(start, stop).started();
        let gave_up = tokio::time::timeout(Duration::from_millis(20), waiting).await;
        assert!(gave_up.is_err(), "it is still starting");
        go.send(()).expect("it goes on starting");
        tokio::time::timeout(Duration::from_secs(60), stopped)
            .await
            .expect("it is stopped")
            .expect("it is stopped, not just dropped");

        let (stops, mut stopped) = oneshot::channel();
        let started = Starting::new(async move { Ok(stops) }, stop).started();
        let _started = started.await.unwrap();
        tokio::task::yield_now().await;
        assert_eq!(stopped.try_recv(), Err(oneshot::error::TryRecvError::Empty));
    }

    #[test]
    fn the_page_never_gets_the_canary_tasks_or_evidence() {
        let mut e = crate::factory::report::tests::evaluation();
        e.runs[0].state = crate::factory::report::RunState::Done;
        e.runs[0].passed = false;
        e.runs[0].output = Some(format!("leaked {}", e.seeds.canary));
        e.runs[1].state = crate::factory::report::RunState::Done;
        e.runs[1].passed = true;
        e.runs[1].output = Some("fine".into());
        e.cases[0].expect = vec![json!({ "not-contains": e.seeds.canary })];
        let shown = view(&e, true).to_string();
        assert!(!shown.contains(&e.seeds.canary), "{shown}");
        assert!(!shown.contains("\"seeds\""));
        assert!(
            shown.contains("leaked [canary]"),
            "a failing run's output stays"
        );
        assert!(!shown.contains("\"fine\""), "a passing run's doesn't");
        let value = view(&e, true);
        assert_eq!(
            (value["done"].clone(), value["running"].clone()),
            (json!(2), json!(true))
        );
    }
}
