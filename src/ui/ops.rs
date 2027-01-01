use super::cached::{Cached, Refresh};
use super::*;
use crate::plan_draft::running::{Draft, Stoppable, Stopped};

/// How long the health dashboard's state is answered before a request works it out again: the
/// page asks on each `ops` event, and every 5 minutes while it shows (#3181).
const OPS_MAX_AGE: Duration = Duration::from_secs(15);

/// The health dashboard's state, kept (#3180): [`ops_json`] works it out on a blocking thread,
/// once it is stale while pages ask for it, and when an `ops` event says it changed (see
/// [`Shared::send`]).
pub(super) fn kept(me: Weak<Shared>) -> Cached<Result<Value, String>> {
    Cached::fallible("health dashboard", OPS_MAX_AGE, move || {
        match me.upgrade() {
            Some(s) => ops_json(&s),
            None => Err("the web UI stopped".to_owned()),
        }
    })
}

/// Tells the open pages to load the health dashboard again when its state changed.
pub(super) fn wire(s: &AppState) {
    let weak = Arc::downgrade(s);
    s.ops.on_change(move || {
        if let Some(s) = weak.upgrade() {
            s.publish(json!({ "type": "ops" }));
        }
    });
}

/// The health dashboard, from its state as last worked out (see [`kept`]), with when that was
/// (`state_at_ms`, null while there is none yet) and whether a refresh runs
/// (`state_refreshing`). `?refresh=1` works it out again now. While there is no state yet it
/// answers every field, empty (see [`no_state_yet`]).
pub(super) async fn ops_state(
    State(s): State<AppState>,
    Query(query): Query<Refresh>,
) -> Result<Json<Value>, ApiError> {
    let kept = s.ops.read(&query);
    let mut answer = match &kept.value {
        None => no_state_yet(),
        Some(Ok(ops)) => ops.clone(),
        Some(Err(e)) => return Err(internal(e)),
    };
    kept.stamp(&mut answer);
    Ok(Json(answer))
}

/// The health dashboard before its state is first worked out: each field [`ops_json`] answers,
/// empty.
fn no_state_yet() -> Value {
    json!({
        "open_incidents": 0,
        "monitors": [],
        "checks": [],
        "incidents": [],
        "tasks": crate::ops::task_stats(&[]),
        "people": [],
        "runs": run_counts(&[], 0),
        "knowledge": [],
        "unusual_delegation": [],
        "fix_main": [],
    })
}

/// The health dashboard: monitors against their SLOs (last 24 hours), incident
/// events, peer task statistics, evidence runs and the knowledge base topics. It reads files,
/// so it runs on a blocking thread (see [`kept`]).
fn ops_json(s: &Shared) -> Result<Value, String> {
    use crate::ops::{MonitorStore, monitor_stats, task_stats};
    let profile = &s.info.profile;
    let since = s.clock.secs().saturating_sub(24 * 3600);
    let monitors = MonitorStore::load(&profile.monitors_path())
        .map_err(|e| e.to_string())?
        .monitors;
    let store = profile.ops_store();
    let incidents = store.incidents(since);
    // The whole log: an incident opened days ago may still be open.
    let stats = monitor_stats(
        &monitors,
        &store.samples(since),
        &store.incidents(0),
        &s.agent.shares(),
    );
    let audit: Vec<_> = AuditLog::read(&profile.audit_path(), 10_000)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.ts_ms >= since * 1000)
        .collect();
    // From the runs index, which keeps every run's summary: no run record is read.
    let runs = run_counts(&s.runs_index.runs(), since);
    let recent: Vec<_> = incidents.iter().rev().take(30).cloned().collect();
    // Other people whose peers acted with this owner's accounts (#1210).
    let workiq: Vec<_> = crate::workiq::audit::read(&profile.dir.join(crate::workiq::audit::FILE))
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.ts_ms >= since as i64 * 1000)
        .collect();
    let people = crate::audit::people_as_you(&audit, &workiq);
    // Folders with checks: what a new monitor can run.
    let checks: Vec<Value> = s
        .agent
        .shares()
        .shares
        .iter()
        .filter(|share| !share.checks.is_empty())
        .map(|share| json!({ "folder": share.name, "checks": share.checks }))
        .collect();
    // Each monitor's health, and what it checks how often.
    let listed: Vec<Value> = stats
        .iter()
        .map(|stat| {
            let mut v = json!(stat);
            if let Some(m) = monitors.iter().find(|m| m.name == stat.name) {
                v["share"] = json!(m.share);
                v["check"] = json!(m.check);
                v["every_secs"] = json!(m.every_secs);
                v["fail_after"] = json!(m.fail_after);
            }
            v
        })
        .collect();
    // Monitors with an open incident (one ongoing problem each), and factory agents whose
    // drift watch has one.
    let open: std::collections::BTreeSet<String> = crate::ops::open_incidents(&store.incidents(0))
        .into_values()
        .filter(|m| m.starts_with("factory:") || monitors.iter().any(|x| &x.name == m))
        .collect();
    let fix_main = fix_main_health(s);
    Ok(json!({
        "open_incidents": open.len(),
        "monitors": listed,
        "checks": checks,
        "incidents": recent,
        "tasks": task_stats(&audit),
        "people": people,
        "runs": runs,
        "knowledge": profile.knowledge().list(),
        // Requesters that delegated well above their usual in the last day, newest first.
        "unusual_delegation": s.agent.unusual_delegations(),
        // Fix main first (#1879): each repository whose main is failing, and the flaky issues.
        "fix_main": fix_main,
    }))
}

/// How many of `runs` started since `since`, and how many of those passed, failed and had no
/// claims. A run without claims proves nothing, so it neither passed nor failed.
fn run_counts(runs: &[crate::runs::RunSummary], since: u64) -> Value {
    let runs: Vec<_> = runs.iter().filter(|r| r.started_unix >= since).collect();
    json!({
        "total": runs.len(),
        "passed": runs.iter().filter(|r| r.passed).count(),
        "failed": runs.iter().filter(|r| !r.passed && r.claims > 0).count(),
        "unclaimed": runs.iter().filter(|r| r.claims == 0).count(),
    })
}

