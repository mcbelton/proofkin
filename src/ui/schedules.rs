use super::*;
use crate::schedule::ScheduleInputError;

/// Keep the agent's offsets even when the browser has different zone data.
/// Only instants on a different offset (e.g. across a DST change) need entries.
#[derive(Serialize, Deserialize)]
struct ScheduleZone {
    name: Option<String>,
    offset_seconds: i32,
    offsets: std::collections::BTreeMap<i64, i32>,
}

impl ScheduleZone {
    fn now() -> Self {
        Self {
            name: crate::schedule::local_zone_name(),
            offset_seconds: chrono::Local::now().offset().local_minus_utc(),
            offsets: Default::default(),
        }
    }

    fn record(&mut self, time: &chrono::DateTime<chrono::Local>) -> i64 {
        let offset = time.offset().local_minus_utc();
        if offset != self.offset_seconds {
            self.offsets.insert(time.timestamp(), offset);
        }
        time.timestamp()
    }

    fn at(&self, unix: i64) -> Result<chrono::DateTime<chrono::FixedOffset>> {
        let seconds = self
            .offsets
            .get(&unix)
            .copied()
            .unwrap_or(self.offset_seconds);
        let offset = chrono::FixedOffset::east_opt(seconds).context("invalid schedule offset")?;
        let time = chrono::DateTime::from_timestamp(unix, 0).context("invalid schedule time")?;
        Ok(time.with_timezone(&offset))
    }
}

/// The fields of GET /api/schedules used by `schedule list`. The CLI's TZ may
/// differ from the running agent's, even on the same machine.
#[derive(Deserialize)]
pub struct ScheduleListing {
    time_zone: ScheduleZone,
    /// The zone is this process's, as no web UI told the agent's.
    #[serde(skip)]
    assumed: bool,
    pub schedules: Vec<ScheduleLine>,
}

#[derive(Deserialize)]
pub struct ScheduleLine {
    pub name: String,
    pub when: String,
    pub source: String,
    pub next_unix: Option<i64>,
    pub last_skip: Option<crate::schedule::SkippedRun>,
    pub last_result: Option<String>,
    last_status: Option<String>,
    last_run_id: Option<String>,
    #[serde(default)]
    recent_runs: Vec<crate::schedule::RecentRun>,
}

impl ScheduleLine {
    /// Show the schedule's result alongside a verdict that doesn't say pass or fail.
    pub fn result(&self) -> Option<String> {
        let verdict = self.last_result.as_ref()?;
        let all_done = match self.last_status.as_deref() {
            // The agent holds the run until its retrospective ends, even after saving evidence.
            Some("running") => return Some("running".into()),
            Some("cancelled") if verdict == "running" => return Some("cancelled".into()),
            // Older agents call a finished run without claims "passed" too.
            Some("passed" | "unverified") => Some(true),
            Some("failed") => Some(false),
            // Older agents reported no status or "no-claims" instead of a result.
            None | Some("no-claims") => None,
            _ => return Some(verdict.clone()),
        };
        Some(match crate::schedule::claimless_status(verdict, all_done) {
            Some(status) => format!("{status} - {verdict}"),
            None => verdict.clone(),
        })
    }

    /// The last result has its own line. While a new run is going, show all prior results.
    pub fn earlier_results(&self) -> Vec<&str> {
        self.recent_runs
            .iter()
            .filter(|run| Some(&run.id) != self.last_run_id.as_ref())
            .map(|run| run.status.as_str())
            .collect()
    }
}

