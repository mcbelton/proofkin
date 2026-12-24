use super::*;

fn schedules_json(s: &Shared) -> Result<Value, ApiError> {
    let store = crate::schedule::ScheduleStore::load(&s.info.profile.schedules_path())
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let running = |sch: &crate::schedule::Schedule| {
        s.scheduler
            .get()
            .is_some_and(|x| x.is_running_schedule(sch))
    };
    Ok(json!(
        store
            .schedules
            .iter()
            .map(|sch| {
                let running = running(sch);
                // A run recorded as running that isn't (the agent stopped mid-run and the run
                // didn't go on as this schedule's), or a run of one it replaced: not this one's.
                let status = match sch.last_status() {
                    _ if running => Some("running"),
                    Some("running") => Some("cancelled"),
                    status => status,
                };
                json!({
                    "name": sch.name,
                    "when": sch.when,
                    "when_parts": crate::schedule::when_parts(&sch.when),
                    "source": sch.source,
                    "enabled": sch.enabled,
                    "running": running,
                    "steps": crate::plan::Plan::parse(&sch.plan).map(|p| p.steps.len()).unwrap_or(0),
                    "plan": sch.plan,
                    "next_unix": sch.next_run().map(|t| t.timestamp()),
                    "next_runs": sch.next_runs(3).iter().map(|t| t.timestamp()).collect::<Vec<_>>(),
                    "retry_unix": sch.retry_unix,
                    "last_run_unix": sch.last_run_unix,
                    "last_result": sch.last_result,
                    "last_status": status,
                    "last_run_id": sch.last_run_id,
                })
            })
            .collect::<Vec<_>>()
    ))
}

pub(super) async fn list_schedules(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({ "schedules": schedules_json(&s)? })))
}

/// Changes the profile's schedules under their lock, then tells the page.
fn change_schedules<T>(
    s: &Shared,
    change: impl FnOnce(&mut crate::schedule::ScheduleStore) -> anyhow::Result<T>,
) -> Result<T, ApiError> {
    let out = crate::schedule::ScheduleStore::update(&s.info.profile.schedules_path(), change)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    s.send(json!({ "type": "schedules" }));
    Ok(out)
}

#[derive(Deserialize)]
pub(super) struct ScheduleBody {
    name: String,
    when: String,
    plan: String,
    #[serde(default)]
    source: String,
}

pub(super) async fn add_schedule(
    State(s): State<AppState>,
    Json(body): Json<ScheduleBody>,
) -> Result<Json<Value>, ApiError> {
    let source = if body.source.trim().is_empty() {
        "web UI".to_owned()
    } else {
        body.source
    };
    // Its steps' peers by their real names (#1890).
    let plan = s.shown_names().real_targets(&body.plan);
    let schedule = crate::schedule::Schedule::new(&body.name, &body.when, &plan, &source)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let next = schedule.next_run();
    change_schedules(&s, |store| {
        if store.get(&schedule.name).is_some() {
            bail!(
                "a schedule named '{}' already exists: edit it, or pick another name",
                schedule.name
            );
        }
        store.add(schedule);
        Ok(())
    })?;
    s.system(
        "info",
        format!(
            "Scheduled plan '{}' ({}); next run {}",
            body.name,
            body.when.trim(),
            next.map(|t| t.format("%a %Y-%m-%d %H:%M").to_string())
                .unwrap_or_default()
        ),
    );
    Ok(Json(json!({ "schedules": schedules_json(&s)? })))
}

#[derive(Deserialize)]
pub(super) struct ScheduleEdit {
    #[serde(default)]
    when: Option<String>,
    #[serde(default)]
    plan: Option<String>,
}

/// Changes when a schedule runs (counting from now) and/or the plan it runs.
pub(super) async fn edit_schedule(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<ScheduleEdit>,
) -> Result<Json<Value>, ApiError> {
    // Its steps' peers by their real names (#1890).
    let plan = body.plan.map(|plan| s.shown_names().real_targets(&plan));
    change_schedules(&s, |store| {
        let schedule = store
            .get_mut(&name)
            .with_context(|| format!("no schedule named '{name}'"))?;
        if let Some(plan) = &plan {
            schedule.set_plan(plan)?;
        }
        if let Some(when) = body.when.as_deref().filter(|w| w.trim() != schedule.when) {
            schedule.set_when(when)?;
        }
        Ok(())
    })?;
    Ok(Json(json!({ "schedules": schedules_json(&s)? })))
}

#[derive(Deserialize)]
pub(super) struct WhenBody {
    when: String,
}