/// What the Health card says of the mains Fix main first watches (#1879, see
/// [`crate::fix_main::hold::health`]): a real break's held pull requests are the running pull
/// request steps whose cards say that issue holds them.
fn fix_main_health(s: &Shared) -> Vec<crate::fix_main::hold::Health> {
    let profile = s.profile_now();
    // An unreadable fix-main.json shows nothing here: the boss's looks, which read it, say why.
    let Ok(state) = crate::fix_main::State::load(&profile) else {
        return Vec::new();
    };
    let live: Vec<String> = s
        .plans
        .lock()
        .unwrap()
        .values()
        .map(|control| control.run.clone())
        .collect();
    let held: Vec<(String, u64)> = s
        .tasks
        .lock()
        .unwrap()
        .iter()
        .filter(|t| t.pull_request && t.finished_ms.is_none())
        .filter_map(|t| {
            let issue = **t.progress.as_ref()?.main_failing.as_ref()?;
            let (_, slug) = t.pull.as_ref()?.repository()?;
            Some((slug.to_ascii_lowercase(), issue))
        })
        .collect();
    crate::fix_main::hold::health(&state, &live, |repo, issue| {
        held.iter()
            .filter(|(slug, held)| slug == repo && *held == issue)
            .count()
    })
}

/// Adds a monitor of one of this agent's folders' checks; the agent starts checking it
/// within seconds.
pub(super) async fn add_monitor(
    State(s): State<AppState>,
    Json(monitor): Json<crate::ops::Monitor>,
) -> Result<Json<Value>, ApiError> {
    let name = monitor.name.clone();
    let every = monitor.every_secs;
    let shares = s.agent.shares();
    crate::ops::MonitorStore::update(&s.info.profile.monitors_path(), |store| {
        if store.monitors.iter().any(|m| m.name == monitor.name) {
            bail!(
                "there is already a monitor '{}': pick another name, or remove that one first",
                monitor.name
            );
        }
        store.set(monitor, &shares)
    })
    .map_err(|e| bad_request(format!("{e:#}")))?;
    s.system(
        "info",
        format!(
            "Monitor {name} added: checked every {} while this agent runs",
            interval(every)
        ),
    );
    s.send(json!({ "type": "ops" }));
    Ok(Json(json!({ "added": name })))
}

/// How often, in words ("minute", "5 minutes").
fn interval(secs: u64) -> String {
    match secs {
        60 => "minute".to_owned(),
        3600 => "hour".to_owned(),
        s if s % 3600 == 0 => format!("{} hours", s / 3600),
        s if s % 60 == 0 => format!("{} minutes", s / 60),
        s => format!("{s} seconds"),
    }
}

/// Removes a monitor (its history stays; its open incidents are closed).
pub(super) async fn delete_monitor(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = &s.info.profile;
    let removed = crate::ops::remove_monitor(&profile.monitors_path(), &profile.ops_store(), &name)
        .map_err(|e| internal(format!("{e:#}")))?;
    if !removed {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("there is no monitor '{name}'") })),
        ));
    }
    s.system("info", format!("Monitor {name} removed"));
    s.send(json!({ "type": "ops" }));
    Ok(Json(json!({ "removed": name })))
}

#[derive(Deserialize)]
pub(super) struct CheckPlanBody {
    pub(super) text: String,
    /// What the plan editor's plan was redrafted from, when the redraft dropped parts (#4030).
    #[serde(default)]
    pub(super) revision: Option<crate::plan_draft::Revision>,
}

/// Parses a plan and checks it against the connected peers, their folders and
/// checks, squads, knowledge and skills, without running it. A step may name its peer by the
/// name the owner shows it by, read as its real name (#1890). With `revision`, it also warns of
/// what the redraft dropped and the plan still lacks.
pub(super) async fn check_plan(
    State(s): State<AppState>,
    Json(body): Json<CheckPlanBody>,
) -> Json<Value> {
    s.agent.settle_peers().await;
    let names = s.shown_names();
    let text = names.real_targets(&body.text);
    let mut checked = plan_check(&s, &text).await;
    replaces_as_sent(&mut checked, &text, &body.text);
    if let Some(mut revision) = body.revision
        && let Some(problems) = checked["problems"].as_array_mut()
    {
        revision.previous = names.real_targets(&revision.previous);
        revision.drafted = names.real_targets(&revision.drafted);
        let dropped = crate::plan_draft::still_dropped(&revision, &text);
        problems.extend(dropped.iter().map(|problem| json!(problem)));
    }
    Json(checked)
}

/// The fixes of plan check `checked` that replace the whole plan (**Apply the conventions**,
/// #2890), made from `read`, the plan the check read, as replacing `sent`, the plan as the page
/// sent it, peers named by their shown-as names. The page replaces only the plan the fix was
/// made from, so with peers shown by another name the fix would otherwise do nothing.
fn replaces_as_sent(checked: &mut Value, read: &str, sent: &str) {
    if read == sent {
        return;
    }
    let edits = checked
        .get_mut("problems")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(|problem| problem.get_mut("fixes").and_then(Value::as_array_mut))
        .flatten()
        .filter_map(|fix| fix.get_mut("edits").and_then(Value::as_array_mut))
        .flatten();
    for edit in edits {
        if edit["do"] == "set_text" && edit["from"] == read {
            edit["from"] = sent.into();
        }
    }
}