impl ScheduleListing {
    pub(super) fn local(profile: &Profile) -> Result<Self> {
        let store = crate::schedule::ScheduleStore::load(&profile.schedules_path())?;
        let mut time_zone = ScheduleZone::now();
        let mut schedules = Vec::new();
        for s in store.schedules {
            if let Some(skip) = &s.last_skip {
                let due = chrono::DateTime::from_timestamp(skip.due_unix, 0)
                    .context("invalid skipped run time")?;
                time_zone.record(&due.with_timezone(&chrono::Local));
            }
            schedules.push(ScheduleLine {
                next_unix: s.next_run().map(|t| time_zone.record(&t)),
                last_status: s.last_status().map(str::to_owned),
                name: s.name,
                when: s.when,
                source: s.source,
                last_skip: s.last_skip,
                last_result: s.last_result,
                last_run_id: s.last_run_id,
                recent_runs: s.recent_runs,
            });
        }
        Ok(Self {
            time_zone,
            assumed: true,
            schedules,
        })
    }

    /// The agent's zone, or that it is unknown and which zone the times are in.
    pub fn zone(&self) -> Result<String> {
        let name = self.time_zone.name.as_deref().unwrap_or("local");
        let offset = chrono::FixedOffset::east_opt(self.time_zone.offset_seconds)
            .context("invalid schedule offset")?;
        let zone = format!("{name} (now UTC{offset})");
        Ok(if self.assumed {
            format!("unknown (no web UI told it); times are in this shell's zone, {zone}")
        } else {
            zone
        })
    }

    pub fn time(&self, unix: i64) -> Result<String> {
        Ok(self
            .time_zone
            .at(unix)?
            .format(crate::schedule::DISPLAY_TIME)
            .to_string())
    }
}

fn schedules_json(s: &Shared, mut answer: Value) -> Result<Json<Value>, ApiError> {
    let store = crate::schedule::ScheduleStore::load(&s.info.profile.schedules_path())
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let live_plans = plan_runs::live_plan_ids(s);
    let running = |sch: &crate::schedule::Schedule| {
        s.scheduler
            .get()
            .is_some_and(|x| x.is_running_schedule(sch))
    };
    let mut zone = ScheduleZone::now();
    answer["schedules"] = json!(
        store
            .schedules
            .iter()
            .map(|sch| {
                let running = running(sch);
                let live_plan_id = sch
                    .active_run_id
                    .as_ref()
                    .filter(|_| running)
                    .and_then(|run| live_plans.get(run));
                for unix in [
                    sch.last_run_unix,
                    sch.retry_unix,
                    sch.last_skip.as_ref().map(|skip| skip.due_unix),
                ]
                .into_iter()
                .flatten()
                .chain(sch.recent_runs.iter().map(|run| run.started_unix))
                {
                    if let Some(time) = chrono::DateTime::from_timestamp(unix, 0) {
                        zone.record(&time.with_timezone(&chrono::Local));
                    }
                }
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
                    "live_plan_id": live_plan_id,
                    "steps": crate::plan::Plan::parse(&sch.plan).map(|p| p.steps.len()).unwrap_or(0),
                    "plan": sch.plan,
                    "next_unix": sch.next_run().map(|t| zone.record(&t)),
                    "next_runs": sch.next_runs(3).iter().map(|t| zone.record(t)).collect::<Vec<_>>(),
                    "retry_unix": sch.retry_unix,
                    "last_run_unix": sch.last_run_unix,
                    "last_result": sch.last_result,
                    "last_status": status,
                    "last_run_id": sch.last_run_id,
                    "recent_runs": sch.recent_runs,
                    "last_skip": sch.last_skip,
                })
            })
            .collect::<Vec<_>>()
    );
    answer["time_zone"] = json!(zone);
    Ok(Json(answer))
}

pub(super) async fn list_schedules(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    schedules_json(&s, json!({}))
}

fn schedule_error(error: anyhow::Error) -> ApiError {
    let (status, Json(mut body)) = bad_request(format!("{error:#}"));
    if let Some(input) = error.downcast_ref::<ScheduleInputError>() {
        body["field"] = json!(match input {
            ScheduleInputError::Name(_) => "name",
            ScheduleInputError::When(_) => "when",
        });
    }
    (status, Json(body))
}