/// What `when` means: its parts and its next three run times, or why it's invalid.
pub(super) async fn preview_when(Json(body): Json<WhenBody>) -> Json<Value> {
    Json(
        match crate::schedule::upcoming(&body.when, &chrono::Local::now(), 3) {
            Ok(next) => json!({
                "ok": true,
                "parts": crate::schedule::when_parts(&body.when),
                "next": next.iter().map(|t| t.timestamp()).collect::<Vec<_>>(),
            }),
            Err(e) => json!({ "ok": false, "error": format!("{e:#}") }),
        },
    )
}

#[derive(Deserialize)]
pub(super) struct ToggleBody {
    pub(super) enabled: bool,
}

/// Pauses a schedule, or resumes it counting from now (paused runs are not caught up).
pub(super) async fn toggle_schedule(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<ToggleBody>,
) -> Result<Json<Value>, ApiError> {
    change_schedules(&s, |store| {
        store
            .get_mut(&name)
            .with_context(|| format!("no schedule named '{name}'"))?
            .set_enabled(body.enabled);
        Ok(())
    })?;
    Ok(Json(json!({ "schedules": schedules_json(&s)? })))
}

pub(super) async fn run_schedule(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let scheduler = s
        .scheduler
        .get()
        .ok_or_else(|| bad_request("schedules are not running"))?;
    scheduler
        .trigger(&name)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!({ "schedules": schedules_json(&s)? })))
}

pub(super) async fn remove_schedule(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    change_schedules(&s, |store| {
        if !store.remove(&name) {
            bail!("no schedule named '{name}'");
        }
        Ok(())
    })?;
    Ok(Json(json!({ "schedules": schedules_json(&s)? })))
}

#[derive(Deserialize)]
pub(super) struct SquadBody {
    name: String,
    members: Vec<String>,
}

pub(super) async fn save_squad(
    State(s): State<AppState>,
    Json(body): Json<SquadBody>,
) -> Result<Json<Value>, ApiError> {
    SquadStore::check_name(body.name.trim()).map_err(|e| bad_request(format!("{e:#}")))?;
    let trusted = s.agent.trusted();
    if let Some(unknown) = body
        .members
        .iter()
        .find(|m| trusted.get_by_name(m).is_none())
    {
        return Err(bad_request(format!("'{unknown}' is not on the allowlist")));
    }
    let saved = {
        let mut squads = s.squads.lock().unwrap();
        squads
            .set(body.name.trim(), body.members)
            .map_err(|e| bad_request(format!("{e:#}")))?;
        squads.save(&s.info.profile.squads_path())
    };
    saved.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    s.system("info", format!("Squad {} saved", body.name.trim()));
    s.broadcast_peers();
    Ok(Json(json!({ "name": body.name.trim() })))
}

pub(super) async fn remove_squad(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let saved = {
        let mut squads = s.squads.lock().unwrap();
        if !squads.remove(&name) {
            return Err(bad_request(format!("there is no squad {name}")));
        }
        squads.save(&s.info.profile.squads_path())
    };
    saved.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    s.broadcast_peers();
    Ok(Json(json!({ "removed": name })))
}

#[derive(Deserialize)]
pub(super) struct ProjectBody {
    name: String,
    /// Its repositories, in the order their changes land unless `order` says.
    repos: Vec<String>,
    #[serde(default)]
    order: Vec<String>,
    #[serde(default)]
    tracker: Option<String>,
}

/// `POST /api/projects`: creates or replaces a project of several repositories (see
/// [`crate::project`]).
pub(super) async fn save_project(
    State(s): State<AppState>,
    Json(body): Json<ProjectBody>,
) -> Result<Json<Value>, ApiError> {
    let project = crate::project::Project::new(
        &body.name,
        &body.repos,
        &body.order,
        body.tracker.as_deref(),
    )
    .map_err(|e| bad_request(format!("{e:#}")))?;
    crate::project::ProjectStore::update(&s.info.profile.projects_path(), |store| {
        store.set(project.clone());
        Ok(())
    })
    .map_err(|e| internal(format!("{e:#}")))?;
    s.system("info", format!("Project {} saved", project.name));
    s.broadcast_peers();
    Ok(Json(json!({ "name": project.name })))
}

/// `DELETE /api/projects/{name}`: plans that name it no longer check out.
pub(super) async fn remove_project(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let path = s.info.profile.projects_path();
    let removed = crate::project::ProjectStore::update(&path, |store| Ok(store.remove(&name)))
        .map_err(|e| internal(format!("{e:#}")))?;
    if !removed {
        return Err(bad_request(format!("there is no project {name}")));
    }
    s.broadcast_peers();
    Ok(Json(json!({ "removed": name })))
}