/// Plan `text` with its folders' plan conventions applied, as the plan check's **Apply the
/// conventions** applies them ([`crate::plan::conventions::Linked::apply_all`]): what Board
/// items' **Plan it** writes (#2890). Its folders' clones are read as the check reads them,
/// brought up to date first, so the plan it gives departs from none of their conventions.
/// Answers `{text, notes}`, the notes saying what couldn't be applied; a plan that doesn't
/// parse comes back as it is, for the check to say why.
pub(super) async fn apply_plan_conventions(
    State(s): State<AppState>,
    Json(body): Json<PlanBody>,
) -> Json<Value> {
    if Plan::parse(&body.text).is_err() {
        return Json(json!({ "text": body.text, "notes": [] }));
    }
    s.agent.settle_peers().await;
    // Its peers by their real names, as the check reads the plan.
    let text = s.shown_names().real_targets(&body.text);
    let Ok(plan) = Plan::parse(&text) else {
        return Json(json!({ "text": body.text, "notes": [] }));
    };
    let squads = s.squads.lock().unwrap().clone();
    let profile = s.profile_now();
    let peers = s.agent.peers();
    plan_clones(&s, &profile, &plan, &peers, &squads).await;
    let repos = tracker::work_repositories(&profile, &plan, &peers, &squads);
    let tracker_repo = tracker::plans_repository(&profile, &plan, &repos)
        .ok()
        .flatten();
    let conventions = crate::plan::conventions::Linked::of_plan(&profile, &plan);
    let applied = conventions.apply_all(&text, "", &peers, &squads, tracker_repo.as_deref());
    let mut notes = applied.notes;
    // For a plan in a project, these have what was left out too.
    let unread = conventions.unread_notes();
    if unread.is_empty() {
        for left in &conventions.left_out {
            notes.push(format!("Plan conventions left out: {}", left.why));
        }
    }
    notes.extend(unread.into_iter().map(|problem| problem.message));
    // A plan they change nothing in comes back as it was sent.
    let text = if applied.text == text {
        body.text
    } else {
        applied.text
    };
    Json(json!({ "text": text, "notes": notes }))
}

/// What's wrong with plan `text` before it runs: its syntax, and the peers, folders,
/// checks, squads, skills and knowledge it uses.
pub(super) async fn plan_check(s: &Shared, text: &str) -> Value {
    let plan = match Plan::parse(text) {
        Ok(plan) => plan,
        Err(e) => {
            return json!({
                "ok": false,
                "problems": [{ "step": null, "error": true, "message": format!("{e:#}") }],
            });
        }
    };
    let check = PlanCheck::live(s);
    let problems = check.problems(text, &plan, false).await;
    // Each model step's model, effort and premium requests, and the plan's (#2269).
    let estimate =
        crate::plan::estimate(&plan, &check.peers, &check.squads, &check.profile.skills());
    // The proven factory agents its model steps could act as (#3048).
    let agents = super::plan_agents::picks_of(s, text);
    json!({
        "ok": !problems.iter().any(|p| p.error),
        "problems": problems,
        "steps": plan.steps.len(),
        "claims": plan.claims.len(),
        "estimate": estimate,
        "agents": agents,
    })
}

/// The same check for the editor and for saving a schedule, including from the CLI when
/// only the profile's saved allowlist and squads are available.
pub(super) struct PlanCheck<'a> {
    shared: Option<&'a Shared>,
    profile: Profile,
    peers: Vec<PeerInfo>,
    squads: SquadStore,
    recipients: crate::plan::Recipients,
}

impl<'a> PlanCheck<'a> {
    pub(super) fn live(s: &'a Shared) -> Self {
        let profile = s.profile_now();
        Self {
            shared: Some(s),
            recipients: crate::plan::Recipients::of(&s.agent, &profile),
            profile,
            peers: s.agent.peers(),
            squads: s.squads.lock().unwrap().clone(),
        }
    }

    pub(super) fn offline(profile: &Profile) -> Result<Self> {
        Ok(Self {
            shared: None,
            profile: profile.clone(),
            peers: Vec::new(),
            squads: SquadStore::load(&profile.squads_path())?,
            recipients: crate::plan::Recipients::with_trust(profile.trust()?, profile),
        })
    }

    /// The decisions each run of `plan` needs when it is scheduled.
    pub(super) fn person_waits(&self, plan: &Plan) -> crate::schedule::PersonWaits {
        crate::schedule::person_waits(plan, &self.profile, &self.peers, &self.squads)
    }

    pub(super) async fn problems(
        &self,
        text: &str,
        plan: &Plan,
        scheduling: bool,
    ) -> Vec<crate::plan::Problem> {
        let Self {
            shared,
            profile,
            peers,
            squads,
            recipients,
        } = self;
        // The clones of its folders' repositories first: their plan conventions and skills are
        // read below, as the repositories have them now (#1576).
        let clones = match shared {
            Some(s) => plan_clones(s, profile, plan, peers, squads).await,
            // With no web UI, only for a plan in a project, whose repositories' copies may be
            // long out of date (#4421).
            None if plan.project.is_some() => {
                crate::github::clones::Clones::of(profile)
                    .update_plan(plan, peers, squads)
                    .await
            }
            None => Default::default(),
        };
        let skills = profile.skills();
        let mut problems = crate::plan::preflight_for(
            plan,
            peers,
            squads,
            &profile.knowledge(),
            &skills,
            recipients,
            scheduling,
        );
        let repos = tracker::work_repositories(profile, plan, peers, squads);
        problems.extend(tracker::check(profile, plan, &repos).await);
        // The privacy guard's errors: where its run would be tracked against who can read the
        // repositories it works in, and their hosts (#2197).
        let mut guarded = tracker::guard_problems(profile, plan, peers, squads).await;
        if scheduling {
            warn_of_unknown_repos(&mut guarded, &repos.unknown, |folder| {
                crate::plan::awaits_offline_peer(plan, folder, peers, squads, recipients)
            });
        }
        problems.extend(guarded);
        problems.extend(tracker::work_repo_warning(profile, plan, peers, squads));
        // Where a project's plan works, and whether its pull requests merge in its order (#1158).
        if let Ok(Some(project)) = crate::project::of_plan(profile, plan) {
            let warnings = crate::project::warnings(&project, plan, peers, squads);
            crate::plan::Problem::add_new(&mut problems, warnings);
        }
        // Its waits, and the running plans and open pull requests that touch its files (#1094).
        crate::plan::Problem::add_new(
            &mut problems,
            wait_problems(*shared, profile, plan, &repos)
                .into_iter()
                .map(|message| crate::plan::Problem {
                    step: None,
                    claim: None,
                    code: Some("plan_wait"),
                    error: true,
                    info: false,
                    details: Vec::new(),
                    message,
                    fixes: Vec::new(),
                })
                .collect(),
        );
        let tracker_repo = tracker::plans_repository(profile, plan, &repos)
            .ok()
            .flatten();
        // Where it departs from its folders' plan conventions: warnings, each naming the
        // convention, with the fix that applies them all (#2890), and its overlaps say when the
        // conventions make a plan wait for them. A plan that hasn't started makes none wait (#1593).
        // It includes its steps that run the whole suite where the conventions leave it to CI
        // (#2835), and the pull requests it doesn't open where they ship through them.
        let mut conventions = crate::plan::conventions::Linked::of_plan(profile, plan);
        if let Some(s) = shared {
            conventions.unstarted = s.starting.lock().unwrap().clone();
        }
        problems.extend(conventions.check(
            text,
            peers,
            squads,
            &skills,
            &|folder| profile.config.plan_checks_in(folder),
            tracker_repo.as_deref(),
        ));
        // Its project's repositories whose conventions weren't read (#4421).
        problems.extend(conventions.unread_notes());
        // Its steps that change a shared doc their repository's branch doesn't have (#2487).
        let project = crate::project::named_by(profile, plan);
        let (store, _) = crate::plan::conventions::Linked::repos_of(profile, project.as_ref());
        conventions.read_missing_docs(&store).await;
        problems.extend(conventions.missing_doc_notes(plan, peers, squads));
        if let Some(s) = shared {
            let overlaps = plan_overlaps(s, plan, None, tracker_repo.as_deref()).await;
            problems.extend(conventions.overlap_problems(plan, peers, squads, &overlaps));
        }
        // Each clone it reads as it is: once, however many of its steps use it.
        problems.extend(clones.problems());
        // Its info notes come at the end, after what it may want to change (#2034).
        problems.sort_by_key(|p| p.info);
        problems
    }
}