/// Changes the profile's schedules under their lock, then tells the page.
fn change_schedules<T>(
    s: &Shared,
    change: impl FnOnce(&mut crate::schedule::ScheduleStore) -> anyhow::Result<T>,
) -> Result<T, ApiError> {
    let out = crate::schedule::ScheduleStore::update(&s.info.profile.schedules_path(), change)
        .map_err(schedule_error)?;
    s.send(json!({ "type": "schedules" }));
    Ok(out)
}

/// Plain lines for the CLI and the schedule dialog, with the same step names as Run plan.
#[derive(Serialize, Deserialize)]
pub struct ScheduleMessages {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<ScheduleStart>,
    /// The decisions each run needs, by the settings and the connected peers' folders: only in
    /// the answer to a schedule check, and none from an agent of an older release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person_waits: Option<crate::schedule::PersonWaits>,
}

/// `schedule add` saves the same anchor the agent used for the first slot.
#[derive(Serialize, Deserialize)]
pub struct ScheduleStart {
    pub created_unix: i64,
    pub next: String,
}

impl ScheduleMessages {
    fn of(problems: &[crate::plan::Problem]) -> Self {
        let mut errors = Vec::new();
        let mut warnings = Vec::new();
        let mut notes = Vec::new();
        for p in problems {
            let line = match &p.step {
                Some(step) => format!("step {step}: {}", p.message),
                None => p.message.clone(),
            };
            if p.error {
                errors.push(line);
            } else if p.info {
                notes.push(line);
            } else {
                warnings.push(line);
            }
        }
        Self {
            error: (!errors.is_empty()).then(|| errors.join("\n")),
            warnings,
            notes,
            start: None,
            person_waits: None,
        }
    }
}

async fn check_live(s: &Shared, text: &str) -> Result<Vec<crate::plan::Problem>, ApiError> {
    let plan = Plan::parse(text)
        .map_err(|e| bad_request(format!("the scheduled plan is invalid: {e:#}")))?;
    s.agent.settle_peers().await;
    Ok(ops::PlanCheck::live(s).problems(text, &plan, true).await)
}

/// Check the exact text to be saved, before taking the schedules lock.
async fn checked_plan(s: &Shared, text: &str) -> Result<Value, ApiError> {
    let problems = check_live(s, text).await?;
    let messages = ScheduleMessages::of(&problems);
    let mut answer = json!(messages);
    answer["problems"] = json!(problems);
    if messages.error.is_some() {
        return Err((StatusCode::BAD_REQUEST, Json(answer)));
    }
    Ok(answer)
}

/// Adds to `answer`, the plan check's, the sign-offs of plan `text` that go to the boss's
/// model. With `ask`, refuses a plan with a step that waits for a person.
fn with_person_waits(
    s: &Shared,
    text: &str,
    mut answer: Value,
    ask: bool,
) -> Result<Value, ApiError> {
    let plan = Plan::parse(text)
        .map_err(|e| bad_request(format!("the scheduled plan is invalid: {e:#}")))?;
    let found = ops::PlanCheck::live(s).person_waits(&plan);
    if !found.delegated.is_empty() {
        answer["delegated"] = json!(found.delegated);
    }
    if !ask || found.waits.is_empty() {
        return Ok(answer);
    }
    let mut lines: Vec<&str> = found.waits.iter().map(|w| w.warning.as_str()).collect();
    lines.push("Confirm this to schedule the plan anyway.");
    answer["error"] = json!(lines.join("\n"));
    answer["waits"] = json!(found.waits);
    Err((StatusCode::BAD_REQUEST, Json(answer)))
}

#[derive(Deserialize)]
pub(super) struct ScheduleCheck {
    text: String,
    when: Option<String>,
    /// Only plans from the editor may use the owner's display names. The CLI
    /// and an existing schedule use real peer names.
    #[serde(default)]
    shown_names: bool,
}