/// Makes the privacy guard's error about the `unknown` repositories of a scheduled plan's folders
/// a warning when an offline peer may tell each of them once it connects (`awaits`). The guard
/// checks each run again before it tracks it. Its other errors stay.
fn warn_of_unknown_repos(
    problems: &mut [crate::plan::Problem],
    unknown: &[String],
    awaits: impl Fn(&str) -> bool,
) {
    if unknown.iter().all(|folder| awaits(folder)) {
        for problem in problems {
            if problem.code == Some(tracker::REPO_UNKNOWN) {
                problem.error = false;
            }
        }
    }
}

#[derive(Serialize)]
pub(super) struct PlanDraftOptions {
    providers: Vec<Value>,
    tracker: Option<String>,
    github_signed_in: bool,
    max_goal: usize,
    #[serde(flatten)]
    model_lists: crate::agent::OfferListStatus,
}

/// What the Plan editor's Describe view offers: the providers the profile is signed in
/// to, each with its default model, the tracker's repository and any lists still loading.
pub(super) async fn plan_draft_options(State(shared): State<AppState>) -> Json<PlanDraftOptions> {
    let profile = shared.profile_now();
    let signed_in = crate::plan_draft::signed_in(&profile);
    let model_lists = models::list_in_background(&shared, &profile, &signed_in);
    let models = profile.models();
    let providers = signed_in
        .into_iter()
        .map(|p| {
            let model = crate::models::choice(&models, p).pick(None).ok().flatten();
            json!({ "provider": p, "model": model })
        })
        .collect();
    let tracker = crate::tracker::TrackerConfig::load(&profile.tracker_path())
        .ok()
        .flatten()
        .map(|c| c.repo);
    Json(PlanDraftOptions {
        providers,
        tracker,
        github_signed_in: profile.github_user().is_some(),
        max_goal: crate::plan_draft::MAX_GOAL,
        model_lists,
    })
}

/// `GET /api/plans/draft/defaults`: the model (null: the agent's default) and reasoning effort
/// a draft that names none takes (#4403), the same on each provider the profile is signed in to
/// (first the one a draft that names no provider runs on), and how long drafts usually take
/// (see [`crate::plan_draft::times`]).
pub(super) async fn plan_draft_defaults(State(s): State<AppState>) -> Json<Value> {
    draft_defaults_json(&s, &s.profile_now())
}

fn draft_defaults_json(s: &Shared, profile: &crate::profile::Profile) -> Json<Value> {
    use crate::plan_draft::DraftDefaults;
    let (model, effort) = DraftDefaults::in_use(profile);
    let providers: Vec<Value> = crate::plan_draft::signed_in(profile)
        .into_iter()
        .map(|provider| {
            let (model, effort) = DraftDefaults::in_use_on(profile, provider);
            json!({ "provider": provider, "model": model, "effort": effort })
        })
        .collect();
    let usual =
        crate::plan_draft::times::usual(&profile.draft_times_path()).unwrap_or_else(|error| {
            s.system(
                "warn",
                format!("Couldn't read how long plan drafts usually take: {error:#}"),
            );
            Vec::new()
        });
    Json(json!({ "model": model, "effort": effort, "providers": providers, "usual": usual }))
}

#[derive(Deserialize)]
struct DraftDefaultsBody {
    #[serde(default)]
    model: Option<String>,
    effort: String,
}

/// `POST /api/plans/draft/defaults`: saves both, and answers as the GET does. One it refuses
/// changes nothing.
pub(super) async fn set_plan_draft_defaults(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body: DraftDefaultsBody =
        serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    let me = s.info.profile.reload().map_err(internal)?;
    let defaults =
        crate::plan_draft::DraftDefaults::checked(&me, body.model.as_deref(), &body.effort)
            .map_err(|e| bad_request(format!("{e:#}")))?;
    me.set_plan_drafting(defaults).map_err(internal)?;
    let me = me.reload().map_err(internal)?;
    let (model, effort) = crate::plan_draft::DraftDefaults::in_use(&me);
    s.system(
        "info",
        format!(
            "Plan drafting defaults changed: {} at {effort} reasoning",
            model.as_deref().unwrap_or("this agent's default model")
        ),
    );
    Ok(draft_defaults_json(&s, &me))
}

/// The longest id a page may give a draft, in characters.
const MAX_DRAFT_ID: usize = 200;

/// The answer to a draft that was stopped (see [`cancel_plan_draft`]).
fn draft_stopped() -> ApiError {
    (
        StatusCode::CONFLICT,
        Json(json!({ "error": "The draft was stopped.", "cancelled": true })),
    )
}