pub(super) async fn check_schedule(
    State(s): State<AppState>,
    Json(body): Json<ScheduleCheck>,
) -> Result<Json<ScheduleMessages>, ApiError> {
    let text = if body.shown_names {
        s.shown_names().real_targets(&body.text)
    } else {
        body.text
    };
    let problems = check_live(&s, &text).await?;
    let mut messages = ScheduleMessages::of(&problems);
    messages.person_waits = Plan::parse(&text)
        .ok()
        .map(|plan| ops::PlanCheck::live(&s).person_waits(&plan));
    if let Some(when) = body.when {
        let when =
            crate::schedule::When::parse(&when).map_err(|e| bad_request(format!("{e:#}")))?;
        let now = chrono::Local::now();
        messages.start = Some(ScheduleStart {
            created_unix: now.timestamp(),
            next: when
                .next_after(&now)
                .format(crate::schedule::DISPLAY_TIME)
                .to_string(),
        });
    }
    Ok(Json(messages))
}

pub(super) async fn check_offline(profile: &Profile, text: &str) -> Result<ScheduleMessages> {
    let plan = Plan::parse(text).context("the scheduled plan is invalid")?;
    let check = ops::PlanCheck::offline(profile)?;
    let mut messages = ScheduleMessages::of(&check.problems(text, &plan, true).await);
    messages.person_waits = Some(check.person_waits(&plan));
    Ok(messages)
}

/// The decisions each run of plan `text` needs, by the saved profile alone.
pub(super) fn person_waits_offline(
    profile: &Profile,
    text: &str,
) -> Result<crate::schedule::PersonWaits> {
    let plan = Plan::parse(text).context("the scheduled plan is invalid")?;
    Ok(ops::PlanCheck::offline(profile)?.person_waits(&plan))
}