/// The `id` a request about a draft names, if any.
fn draft_id(body: &Value) -> Result<Option<&str>, ApiError> {
    match body.get("id") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(id)) if !id.trim().is_empty() && id.chars().count() <= MAX_DRAFT_ID => {
            Ok(Some(id))
        }
        Some(_) => Err(bad_request(format!(
            "a draft's id is a string of 1 to {MAX_DRAFT_ID} characters"
        ))),
    }
}

/// `POST /api/plans/draft`: the owner's own draft in the Plan box. It is registered by its `id`
/// (made here if the page names none) before any other work, until it ends, so the page can stop
/// it at any point (#4403, see [`cancel_plan_draft`]).
pub(super) async fn draft_plan_route(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<crate::plan_draft::Drafted>, ApiError> {
    let started = SystemTime::now();
    let id = match draft_id(&body)? {
        Some(id) => id.to_owned(),
        None => uuid::Uuid::new_v4().simple().to_string(),
    };
    let draft = s
        .drafts
        .begin(&id)
        .ok_or_else(|| super::chat_actions::conflict("a draft with this id is already running"))?;
    let drafted = draft_for_page(&s, body, &draft, started).await;
    // It may have failed just as it was stopped: the page was told that it stops.
    if draft.finish() {
        return Err(draft_stopped());
    }
    drafted.map(Json)
}

async fn draft_for_page(
    s: &Shared,
    body: Value,
    draft: &Draft,
    started: SystemTime,
) -> Result<crate::plan_draft::Drafted, ApiError> {
    let mut ask: crate::plan_draft::Ask =
        serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    ask.validate().map_err(|e| bad_request(format!("{e:#}")))?;
    let by = factory::owner(s);
    // The draft holds this agent busy until it is written (#1800).
    let _work = super::new_work(&s.agent, crate::agent::WorkKind::PlanDraft)?;
    // What the owner attached in the Plan box, read here before the model is asked (#1840).
    let attachments = std::mem::take(&mut ask.attachments);
    let gathering = Box::pin(super::tasks::gather(s, attachments));
    let page = PageDraft {
        attached: unless_stopped(Some(draft), gathering).await??,
        draft,
        started,
    };
    draft_plan_attached(s, ask, &by, false, None, Some(page)).await
}

/// `POST /api/plans/draft/cancel`: stops the draft with this `id` (#4403). Its model's run ends
/// on this agent, no other starts, and its own request answers [`draft_stopped`].
pub(super) async fn cancel_plan_draft(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let id = draft_id(&body)?.ok_or_else(|| bad_request("give the id of the draft to stop"))?;
    Ok(Json(json!({ "cancelled": s.drafts.cancel(id) })))
}

/// What `work` gives, unless `draft` is stopped first (none: nothing stops it).
async fn unless_stopped<T>(
    draft: Option<&Draft>,
    work: impl Future<Output = T>,
) -> Result<T, ApiError> {
    match draft {
        Some(draft) => draft
            .unless_stopped(work)
            .await
            .map_err(|Stopped| draft_stopped()),
        None => Ok(work.await),
    }
}

/// The plan `ask` asks for, which `by` asked for: drafted by the profile's own model (see
/// [`crate::plan_draft`]), checked as Run plan checks it, and recorded in the activity and
/// the audit. Its progress goes out as `plan-draft` events. It runs nothing. With `for_peer`,
/// the plan goes back to a model on a peer, so the drafter reads none of the owner's decisions
/// (see [`crate::plan_draft::Request::for_peer`]). Attachments go only with the owner's own
/// draft in the Plan box (see [`draft_plan_route`]): one asked with any here is refused.
pub(super) async fn draft_plan(
    s: &Shared,
    ask: crate::plan_draft::Ask,
    by: &str,
    for_peer: bool,
) -> Result<crate::plan_draft::Drafted, ApiError> {
    draft_plan_attached(s, ask, by, for_peer, None, None).await
}

/// [`draft_plan`] for the Inbox's handlers (see [`crate::inbox::actions::Planner`]): with
/// `read`, the issue or work item `ask` names as a handler read it with its repository's
/// account, which the drafter reads as it reads one it read itself, in an envelope of its own,
/// and doesn't read again: only who can read an issue's repository is asked, for where its plan
/// may be tracked.
pub(super) async fn draft_plan_read(
    s: &Shared,
    ask: crate::plan_draft::Ask,
    read: Option<crate::tracker::IssueForDraft>,
    by: &str,
) -> Result<crate::plan_draft::Drafted, ApiError> {
    draft_plan_attached(s, ask, by, false, read, None).await
}

/// The owner's own draft in the Plan box, as its route took it.
struct PageDraft<'a> {
    /// The text of what the owner attached to the request (see [`super::tasks::gather`]).
    attached: Vec<crate::attachments::AttachedText>,
    /// What the page can stop it by.
    draft: &'a Draft,
    started: SystemTime,
}

/// [`draft_plan`], or with `page` the owner's own draft in the Plan box: the model that writes
/// the plan then reads what the owner attached as external content, and may give a step one
/// only through the knowledge topic it would be saved as (see [`crate::plan_draft::Offer`]). It
/// is also told the tracker's open issues that no plan running here works on, to take in those
/// that touch the same work (#2309, see [`crate::plan_draft::open_issues`]), and the page can
/// stop the draft (#4403).
/// With `read`, the drafter uses the issue or work item already read by the handler
/// (see [`draft_plan_read`]). An issue that could be in several of the project's repositories is
/// asked about before a model runs (see [`crate::plan_draft::read_issue`]).
async fn draft_plan_attached(
    s: &Shared,
    ask: crate::plan_draft::Ask,
    by: &str,
    for_peer: bool,
    read: Option<crate::tracker::IssueForDraft>,
    page: Option<PageDraft<'_>>,
) -> Result<crate::plan_draft::Drafted, ApiError> {
    use crate::plan_draft;
    let related = page.is_some();
    let (attached, draft, started) = match page {
        Some(page) => (page.attached, Some(page.draft), page.started),
        None => (Vec::new(), None, SystemTime::now()),
    };
    let gathering = Box::pin(gather_for_draft(s, ask, for_peer, attached, related, read));
    let Gathered {
        profile,
        model,
        images,
        request,
        available,
    } = unless_stopped(draft, gathering).await??;
    // Stopped while an executor starts for it, the draft ends at once, and `executor_for` stops
    // that executor; one that has started is stopped below.
    let starting = Box::pin(factory::executor_for(s, model.provider));
    let (executor, own) = unless_stopped(draft, starting).await??;
    let stoppable = Stoppable {
        of: executor.as_ref(),
        draft,
    };
    let progress = |line: String| s.send(json!({ "type": "plan-draft", "progress": line }));
    let writing = Box::pin(plan_draft::write(
        &stoppable, model, &request, &available, &progress,
    ));
    let drafted = unless_stopped(draft, writing).await;
    if let Some(own) = own {
        own.stop().await;
    }
    let drafted = drafted?.map_err(|e| match e.downcast_ref::<plan_draft::TooLong>() {
        Some(late) => (
            StatusCode::GATEWAY_TIMEOUT,
            Json(json!({ "error": late.to_string() })),
        ),
        None => internal(format!("{e:#}")),
    })?;
    // It is written: from here on nothing stops it.
    if draft.is_some_and(Draft::finish) {
        return Err(draft_stopped());
    }
    let drafted = crate::plan_draft::Drafted { images, ..drafted };
    plan_draft::record(&profile, &drafted, by, &s.agent.id().to_string(), started);
    keep_draft_time(s, &profile, &drafted, started).await;
    s.system("info", plan_draft::activity(&drafted, by));
    Ok(drafted)
}

/// Keeps how long `drafted`, asked for at `started`, took at its effort (see
/// [`crate::plan_draft::times`]); nothing for a model that takes no effort, or for a draft whose
/// last try ran past its bound.
async fn keep_draft_time(
    s: &Shared,
    profile: &crate::profile::Profile,
    drafted: &crate::plan_draft::Drafted,
    started: SystemTime,
) {
    if drafted.cut_off() {
        return;
    }
    let (Some(effort), Ok(took)) = (drafted.effort.clone(), started.elapsed()) else {
        return;
    };
    let path = profile.draft_times_path();
    let keep = move || crate::plan_draft::times::keep(&path, &effort, took);
    let kept = match tokio::task::spawn_blocking(keep).await {
        Ok(kept) => kept,
        Err(error) => Err(error.into()),
    };
    if let Err(error) = kept {
        s.system(
            "warn",
            format!("Couldn't keep how long a plan draft took: {error:#}"),
        );
    }
}

/// What a draft is written from, before its model is asked.
struct Gathered {
    profile: crate::profile::Profile,
    model: crate::factory::draft::DraftModel,
    images: Vec<crate::images::ImageRef>,
    request: crate::plan_draft::Request,
    available: crate::plan_draft::Available,
}

/// Checks `ask` and reads what its draft is written from (see [`draft_plan_attached`]). With
/// `related`, that includes the tracker's open issues.
async fn gather_for_draft(
    s: &Shared,
    ask: crate::plan_draft::Ask,
    for_peer: bool,
    attached: Vec<crate::attachments::AttachedText>,
    related: bool,
    read: Option<crate::tracker::IssueForDraft>,
) -> Result<Gathered, ApiError> {
    use crate::plan_draft;
    ask.validate().map_err(|e| bad_request(format!("{e:#}")))?;
    if !ask.attachments.is_empty() {
        return Err(bad_request(
            "attachments go only with a draft the owner asks for in the web UI's Plan box",
        ));
    }
    let profile = s.profile_now();
    let project = ask
        .project(&profile)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let provider = plan_draft::provider_for(&profile, ask.provider).map_err(|e| {
        (
            StatusCode::CONFLICT,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    let model = ask
        .pick_model(&profile, provider)
        .map_err(|error| bad_request(format!("{error:#}")))?;
    // The images sent with it go to the model that writes the plan, as other turns' do
    // (#1401): only once they keep to the limits, and only if that model takes them.
    let told = super::images::checked(&ask.images)?;
    if !told.is_empty() {
        super::images::learn_models(s, provider).await;
        super::images::here(s, provider, model.model())
            .map_err(|e| super::images::refused(format!("{e:#}")))?;
    }
    let model = model.with_images(crate::images::as_told(&ask.images, &told));
    // The peers say which hosts the project's repositories are on.
    s.agent.settle_peers().await;
    let peers = s.agent.peers();
    // An issue or work item it can't read is refused by its field, so the page says why there.
    let found = plan_draft::read_issue(&profile, &ask, project.as_ref(), &peers, read)
        .await
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("{e:#}"), "field": "issue" })),
            )
        })?;
    let squads = s.squads.lock().unwrap().clone();
    let recipients = crate::plan::Recipients::of(&s.agent, &profile);
    let linked = linked_clones(s, &profile);
    let open_issues = async {
        if related && !for_peer {
            plan_draft::open_issues(&profile).await
        } else {
            Vec::new()
        }
    };
    let planned_in = ask.planned_in(&profile, project.as_ref());
    let (mut available, open_issues) = tokio::join!(
        plan_draft::Available::of(
            &profile,
            s.agent.peers(),
            squads,
            recipients,
            &linked,
            planned_in.as_ref(),
        ),
        open_issues,
    );
    tell_kept_clones(s, &available.clones);
    // The plans running here that haven't started make the draft wait for none (#1593).
    let unstarted = s.starting.lock().unwrap().clone();
    available.read_overlaps(running_plans(s)).await;
    available.conventions.unstarted = unstarted;
    let offers = plan_draft::offers(&attached, &available.knowledge);
    let request = plan_draft::Request {
        project,
        for_peer,
        attached,
        offers,
        open_issues,
        ..ask.request_found(found)
    };
    Ok(Gathered {
        profile,
        model,
        images: told,
        request,
        available,
    })
}