#[derive(Deserialize)]
pub(super) struct ScheduleBody {
    name: String,
    when: String,
    plan: String,
    #[serde(default)]
    source: String,
    /// The owner knows that the plan has steps that wait for a person.
    #[serde(default)]
    confirm_waits: bool,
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
    let mut schedule = crate::schedule::Schedule::new(&body.name, &body.when, &plan, &source)
        .map_err(schedule_error)?;
    let answer = checked_plan(&s, &schedule.plan).await?;
    let answer = with_person_waits(&s, &schedule.plan, answer, !body.confirm_waits)?;
    // The check can take minutes: a slot that passed meanwhile isn't due.
    schedule.created_unix = chrono::Local::now().timestamp();
    let next = schedule.next_run();
    change_schedules(&s, |store| {
        if store.get(&schedule.name).is_some() {
            bail!(ScheduleInputError::Name(format!(
                "a schedule named '{}' already exists: edit it, or pick another name",
                schedule.name
            )));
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
            next.map(|t| t.format(crate::schedule::DISPLAY_TIME).to_string())
                .unwrap_or_default()
        ),
    );
    schedules_json(&s, answer)
}

#[derive(Deserialize)]
pub(super) struct ScheduleEdit {
    #[serde(default)]
    when: Option<String>,
    #[serde(default)]
    plan: Option<String>,
    /// As for a new schedule. Only a new plan needs it: the saved one keeps running.
    #[serde(default)]
    confirm_waits: bool,
}

// The picker can spell the same interval differently (e.g. every 60m as every
// 1h). Saving just the plan must keep the slots the preview showed.
fn same_when(schedule: &crate::schedule::Schedule, when: &crate::schedule::When) -> bool {
    crate::schedule::When::parse(&schedule.when).is_ok_and(|saved| saved == *when)
}

/// Changes when a schedule runs (counting from now) and/or the plan it runs.
pub(super) async fn edit_schedule(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<ScheduleEdit>,
) -> Result<Json<Value>, ApiError> {
    // Its steps' peers by their real names (#1890).
    let store = crate::schedule::ScheduleStore::load(&s.info.profile.schedules_path())
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let current = store
        .get(&name)
        .ok_or_else(|| bad_request(format!("no schedule named '{name}'")))?;
    let plan = body.plan.map(|plan| s.shown_names().real_targets(&plan));
    let answer = checked_plan(&s, plan.as_deref().unwrap_or(&current.plan)).await?;
    let answer = match &plan {
        Some(plan) if *plan != current.plan => {
            with_person_waits(&s, plan, answer, !body.confirm_waits)?
        }
        _ => answer,
    };
    change_schedules(&s, |store| {
        let schedule = store
            .get_mut(&name)
            .with_context(|| format!("no schedule named '{name}'"))?;
        if schedule.id != current.id
            || schedule.plan != current.plan
            || schedule.when != current.when
        {
            bail!("schedule '{name}' changed while its plan was checked: reopen it and try again");
        }
        if let Some(plan) = &plan {
            schedule.set_plan(plan)?;
        }
        if let Some(when) = body.when.as_deref()
            && !same_when(
                schedule,
                &crate::schedule::When::parse(when).map_err(ScheduleInputError::When)?,
            )
        {
            schedule.set_when(when)?;
        }
        Ok(())
    })?;
    schedules_json(&s, answer)
}

#[derive(Deserialize)]
pub(super) struct WhenBody {
    when: String,
    editing: Option<String>,
}

/// What `when` means: its parts and its next three run times, or why it's invalid.
pub(super) async fn preview_when(
    State(s): State<AppState>,
    Json(body): Json<WhenBody>,
) -> Json<Value> {
    let preview = || {
        if let Some(name) = &body.editing {
            let when = crate::schedule::When::parse(&body.when)?;
            let store = crate::schedule::ScheduleStore::load(&s.info.profile.schedules_path())?;
            if let Some(saved) = store.get(name)
                && saved.enabled
                && same_when(saved, &when)
            {
                return Ok(saved.next_runs(3));
            }
        }
        crate::schedule::upcoming(&body.when, &chrono::Local::now(), 3)
    };
    let mut zone = ScheduleZone::now();
    let mut answer = match preview() {
        Ok(next) => json!({
            "ok": true,
            "parts": crate::schedule::when_parts(&body.when),
            "next": next.iter().map(|t| zone.record(t)).collect::<Vec<_>>(),
        }),
        Err(e) => json!({ "ok": false, "error": format!("{e:#}") }),
    };
    answer["time_zone"] = json!(zone);
    Json(answer)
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
    schedules_json(&s, json!({}))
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
    schedules_json(&s, json!({}))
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
    schedules_json(&s, json!({}))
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
    /// The repository a project changed without a tracker stays tracked as, while it is among
    /// `repos` in any form.
    #[serde(default)]
    first: Option<String>,
    /// Whether its merges and sign-offs stay with the owner. What is left out stays as it is.
    #[serde(default)]
    keeps: crate::owner_keeps::KeepsChange,
}

impl ProjectBody {
    /// The field a refusal of [`crate::project::Project::new`] is about, which checks the name
    /// first, then the repositories with their order, then the tracker.
    fn refused_field(&self) -> &'static str {
        if !crate::profile::name_ok(self.name.trim()) {
            return "name";
        }
        let project = crate::project::Project::new(&self.name, &self.repos, &self.order, None);
        if project.is_err() { "repos" } else { "tracker" }
    }
}

/// `POST /api/projects`: creates or replaces a project (see [`crate::project`]). A refusal
/// names the `field` it is about: `name`, `repos` (also for `order`) or `tracker`. The answer
/// has what it `keeps` with its owner, as saved.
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
    .map_err(|e| {
        let (status, Json(mut refused)) = bad_request(format!("{e:#}"));
        refused["field"] = body.refused_field().into();
        (status, Json(refused))
    })?;
    let project = match &body.first {
        Some(first) => project.still_first(first),
        None => project,
    };
    let saved = crate::project::ProjectStore::update(&s.info.profile.projects_path(), |store| {
        Ok(store.replace(project, body.keeps))
    })
    .map_err(|e| internal(format!("{e:#}")))?;
    s.system("info", format!("Project {} saved", saved.name));
    s.broadcast_peers();
    Ok(Json(
        json!({ "name": saved.name, "keeps": saved.keeps.shown() }),
    ))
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