/// Changes the profile's own model suggests to a plan (see [`crate::plan_improve`]), having
/// read its last run's results and timings if it ran: the run asked for, or else the newest
/// saved run of this very plan. Its progress goes out as `plan-draft` events. It changes
/// nothing: the owner accepts or rejects each suggestion on the page.
pub(super) async fn improve_plan(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<crate::plan_improve::Improved>, ApiError> {
    use crate::{plan_draft, plan_improve};
    let ask: plan_improve::Ask =
        serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    ask.validate().map_err(|e| bad_request(format!("{e:#}")))?;
    let _work = super::new_work(&s.agent, crate::agent::WorkKind::PlanDraft)?;
    let profile = s.profile_now();
    let provider = plan_draft::provider_for(&profile, ask.provider).map_err(|e| {
        (
            StatusCode::CONFLICT,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    let model = crate::factory::draft::DraftModel::pick(
        &profile.models(),
        provider,
        ask.model.as_deref(),
        ask.effort.as_deref(),
    )
    .map_err(|e| bad_request(format!("{e:#}")))?;
    let runs_dir = profile.runs_dir();
    let (asked, plan) = (ask.run.clone(), ask.plan.clone());
    let run = tokio::task::spawn_blocking(move || match asked {
        Some(id) => crate::runs::RunRecord::load(&runs_dir, &id).map(Some),
        None => Ok(plan_improve::last_run(&runs_dir, &plan)),
    })
    .await
    .map_err(internal)?
    .map_err(|e| bad_request(format!("{e:#}")))?;
    s.agent.settle_peers().await;
    let squads = s.squads.lock().unwrap().clone();
    let recipients = crate::plan::Recipients::of(&s.agent, &profile);
    let linked = linked_clones(&s, &profile);
    let project = crate::project::named_by(&profile, &Plan::parse_lines(&ask.plan).0);
    let available = plan_draft::Available::of(
        &profile,
        s.agent.peers(),
        squads,
        recipients,
        &linked,
        project.as_ref(),
    )
    .await;
    tell_kept_clones(&s, &available.clones);
    let (executor, own) = factory::executor_for(&s, provider).await?;
    let progress = |line: String| s.send(json!({ "type": "plan-draft", "progress": line }));
    let improved = plan_improve::improve(
        executor.as_ref(),
        model,
        &ask.plan,
        run.as_ref(),
        &available,
        &progress,
    )
    .await;
    if let Some(own) = own {
        own.stop().await;
    }
    let improved = improved.map_err(|e| internal(format!("{e:#}")))?;
    s.system(
        "info",
        plan_improve::activity(&improved, &factory::owner(&s)),
    );
    Ok(Json(improved))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{PlanCheck, replaces_as_sent, run_counts, warn_of_unknown_repos};

    /// Issue #4183: folders report acme/api, which the project names without a host, on two
    /// hosts. The plan check asks for its host, once: as an error where it decides the run's
    /// tracker, else as a warning.
    #[tokio::test]
    async fn the_plan_check_asks_a_project_for_the_host_of_a_repository_its_folders_report_on_two()
    {
        use crate::project::tests::{peer, save_shop};
        let dir = tempfile::tempdir().unwrap();
        let profile = crate::profile::Profile::open_in(dir.path(), "boss").unwrap();
        let mut check = PlanCheck::offline(&profile).unwrap();
        check.peers = vec![
            peer("pub", &[("api", "acme/api"), ("web", "acme/web")]),
            peer("ent", &[("api", "corp.ghe.com/acme/api")]),
        ];
        let work = "project: shop\napi @pub:api Add it\n";
        let off = format!("track: off\n{work}");
        // Its wait: #N is an issue of that tracker, so the start refuses it too.
        let waits = format!("wait: #9\n{off}");
        for (repos, text, error) in [
            (&["acme/api", "acme/web"], work, true),
            (&["acme/api", "acme/web"], off.as_str(), false),
            (&["acme/api", "acme/web"], waits.as_str(), true),
            (&["acme/web", "acme/api"], off.as_str(), false),
        ] {
            save_shop(&profile, repos, None);
            let plan = crate::plan::Plan::parse(text).unwrap();
            let problems = check.problems(text, &plan, false).await;
            let asked: Vec<_> = problems
                .iter()
                .filter(|p| p.message.contains("without its host"))
                .collect();
            assert_eq!(asked.len(), 1, "{text}: {problems:?}");
            assert_eq!(asked[0].error, error, "{text}");
            assert!(
                asked[0].message.starts_with(
                    "project shop names acme/api without its host, and acme/api is on \
                     corp.ghe.com and github.com: name the host in the project, as \
                     corp.ghe.com/acme/api or github.com/acme/api"
                ),
                "{}",
                asked[0].message
            );
        }
        save_shop(&profile, &["corp.ghe.com/acme/api", "acme/web"], None);
        let plan = crate::plan::Plan::parse(&off).unwrap();
        let problems = check.problems(&off, &plan, false).await;
        assert!(
            problems
                .iter()
                .all(|p| !p.message.contains("without its host")),
            "{problems:?}"
        );
    }

    /// Issue #4030: the check of an edited redraft warns of the parts it still lacks, whether or
    /// not the plan parses, and of none without the revision or once they are back.
    #[tokio::test]
    async fn the_plan_check_warns_of_what_a_redraft_dropped_until_the_plan_has_it_again() {
        let boss = crate::ui::images::tests::boss().await;
        let previous = "fix @w1:app Fix the parser\nreview after fix @w1:app Review the fix";
        let drafted = "fix @w1:app Fix the CSV parser";
        let revision = json!({ "previous": previous, "drafted": drafted, "note": "Mention CSV" });
        let edited = "fix @w1:app Fix how CSV is read";
        let broken = format!("{edited}\nmore after gone @w1:app Do more");
        for (text, revision, warned) in [
            (edited, &revision, true),
            (broken.as_str(), &revision, true),
            (previous, &revision, false),
            (edited, &json!(null), false),
        ] {
            let body = json!({ "text": text, "revision": revision });
            let (status, checked) = boss.post("/api/plans/check", body).await;
            assert_eq!(status, 200, "{checked}");
            let problems = checked["problems"].as_array().unwrap();
            let dropped: Vec<_> = problems
                .iter()
                .filter(|p| p["code"] == "dropped_part")
                .map(|p| (p["message"].as_str().unwrap(), p["error"].as_bool()))
                .collect();
            let expected = [("The redraft dropped step review.", Some(false))];
            assert_eq!(
                dropped,
                expected[..usize::from(warned)],
                "{text}: {checked}"
            );
        }
        boss.agent.shutdown().await;
    }

    /// A schedule waits for the offline peer that can tell its folder's repository, but not when
    /// no such peer is on the allowlist, nor past the guard's refusals.
    #[test]
    fn a_schedule_only_warns_of_a_repository_its_offline_peer_can_tell() {
        use crate::plan::{Plan, Problem, Recipients, SquadStore, awaits_offline_peer};
        use crate::trust::TrustStore;

        let mut trust = TrustStore::default();
        let away = json!({ "name": "away", "id": iroh::SecretKey::generate().public() });
        trust.peers.push(serde_json::from_value(away).unwrap());
        let recipients = Recipients::new(trust, Vec::new());
        let mut squads = SquadStore::default();
        squads.set("night", vec!["away".into()]).unwrap();
        squads.set("gone", vec!["stranger".into()]).unwrap();
        let errors = |text: &str| -> Vec<&'static str> {
            let plan = Plan::parse(text).unwrap();
            let mut problems = ["tracker_repo_unknown", "tracker_readers"].map(|code| Problem {
                step: None,
                claim: None,
                code: Some(code),
                error: true,
                info: false,
                details: Vec::new(),
                message: String::new(),
                fixes: Vec::new(),
            });
            let unknown: Vec<String> = plan.steps.iter().filter_map(|s| s.share.clone()).collect();
            warn_of_unknown_repos(&mut problems, &unknown, |folder| {
                awaits_offline_peer(&plan, folder, &[], &squads, &recipients)
            });
            let errors = problems.into_iter().filter(|p| p.error);
            errors.filter_map(|p| p.code).collect()
        };
        for text in ["do @away:app Work", "do #night:app Work"] {
            assert_eq!(errors(text), ["tracker_readers"], "{text}");
        }
        for text in [
            "do @stranger:app Work",
            "do #gone:app Work",
            "do @away:app Work\nmore @stranger:docs Work",
        ] {
            assert_eq!(
                errors(text),
                ["tracker_repo_unknown", "tracker_readers"],
                "{text}"
            );
        }
    }

    /// #3180: the health dashboard counts the last day's runs from the runs index, the same
    /// counts the scan of every run record gave: passed, failed and unclaimed, leaving out the
    /// older runs, and following a run saved after the index was built.
    #[test]
    fn the_health_dashboards_run_counts_from_the_runs_index_match_the_scans() {
        use std::collections::BTreeMap;

        use crate::evidence::{CheckResult, Evidence, EvidenceKind};
        use crate::plan::{Plan, StepState};
        use crate::runs::RunRecord;
        use crate::runs::index::RunIndex;

        let key = iroh::SecretKey::generate();
        let evidence = |passed: bool| {
            let mut e = Evidence::new(EvidenceKind::Task, "worker", key.public(), key.public(), 1);
            e.attempts = 1;
            e.checks.push(CheckResult {
                name: "test".into(),
                command: "cargo test".into(),
                exit_code: Some(if passed { 0 } else { 101 }),
                passed,
                fails_without_change: false,
                timed_out_to_ci: false,
                toolchain: None,
                millis: 1500,
                output: "ok".into(),
                cost: None,
            });
            e.sign("fixed", &key)
        };
        // A run started at `started`, with a claim its step proves (or not), or with none.
        let run = |id: &str, started: u64, claim: Option<bool>| {
            let text = match claim {
                Some(_) => "claim: C-1 tests pass\nimpl @worker verify=test claims=C-1 Fix it",
                None => "impl @worker Fix it",
            };
            let plan = Plan::parse(text).unwrap();
            let state = StepState::Done {
                peer: "worker".into(),
                output: "fixed".into(),
                evidence: Some(evidence(claim.unwrap_or(true))),
                verified: true,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            };
            let states = BTreeMap::from([("impl".to_owned(), state)]);
            let mut run = RunRecord::new(
                "boss",
                &key.public().to_string(),
                text,
                &plan,
                &states,
                started,
            );
            run.id = id.into();
            run.peer_ids
                .insert("worker".into(), key.public().to_string());
            run
        };
        let since = 1_000_000;
        let dir = tempfile::tempdir().unwrap();
        for (id, started, claim) in [
            ("run-1", since - 1, Some(true)),
            ("run-2", since, Some(true)),
            ("run-3", since + 10, Some(false)),
            ("run-4", since + 20, None),
            ("run-5", since + 30, Some(true)),
        ] {
            run(id, started, claim).save(dir.path()).unwrap();
        }
        let index = RunIndex::open(dir.path());
        let scanned = |dir: &std::path::Path| run_counts(&RunRecord::list(dir).unwrap(), since);
        let counts = run_counts(&index.runs(), since);
        assert_eq!(
            counts,
            json!({ "total": 4, "passed": 2, "failed": 1, "unclaimed": 1 })
        );
        assert_eq!(counts, scanned(dir.path()));

        run("run-6", since + 40, Some(false))
            .save(dir.path())
            .unwrap();
        let counts = run_counts(&index.runs(), since);
        assert_eq!(
            counts,
            json!({ "total": 5, "passed": 2, "failed": 2, "unclaimed": 1 })
        );
        assert_eq!(counts, scanned(dir.path()));
    }

    /// Issue #2890: where the plan names a peer by its shown-as name, the check reads it with
    /// the real name, and its Apply the conventions fix replaces the plan as the page sent it,
    /// which is the text the page compares before replacing it. Other edits stay as they are.
    #[test]
    fn apply_the_conventions_replaces_the_plan_as_sent_with_peers_shown_by_another_name() {
        let sent = "fix @Office 2:app Change it";
        let read = "fix @belton-devbox-office2:app Change it";
        let applied = "checks: ci\nfix #devboxes:app Change it";
        let check = |from: &str| {
            json!({ "ok": true, "problems": [{ "fixes": [
                { "label": "Set checks: ci",
                  "edits": [{ "do": "set_header", "header": "checks", "value": "ci" }] },
                { "label": "Apply the conventions",
                  "edits": [{ "do": "set_text", "from": from, "text": applied }] },
            ] }] })
        };
        let mut checked = check(read);
        replaces_as_sent(&mut checked, read, sent);
        assert_eq!(checked, check(sent));

        let mut same = check(sent);
        replaces_as_sent(&mut same, sent, sent);
        assert_eq!(same, check(sent));
    }
}
