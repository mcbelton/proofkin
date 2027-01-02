use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RetryPullRequest {
    pr: Option<String>,
    // A stopped step's card names its run, even if it failed before opening a PR.
    // Never redirect that request to another step now following the same PR.
    run: Option<String>,
}

fn pull_ask_error(error: anyhow::Error) -> ApiError {
    if error.is::<crate::pulls::retry::Refused>() {
        (
            StatusCode::CONFLICT,
            Json(json!({ "error": error.to_string() })),
        )
    } else {
        bad_request(format!("{error:#}"))
    }
}

pub(super) async fn retry_pull_request(
    State(s): State<AppState>,
    Json(ask): Json<RetryPullRequest>,
) -> Result<Json<Value>, ApiError> {
    use crate::pulls::retry::{Requested, request};
    let (run, message) = if let Some(run) = ask.run {
        let message = format!("Resumed run {run}.");
        (run, message)
    } else {
        let pr = ask
            .pr
            .as_deref()
            .ok_or_else(|| bad_request("give a pull request number or its HTTPS URL"))?;
        match request(&s.profile_now(), pr).map_err(pull_ask_error)? {
            Requested::Live(pull) => {
                return Ok(Json(json!({ "message": format!(
                    "Asked the pull request step for #{} to try again.", pull.number
                ) })));
            }
            Requested::Stopped { run, pull } => {
                let message = format!("Resumed run {run} for pull request #{}.", pull.number);
                (run, message)
            }
        }
    };
    let Json(mut started) =
        resume_run(State(s), Path(run), Json(crate::resume::Ask::default())).await?;
    started["message"] = json!(message);
    Ok(Json(started))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RunPullRequestCi {
    pr: String,
}

/// Run CI again on a pull request step's card (#1367): asks the live step following pull
/// request `pr` to start its CI again now, with an empty commit of its head's tree.
pub(super) async fn run_pull_request_ci(
    State(s): State<AppState>,
    Json(ask): Json<RunPullRequestCi>,
) -> Result<Json<Value>, ApiError> {
    let pull =
        crate::pulls::retry::request_ci(&s.profile_now(), &ask.pr).map_err(pull_ask_error)?;
    Ok(Json(json!({ "message": format!(
        "Asked the pull request step for #{} to run CI again.", pull.number
    ) })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AddressPullRequestReviews {
    pr: String,
    #[serde(default, deserialize_with = "given")]
    allow: Option<Vec<String>>,
    /// The owner's note to post first in a review thread a bot opened (#4455).
    #[serde(default, deserialize_with = "given")]
    reply: Option<crate::pulls::retry::ReviewReply>,
}

// Only an omitted field means an ordinary ask. In particular, don't treat null as one.
fn given<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

fn grant_review_round(
    profile: &Profile,
    asker: &plan_controls::OwnerAsker,
    pr: &str,
    allow: &[String],
    peers: &[crate::agent::PeerInfo],
) -> Result<crate::pulls::retry::PullRef, ApiError> {
    asker.require_owner("let a review round change .proofkin/ files with allow")?;
    crate::pulls::retry::request_reviews_with(profile, pr, allow, peers)
        .map_err(|error| bad_request(format!("{error:#}")))
}

/// Address review comments on a pull request step's card (#1388): asks the live step
/// following pull request `pr` to run a review round now on every open review thread its
/// rounds act on, the ones it declined included. With `reply`, it first posts the owner's note
/// in a review thread a bot opened, which hands that thread to the round (#4455).
pub(super) async fn address_pull_request_reviews(
    State(s): State<AppState>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    use axum::extract::FromRequest;

    let local = is_local_request(&s, &req);
    let caller = req.extensions().get::<sessions::Caller>().cloned();
    let Json(ask) = Json::<AddressPullRequestReviews>::from_request(req, &s)
        .await
        .map_err(|error| bad_request(error.body_text()))?;
    if let Some(reply) = ask.reply {
        let profile = s.info.profile.reload().map_err(internal)?;
        let asker = plan_controls::OwnerAsker::identify(&s, local, caller).await?;
        let owner = review_owner(&asker, &profile, "reply in a review thread as its owner")?;
        let allow = ask.allow.unwrap_or_default();
        let pull = crate::pulls::retry::reply_and_address(
            &profile, &s.agent, &ask.pr, reply, &allow, &owner,
        )
        .await
        .map_err(|error| bad_request(crate::redact::redact(&format!("{error:#}")).0))?;
        return Ok(Json(json!({ "message": format!(
            "Replied in the review thread, and asked the pull request step for #{} to address \
             its review comments.", pull.number
        ) })));
    }
    let pull = if let Some(allow) = ask.allow {
        let asker = plan_controls::OwnerAsker::identify(&s, local, caller).await?;
        grant_review_round(&s.profile_now(), &asker, &ask.pr, &allow, &s.agent.peers())?
    } else {
        crate::pulls::retry::request_address_reviews(&s.profile_now(), &ask.pr)
            .map_err(|error| bad_request(format!("{error:#}")))?
    };
    Ok(Json(json!({ "message": format!(
        "Asked the pull request step for #{} to address its review comments.", pull.number
    ) })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MarkHandled {
    pr: Option<String>,
    threads: Vec<crate::pulls::retry::SeenThread>,
    note: Option<String>,
}

/// The owner's name on a decision about review threads; only they may do such an `action`.
fn review_owner(
    asker: &plan_controls::OwnerAsker,
    profile: &Profile,
    action: &str,
) -> Result<String, ApiError> {
    let by = asker.require_owner(action)?;
    Ok(if by == "you" {
        profile
            .github_com_user()
            .unwrap_or_else(|| profile.name.clone())
    } else {
        by.clone()
    })
}

/// Like Address review comments, accepts `pr` in the body. It may instead be in
/// the query so the body names just the threads, each with the latest comment the owner saw
/// on it, and the optional note.
pub(super) async fn mark_handled(
    State(s): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    use axum::extract::FromRequest;

    let local = is_local_request(&s, &req);
    let caller = req.extensions().get::<sessions::Caller>().cloned();
    let profile = s.info.profile.reload().map_err(internal)?;
    let asker = plan_controls::OwnerAsker::identify(&s, local, caller).await?;
    let owner = review_owner(&asker, &profile, "mark review threads handled")?;
    let Json(ask) = Json::<MarkHandled>::from_request(req, &s)
        .await
        .map_err(|error| bad_request(error.body_text()))?;
    let pr = ask
        .pr
        .as_ref()
        .xor(query.get("pr"))
        .ok_or_else(|| bad_request("give one pull request number or HTTPS URL"))?;
    let count =
        crate::pulls::retry::mark_handled(&profile, &s.agent, pr, ask.threads, ask.note, &owner)
            .await
            .map_err(|error| bad_request(crate::redact::redact(&format!("{error:#}")).0))?;
    let noun = if count == 1 { "thread" } else { "threads" };
    Ok(Json(json!({
        "message": format!("Marked {count} review {noun} handled.")
    })))
}

/// Resumes evidence run `id`, which stopped (see [`crate::resume`]): a new run of its plan
/// that reuses the steps that finished there and runs the others, each failed step as the
/// body asks. Its steps show up as tasks; it answers as `POST /api/plans` does.
pub(super) async fn resume_run(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(ask): Json<crate::resume::Ask>,
) -> Result<Json<Value>, ApiError> {
    resume_run_for(&s, &id, &ask, None).await
}

/// [`resume_run`], for lead session `session` when one asked (see [`start_resumed`]).
pub(super) async fn resume_run_for(
    s: &AppState,
    id: &str,
    ask: &crate::resume::Ask,
    session: Option<&str>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let missing = || {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("there is no run {id}") })),
        )
    };
    crate::profile::validate_name(id).map_err(|_| missing())?;
    // A run still going has no record yet: it is saved when the run ends.
    let going = |why: String| (StatusCode::CONFLICT, Json(json!({ "error": why })));
    if let Some(why) = crate::resume::still_going(&profile.runs_in_progress_dir(), id) {
        return Err(going(why));
    }
    if !profile.runs_dir().join(id).join("run.json").is_file() {
        return Err(missing());
    }
    s.agent.settle_peers().await;
    let squads = s.squads.lock().unwrap().clone();
    let ready = crate::resume::start_with(&s.agent, &profile, squads, id, ask).map_err(|e| {
        // Another request may have started resuming it meanwhile.
        match crate::resume::still_going(&profile.runs_in_progress_dir(), id) {
            Some(why) => going(why),
            None => bad_request(format!("{e:#}")),
        }
    })?;
    let started = start_resumed(s, ready, session).map_err(going)?;
    Ok(Json(json!({
        "plan": started.plan,
        "steps": started.steps,
        "run": started.run,
    })))
}

/// Starts the run that resumes a stopped one (`ready`, see [`resume_run`]): its reused steps
/// show as they ended there, the others as they go. Refused if the stopped run is being
/// resumed already, or if the work it uses doesn't check out, verified anew under the start lock
/// (#4298). It carries the session keeping watch as its origin when the stopped run did, or when
/// lead session `session` asked for it and keeps watch (#1814), and where the stopped run was
/// started (`via`, #2435).
pub(super) fn start_resumed(
    s: &AppState,
    ready: crate::resume::ReadyResume,
    session: Option<&str>,
) -> Result<StartedPlan, String> {
    let active = s
        .agent
        .try_work(crate::agent::WorkKind::PlanRun)
        .map_err(|error| error.to_string())?;
    let crate::resume::ReadyResume {
        resumed,
        ready,
        recipients,
        work,
        automatic,
        pauses,
        carried,
        retries,
        ..
    } = ready;
    let earlier = resumed.earlier.id.clone();
    let earlier_plan = resumed.earlier.plan;
    let plan_id = s.next_task_id.fetch_add(1, Ordering::Relaxed);
    let ids: HashMap<String, u64> = resumed
        .plan
        .steps
        .iter()
        .map(|step| {
            let id = s.next_task_id.fetch_add(1, Ordering::Relaxed);
            (step.id.clone(), id)
        })
        .collect();
    let run = crate::runs::new_run_id();
    let by_watch = resumed.earlier.by_watch || develop::follow::started_by_watch(s, session);
    let mut progress = PlanProgress {
        run_id: run.clone(),
        text: resumed.earlier.plan_text.clone(),
        // Its reused steps' evidence falls within it.
        started: resumed.earlier.started_unix,
        plan: plan_id,
        steps: ids.clone(),
        tracked: resumed.tracked().cloned(),
        resumes: Some(crate::resume::Resuming {
            automatic: automatic.clone(),
            ..resumed.resuming()
        }),
        by_watch,
        // It holds what the run it resumes held (#2454).
        paused: pauses.now(),
        retries: retries.now(),
        via: resumed.earlier.via.clone(),
        ..PlanProgress::default()
    };
    for (step, state) in &resumed.finished {
        progress.step(step, state);
    }
    {
        // Kept before it starts, so the run isn't resumed twice at once.
        let _starting = s.resume_start.lock().unwrap();
        let profile = &s.info.profile;
        let dir = profile.runs_in_progress_dir();
        if let Some(why) = crate::resume::still_going(&dir, &earlier) {
            return Err(why);
        }
        if let Some(next) = RunRecord::list(&profile.runs_dir())
            .map_err(|error| error.to_string())?
            .into_iter()
            .find(|r| r.resumes.as_deref() == Some(earlier.as_str()))
        {
            return Err(format!(
                "run {earlier} was already resumed in run {}",
                next.id
            ));
        }
        if automatic.is_some()
            && (!crate::resume::automatic::pending(profile, &earlier)
                || profile
                    .reload()
                    .map_err(|e| e.to_string())?
                    .config
                    .auto_resume_off)
        {
            return Err(format!(
                "automatic resume of run {earlier} was turned off or taken over"
            ));
        }
        resumed
            .recheck(&profile.runs_dir())
            .map_err(|error| format!("{error:#}"))?;
        progress
            .keep(&dir)
            .map_err(|e| format!("Could not save the resumed run's checkpoint: {e}"))?;
        s.agent.run_kept();
        if let Err(e) = crate::resume::automatic::clear(profile, &earlier) {
            s.system(
                "warn",
                format!("Could not clear the pending automatic resume of run {earlier}: {e}"),
            );
        }
        if let Err(e) = crate::resume::queued::cancel(profile, &earlier) {
            s.system(
                "warn",
                format!("Could not clear the queued resume of run {earlier}: {e:#}"),
            );
        }
    }
    carried.report(&s.agent, &s.info.profile, &resumed.earlier, &run);
    if let Some(pause) = &carried.paused.plan {
        s.system(
            "task",
            format!(
                "Plan paused by {}, carried over from run {earlier}: it doesn't go on or merge \
                 until you resume it",
                pause.by
            ),
        );
    }
    let repos = project_repos(s, &resumed.plan);
    let peers = s.agent.peers();
    // The images of the plan it resumes, and of its steps that run again, go with it (#1401).
    let mut images = plan_images::carry(s, earlier_plan, plan_id, &ids, |step| {
        !resumed.finished.contains_key(step)
    });
    let profile = s.profile_now();
    let squads = s.squads.lock().unwrap().clone();
    let works = crate::tracker::work_repositories(&profile, &resumed.plan, &peers, &squads);
    // It waits for nothing: the run it resumes did.
    let plan_run = PlanRunView {
        title: crate::plan::waits::plan_title(&resumed.plan),
        p0_issue: crate::fix_main::hold::issue_of_plan(&profile, &resumed.plan, &works),
        ..PlanRunView::starting(s.clock.ms(), &[])
    };
    let mut views = Vec::with_capacity(resumed.plan.steps.len());
    for step in &resumed.plan.steps {
        let mut view = step_view_at(ids[&step.id], plan_id, step, None, s.clock.ms());
        view.shape = StepShape::in_plan(step, &resumed.plan, &repos);
        let prepared = ready.steps.iter().find(|r| r.id == step.id);
        let peer = plan_view::named_peer(step, &peers);
        view.card.choose(step, &resumed.plan, prepared, peer);
        view.plan_run = plan_run.clone();
        progress.show_continuation(&mut view, earlier_plan);
        view.images = images.remove(&step.id).unwrap_or_default();
        if let Some(state) = resumed.finished.get(&step.id) {
            apply_state(s, &mut view, state);
        }
        // Its cards show the holds it carries over at once, Release hold… with them (#2454).
        view.paused = StepPauses::of(&progress.paused, &step.id);
        views.push(view);
    }
    // Copy the earlier tasks before publishing the new plan can prune them.
    plan_start::carry_steps(s, &resumed, &mut views);
    s.add_tasks(&views);
    s.runs_changed();
    let (reused, runs) = (resumed.reused.len(), resumed.runs.len());
    develop::follow::follow_resumed(
        s,
        &earlier,
        plan_id,
        &run,
        automatic.as_ref().map(|a| a.message.as_str()),
    );
    let done = spawn_plan(
        s,
        resumed.plan,
        ready,
        recipients,
        work,
        progress,
        PlanStart::New(active),
    );
    if let Some(automatic) = automatic {
        s.system("task", automatic.message);
    } else {
        let plans = match earlier_plan {
            Some(earlier_plan) => format!(" (plan {earlier_plan}) in plan {plan_id}"),
            None => format!(" in plan {plan_id}"),
        };
        s.system(
            "task",
            format!(
                "Resuming run {earlier}{plans}: {reused} step{} reused, {runs} to run",
                if reused == 1 { "" } else { "s" },
            ),
        );
    }
    Ok(StartedPlan {
        plan: plan_id,
        run,
        steps: ids,
        images: Vec::new(),
        done,
    })
}

pub(super) enum PlanStart {
    New(crate::agent::Work),
    Restarted,
}

struct PlanLaunch {
    cancellation: RunCancellation,
    pauses: crate::plan::RunPauses,
    moves: crate::plan::RunMoves,
    order: crate::plan::RunOrder,
    saved: watch::Sender<Option<Result<PlanEnd, String>>>,
    start: PlanStart,
}

/// Registers Cancel for every unfinished step before its runner can finish any of them.
pub(super) fn spawn_plan(
    shared: &AppState,
    plan: Plan,
    ready: Plan,
    recipients: crate::plan::Recipients,
    work: Option<Arc<dyn crate::workiq::context::WorkContext>>,
    progress: PlanProgress,
    start: PlanStart,
) -> tokio::task::JoinHandle<crate::schedule::Outcome> {
    let cancellation = RunCancellation::default();
    // If the agent stopped while a cancellation's record was being saved, finish that
    // cancellation rather than starting any remaining work.
    if let Some((by, why)) = progress.finished.values().find_map(|state| match state {
        StepState::Cancelled { by, why, .. } => Some((by, why)),
        _ => None,
    }) {
        cancellation.request_with_reason(by, why.as_deref());
    }
    let (saved, wait_for_save) = watch::channel(None);
    // It stays paused as it was before a restart (#1035).
    let pauses = crate::plan::RunPauses::new(progress.paused.clone());
    // Its waits can be changed as soon as it is registered below, while its issues are still
    // set up: a run already kept for a restart keeps those changes too, until run_plan_here
    // takes over. One not kept yet doesn't go on after a restart, so it has none to keep.
    {
        let dir = shared.info.profile.runs_in_progress_dir();
        let kept = Mutex::new(progress.clone());
        pauses.set_keep(move |paused| {
            let mut kept = kept.lock().unwrap();
            if kept.paused != *paused && PlanProgress::path(&dir, kept.plan).is_file() {
                kept.paused = paused.clone();
                kept.save(&dir);
            }
        });
    }
    // And its steps stay where they were moved (#1050).
    let moves = crate::plan::RunMoves::new(progress.moves.clone());
    // And its priority and order as its owner set them, and its steps' places in line (#1839).
    let order = crate::plan::RunOrder::new(
        Some(progress.plan),
        plan.priority(),
        progress.started.saturating_mul(1000),
        progress.order.clone(),
    );
    let (repo, repos) = {
        let squads = shared.squads.lock().unwrap().clone();
        let peers = shared.agent.peers();
        let repo = crate::plan::work_repo(&plan, &peers, &squads)
            .map(|(_, slug)| slug.to_ascii_lowercase());
        let profile = shared.profile_now();
        let repos = crate::tracker::work_repositories(&profile, &plan, &peers, &squads);
        (repo, repos)
    };
    let wait_repo = crate::tracker::plans_repository(&shared.profile_now(), &plan, &repos)
        .ok()
        .flatten();
    // Start now and Start without waiting pass the start check even if another pause keeps
    // the first step from being sent before a restart. Clearing one overlap doesn't.
    let started_by_hand = progress.paused.released_waits.iter().any(|release| {
        use crate::audit::PlanWaitAction;
        matches!(
            release.action,
            PlanWaitAction::StartNow | PlanWaitAction::StartWithoutWaiting
        )
    });
    if progress.resumes.is_none()
        && progress.finished.is_empty()
        && progress.sent.is_empty()
        && !started_by_hand
    {
        shared.starting.lock().unwrap().insert(progress.plan);
    }
    let waiting = progress
        .paused
        .waits
        .iter()
        .map(|on| &on.wait)
        .filter(|wait| !progress.paused.cleared(wait));
    shared.plans.lock().unwrap().insert(
        progress.plan,
        PlanControl {
            pauses: pauses.clone(),
            moves: moves.clone(),
            plan: Arc::new(ready.clone()),
            steps: progress.steps.clone(),
            run: progress.run_id.clone(),
            resumes: progress.resumes.as_ref().map(|r| r.run.clone()),
            title: crate::plan::waits::plan_title(&plan),
            repo,
            changed: Arc::new(Mutex::new(
                progress
                    .finished
                    .iter()
                    .filter_map(|(step, state)| {
                        Some((step.clone(), crate::plan::waits::step_changed_files(state)?))
                    })
                    .collect(),
            )),
            written: Arc::new(plan.clone()),
            waits_for: plan_waits_for(waiting),
            wait_repo,
            order: order.clone(),
        },
    );
    {
        let mut running = shared.running.lock().unwrap();
        for (step, id) in &progress.steps {
            if !progress.finished.contains_key(step) {
                running.insert(
                    *id,
                    TaskControl::Plan {
                        cancellation: cancellation.clone(),
                        saved: wait_for_save.clone(),
                    },
                );
            }
        }
    }
    tokio::spawn(run_plan_here(
        shared.clone(),
        plan,
        ready,
        recipients,
        work,
        progress,
        PlanLaunch {
            cancellation,
            pauses,
            moves,
            order,
            saved,
            start,
        },
    ))
}

/// The plans `waits` waits for (its `wait: plan N` lines).
fn plan_waits_for<'a>(waits: impl IntoIterator<Item = &'a crate::plan::Wait>) -> Vec<u64> {
    waits
        .into_iter()
        .filter_map(|w| match w {
            crate::plan::Wait::Plan(n) => Some(*n),
            crate::plan::Wait::Issue(_) => None,
        })
        .collect()
}

/// Both launch and restart register the plan and run together in `spawn_plan`.
/// Snapshot them once for the schedule list, excluding plans already saving evidence.
pub(super) fn live_plan_ids(shared: &Shared) -> HashMap<String, u64> {
    shared
        .plans
        .lock()
        .unwrap()
        .iter()
        .map(|(&plan, control)| (control.run.clone(), plan))
        .collect()
}

/// The plans running here as other plans' waits and overlap warnings see them (#1094).
pub(super) fn running_plans(shared: &Shared) -> Vec<crate::plan::waits::Running> {
    let plans: Vec<(u64, PlanControl)> = shared
        .plans
        .lock()
        .unwrap()
        .iter()
        .map(|(id, control)| (*id, control.clone()))
        .collect();
    let tasks = shared.tasks.lock().unwrap();
    let mut running: Vec<_> = plans
        .into_iter()
        .map(|(plan, control)| {
            let mut changed = control.changed.lock().unwrap().clone();
            let left = plan_left(&control, &tasks);
            let mut pulls: Vec<u64> = Vec::new();
            let mut tracked: Vec<&crate::tracker::IssueRef> = Vec::new();
            for (step, id) in &control.steps {
                let task = tasks.iter().find(|t| t.id == *id);
                tracked.extend(task.and_then(|t| t.issue.as_ref()));
                tracked.extend(task.and_then(|t| t.plan_issue.as_ref()));
                let pull = task.and_then(|t| t.pull.as_ref());
                if let Some(pull) = pull {
                    // Its pull request's diff stands for what the step changes.
                    changed.entry(step.clone()).or_default();
                    pulls.push(pull.number);
                }
            }
            pulls.sort_unstable();
            pulls.dedup();
            let issues = plan_view::plan_issues(
                &control.written,
                control.wait_repo.as_deref(),
                tracked.into_iter(),
            );
            let mut files = crate::plan::waits::plan_files(&control.written, &changed);
            // A step that runs again, or that a sign-off still to be answered may run again, may
            // change what its text names too, beside what its commit changed before (#4172).
            let card = |step: &crate::plan::Step| {
                let id = control.steps.get(&step.id)?;
                tasks.iter().find(|t| t.id == *id)
            };
            let unended: Vec<&crate::plan::Step> = control
                .written
                .steps
                .iter()
                .filter(|step| {
                    card(step).is_some_and(|t| matches!(t.status, "waiting" | "running"))
                })
                .collect();
            let mut to_change = crate::plan::waits::PlanFiles::default();
            for step in &control.written.steps {
                let Some(task) = card(step).filter(|t| t.pull.is_none()) else {
                    continue;
                };
                let again = unended.iter().any(|left| {
                    left.id == step.id
                        || crate::plan::waits::may_run_again(&control.written, left, step)
                });
                if again && changed.contains_key(&step.id) {
                    files.add_step(step);
                }
                if again || task.retry.as_ref().is_some_and(|retry| retry.now) {
                    to_change.add_step(step);
                }
            }
            crate::plan::waits::Running {
                plan,
                run: control.run,
                resumes: control.resumes,
                title: control.title,
                repo: control.repo,
                files,
                to_change,
                pulls,
                waits_for: control.waits_for,
                issues,
                left,
            }
        })
        .collect();
    running.sort_by_key(|r| r.plan);
    running
}

/// What is left of the running plan of `control`, whose steps' cards are in `tasks`, once each
/// pull request it opened has merged and none of its steps left may change files (see
/// [`crate::plan::waits::Running::left`]).
fn plan_left(control: &PlanControl, tasks: &[TaskView]) -> Option<crate::plan::waits::Left> {
    let mut left = crate::plan::waits::Left::default();
    for step in &control.written.steps {
        let id = *control.steps.get(&step.id)?;
        let task = tasks.iter().find(|t| t.id == id)?;
        match task.status {
            "waiting" | "running" => {
                if crate::plan::waits::may_change_files(&control.written, step) {
                    return None;
                }
                left.steps.push(step.id.clone());
            }
            "done" if step.pr || task.pull.is_some() => {
                let seen = task.card.pull.as_ref();
                if seen.is_none_or(|pull| pull.state != plan_view::PullState::Merged) {
                    return None;
                }
                left.merged
                    .extend(task.pull.as_ref().map(|pull| pull.number));
            }
            "done" => {}
            _ => return None,
        }
    }
    left.merged.sort_unstable();
    left.merged.dedup();
    (!left.steps.is_empty()).then_some(left)
}

/// Takes plan `plan_id`, whose run has ended, out of the running plans, marked as ending
/// (#1763): its record is saved only once its tracking has finished on GitHub
/// ([`crate::tracker::Tracking::finish`], up to three minutes), and the mark returned is
/// dropped then. Marked before it leaves, so a `wait: plan N` check always knows it: running,
/// ending, then saved.
fn leave_running(shared: &Shared, plan_id: u64) -> Option<crate::plan::waits::EndingMark> {
    let mut plans = shared.plans.lock().unwrap();
    let control = plans.get(&plan_id)?;
    let mark = shared.ending.mark(crate::plan::waits::Running {
        plan: plan_id,
        run: control.run.clone(),
        resumes: control.resumes.clone(),
        title: control.title.clone(),
        ..Default::default()
    });
    plans.remove(&plan_id);
    Some(mark)
}

/// How often a waiting plan asks GitHub again about the issues it waits for.
const WAIT_POLL: Duration = Duration::from_secs(60);

/// Holds plan `plan_id` while its `wait:` lines aren't met (#1094): looks at what each waits
/// for when the plans here change and every [`WAIT_POLL`], has the card say where each is,
/// and lets the plan start once all are met, unless the check at its start (see
/// [`settle_waits`]) makes it wait for more first. `tracker` is the plans' tracker repository. The
/// plan view shows what it was started waiting for (`asked`, none for a run that resumes
/// another) and the waits added since, each with whether GitHub said its issue is open and
/// the plan here working on what it waits for (#1399). A wait the plan conventions added for an
/// overlap with a plan ends once nothing left of that plan may change files (#4172).
async fn watch_waits(
    shared: AppState,
    plan_id: u64,
    plan: Plan,
    tracker: Option<crate::repo_account::RepoRef>,
    pauses: crate::plan::RunPauses,
    asked: Vec<crate::plan::Wait>,
) {
    use crate::plan::waits::{self, Status};
    let repo = tracker.as_ref().map(|tracker| tracker.slug.clone());
    let runs_dir = shared.info.profile.runs_dir();
    let mut changes = pauses.subscribe();
    // The titles of the plans waited for that were seen running: one that just ended is
    // saved a moment later.
    let mut seen_running: HashMap<u64, String> = HashMap::new();
    let mut issues: HashMap<String, (std::time::Instant, Status)> = HashMap::new();
    // Whether GitHub last said each issue waited for is open.
    let mut open: HashMap<String, bool> = HashMap::new();
    // The conventions of its steps' folders: the shared docs they name make it wait for
    // nothing, so its waits don't name them (#2034).
    let linked = crate::plan::conventions::Linked::of_plan(&shared.profile_now(), &plan);
    loop {
        // Made before looking, so a change while it looks wakes it.
        let changed_tasks = shared.changed.notified();
        // A wait its owner cleared as not a real overlap holds it only until it is dropped
        // below (#2346).
        let (waiting, clearing) = {
            let paused = changes.borrow_and_update();
            let waiting: Vec<crate::plan::WaitOn> = paused
                .waits
                .iter()
                .filter(|on| !paused.cleared(&on.wait))
                .cloned()
                .collect();
            let clearing = waiting.len() < paused.waits.len();
            (waiting, clearing)
        };
        if waiting.is_empty() && !clearing {
            let is_open = |wait: &crate::plan::Wait| open.get(&wait.to_string()).copied();
            let lines = plan_view::wait_lines(&asked, &pauses.now(), is_open, |_| None);
            plan_view::show_waits(&shared, plan_id, &lines);
            // Nothing to wait for now; a wait added later wakes it.
            if changes.changed().await.is_err() {
                return;
            }
            continue;
        }
        let running = running_plans(&shared);
        for r in &running {
            seen_running.insert(r.plan, r.title.clone());
        }
        // The files that make it wait, which each wait names while it waits (#2034): those
        // known as it was added, else, for a plan, those both plans change now; never the
        // shared docs, which a Run after it's overlap may name too.
        let (peers, squads) = (shared.agent.peers(), shared.squads.lock().unwrap().clone());
        let mine = {
            let files = running.iter().find(|r| r.plan == plan_id).map_or_else(
                || waits::plan_files(&plan, &Default::default()),
                |r| r.files.clone(),
            );
            linked.waiting_files(&plan, &peers, &squads, &files)
        };
        let files_of = |on: &crate::plan::WaitOn| -> Vec<String> {
            if !on.files.is_empty() || !matches!(on.wait, crate::plan::Wait::Plan(_)) {
                return linked.waiting_named(&plan, &peers, &squads, &on.files);
            }
            waits::working_plan(&runs_dir, &running, &on.wait, repo.as_deref())
                .filter(|r| r.plan != plan_id)
                .map(|r| waits::both_change(&mine, r))
                .unwrap_or_default()
        };
        let mut seen = Vec::new();
        for on in &waiting {
            let status = match &on.wait {
                crate::plan::Wait::Plan(n) => {
                    let was_running = seen_running.get(n).map(String::as_str);
                    let ending = &shared.ending;
                    waits::plan_wait_status(&runs_dir, &running, ending, on, *n, was_running)
                }
                crate::plan::Wait::Issue(issue) => match issues.get(&on.wait.to_string()) {
                    Some((at, status)) if at.elapsed() < WAIT_POLL => status.clone(),
                    _ => {
                        let (status, is_open) =
                            issue_wait_status(&shared, issue, tracker.as_ref()).await;
                        if let Some(is_open) = is_open {
                            open.insert(on.wait.to_string(), is_open);
                        }
                        let at = std::time::Instant::now();
                        issues.insert(on.wait.to_string(), (at, status.clone()));
                        status
                    }
                },
            };
            seen.push((on.wait.clone(), status.naming(&files_of(on))));
        }
        let SettledWaits {
            met,
            blocked,
            paused,
            ..
        } = Box::pin(settle_waits(
            &shared,
            plan_id,
            &plan,
            &pauses,
            repo.as_deref(),
            seen,
        ))
        .await;
        for text in blocked {
            shared.system("warn", format!("Plan {plan_id} isn't started: {text}"));
        }
        let (settled, done): (Vec<_>, Vec<_>) = met
            .iter()
            .partition(|wait| paused.settled_by(wait).is_some());
        let settled = settled
            .into_iter()
            .filter_map(|wait| Some((wait, paused.settled_by(wait)?)));
        if !paused.waits.is_empty() {
            // The plan it waited for goes on, so nothing else says that this wait is over.
            for (wait, why) in settled {
                shared.system(
                    "info",
                    format!("Plan {plan_id} no longer waits for {wait}: {why}"),
                );
            }
        } else if !met.is_empty() {
            let mut why: Vec<String> = Vec::new();
            if !done.is_empty() {
                let done: Vec<String> = done.iter().map(ToString::to_string).collect();
                why.push(format!("{} is done", done.join(" and ")));
            }
            why.extend(settled.map(|(_, why)| why.to_owned()));
            shared.system(
                "info",
                format!("Plan {plan_id} starts: {}", why.join(". Also, ")),
            );
        }
        let going = pauses.waits();
        // The plans here working on what it still waits for, as the plan view shows them.
        let working: Vec<(crate::plan::Wait, waits::Running)> = going
            .iter()
            .filter_map(|on| {
                let r = waits::working_plan(&runs_dir, &running, &on.wait, repo.as_deref())?;
                (r.plan != plan_id).then(|| (on.wait.clone(), r.clone()))
            })
            .collect();
        let paused = pauses.now();
        let following = |on: &crate::plan::WaitOn| {
            !on.blocked && (!on.files.is_empty() || matches!(on.wait, crate::plan::Wait::Issue(_)))
        };
        let followed = going.iter().any(following).then(|| {
            let profile = shared.profile_now();
            let host = tracker
                .as_ref()
                .map(|tracker| tracker.host.clone())
                .or_else(|| profile.github_host())
                .unwrap_or_else(|| "github.com".into());
            // Before the lists: a run that settles in between has its resume in them.
            let settling = shared.settling.now();
            let lists = shared.run_lists.now(&profile);
            (profile, host, settling, lists)
        });
        let lines = {
            let tasks = shared.tasks.lock().unwrap();
            let is_open = |wait: &crate::plan::Wait| open.get(&wait.to_string()).copied();
            let by = |wait: &crate::plan::Wait| {
                let (_, r) = working.iter().find(|(on, _)| on == wait)?;
                Some(plan_view::plan_seen(r, &tasks))
            };
            let mut lines = plan_view::wait_lines(&asked, &paused, is_open, by);
            if let Some((profile, host, settling, lists)) = followed {
                let frozen = profile.config.plan_merge_freeze.is_some();
                let ended: Vec<u64> = settling.iter().map(|r| r.plan).collect();
                let coming = |id: &str| {
                    settling.iter().any(|r| r.run == id)
                        || (!profile.config.auto_resume_off
                            && lists.auto_resumes.iter().any(|a| a.run == id))
                        || matches!(crate::resume::queued::queued(&profile, id), Ok(Some(_)))
                };
                let resumes = |id: &str| lists.goes_on(id, coming);
                for line in &mut lines {
                    if !going.iter().any(|on| on.wait == line.wait && following(on)) {
                        continue;
                    }
                    plan_view::follow_work(
                        line,
                        plan_id,
                        &host,
                        repo.as_deref(),
                        &tasks,
                        &running,
                        frozen,
                        &ended,
                        resumes,
                    );
                }
            }
            lines
        };
        plan_view::show_waits(&shared, plan_id, &lines);
        // A plan waited for, or one working on what it waits for, shows its progress as it
        // goes.
        let follows_plans = going.iter().any(|w| {
            !w.blocked && (!w.files.is_empty() || matches!(w.wait, crate::plan::Wait::Plan(_)))
        }) || !working.is_empty()
            || lines.iter().any(|line| line.work.is_some());
        // Its own change above wakes it once more; that look changes nothing.
        let tasks_changed = async {
            if follows_plans {
                changed_tasks.await;
                // A plan ends with a burst of changes: look once they settle.
                tokio::time::sleep(Duration::from_millis(300)).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            () = tokio::time::sleep(WAIT_POLL) => {}
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            () = tasks_changed => {}
        }
    }
}

/// Ends the watch (`watcher`) over the waits of plan `plan_id`, whose run has ended, and has its
/// cards say how each wait ended: the plan may end before the watch shows the last of it
/// (#4172). Called while the plan is still among those running, as [`plan_view::show_waits`]
/// finds its cards there.
async fn end_watch(
    shared: &Shared,
    plan_id: u64,
    watcher: tokio::task::JoinHandle<()>,
    asked: &[crate::plan::Wait],
    pauses: &crate::plan::RunPauses,
) {
    watcher.abort();
    let _ = watcher.await;
    plan_view::show_last_waits(shared, plan_id, asked, &pauses.now());
}

/// Where a wait for `issue` (in the plans' tracker repository `tracker`) is, as GitHub says on
/// its host, and whether GitHub said it's open.
async fn issue_wait_status(
    shared: &Shared,
    issue: &crate::plan::NamedIssue,
    tracker: Option<&crate::repo_account::RepoRef>,
) -> (crate::plan::waits::Status, Option<bool>) {
    use crate::plan::waits::{self, Status};
    let Some(repo) = issue
        .repo()
        .or(tracker.map(|tracker| tracker.slug.as_str()))
    else {
        let why = format!("Waiting for you: {issue} needs the plans' tracker repository");
        return (Status::Blocked(why), None);
    };
    let profile = shared.profile_now();
    let cli = crate::repo_account::Cli::gh();
    let seen = match crate::tracker::wait_credentials(&profile, tracker, repo, &cli).await {
        Ok(creds) => {
            let api = crate::tracker::GhApi::new(creds);
            waits::read_issue(&api, repo, issue.number()).await
        }
        Err(e) => Err(e),
    };
    let open = match &seen {
        Ok(Some(seen)) => Some(seen.open),
        _ => None,
    };
    (waits::issue_status(issue, repo, seen), open)
}

/// The running plans (not plan `this`) and the open pull requests of its repository (not
/// `this` plan's own) that change the files `plan`'s steps change (#1094, #1171): once
/// running, its steps' commits and its open pull requests' diffs in place of what their text
/// names. The plan can wait for a pull request only in the plans' tracker repository,
/// `tracker_repo`.
pub(super) async fn plan_overlaps(
    shared: &Shared,
    plan: &Plan,
    this: Option<u64>,
    tracker_repo: Option<&str>,
) -> Vec<crate::plan::Overlap> {
    let all = running_plans(shared);
    let mine = all.iter().find(|r| Some(r.plan) == this);
    let mut files = match mine {
        Some(mine) => mine.files.clone(),
        None => crate::plan::waits::plan_files(plan, &Default::default()),
    };
    let own: Vec<u64> = mine.map(|m| m.pulls.clone()).unwrap_or_default();
    if files.files.is_empty() && own.is_empty() {
        return Vec::new();
    }
    let work = {
        let squads = shared.squads.lock().unwrap().clone();
        crate::plan::work_repo(plan, &shared.agent.peers(), &squads)
            .map(|(host, slug)| (host.to_owned(), slug.to_owned()))
    };
    let running: Vec<_> = all
        .into_iter()
        .filter(|r| {
            Some(r.plan) != this
                && match (&r.repo, &work) {
                    (Some(theirs), Some((_, mine))) => theirs.eq_ignore_ascii_case(mine),
                    _ => true,
                }
        })
        .collect();
    let mut pulls = match &work {
        Some((host, slug)) => open_pulls_of(shared, host, slug).await,
        None => Vec::new(),
    };
    // Its own pull requests are what it changes, not an overlap.
    for pull in pulls.iter().filter(|p| own.contains(&p.number)) {
        files.add_sure(&pull.files);
    }
    pulls.retain(|p| !own.contains(&p.number));
    // The pull requests it takes over aren't overlaps either: it makes no wait for them (#2529).
    if let Some((_, slug)) = &work {
        pulls.retain(|p| !plan.supersedes_pull(slug, p.number));
    }
    let waitable = matches!(
        (&work, tracker_repo),
        (Some((_, slug)), Some(repo)) if slug.eq_ignore_ascii_case(repo)
    );
    let mut found = crate::plan::waits::overlaps(&files, &plan.waits, &running, &pulls, waitable);
    if let Some((host, slug)) = &work {
        let named = |o: &&mut crate::plan::Overlap| o.pull.is_some() || !o.diffs.is_empty();
        for overlap in found.iter_mut().filter(named) {
            overlap.repo = Some(crate::plan::waits::repo_key(host, slug));
        }
    }
    found
}

/// The check at the start of plan `plan_id` (#1593), which it reaches before its first step is
/// sent: all it waited for is done, or it waits for nothing. Where the plan conventions of its
/// steps' folders say `wait: overlapping`, it waits for the plans running here that started
/// before it and the open pull requests that change the same files (see
/// [`crate::plan::conventions::Linked::overlap_waits`]), as for its `wait:` lines: its card
/// says what it waits for, and **Start without waiting** starts it anyway. Plans that reach their
/// start at once start by priority, then the order their owner set by hand, then the one started
/// first (#1839): it waits as well for those of them ahead of it (see [`plans_ahead`]), which
/// start first. It doesn't wait again for what its owner cleared as not a real overlap, unless
/// they share another file now (#2346). With nothing to wait for, it has started, and holds the
/// plans that reach their start after it. The checks run one at a time, holding
/// [`Shared::starting`]: two checked at once would each see the other as not started, and both
/// would start. `repo` is the plans' tracker repository. Gives what it found the plan must wait
/// for, those it waited for already too. A plan that waits for something now hasn't reached its
/// start: its watch checks it once that is over (see [`settle_waits`]).
pub(super) async fn check_start(
    shared: &Shared,
    plan_id: u64,
    plan: &Plan,
    pauses: &crate::plan::RunPauses,
    repo: Option<&str>,
) -> Vec<crate::plan::Wait> {
    settle_waits(shared, plan_id, plan, pauses, repo, Vec::new())
        .await
        .found
}

/// What [`settle_waits`] did.
struct SettledWaits {
    /// What the check at the plan's start found it must wait for.
    found: Vec<crate::plan::Wait>,
    /// The waits that ended.
    met: Vec<crate::plan::Wait>,
    /// Why it newly waits for its owner.
    blocked: Vec<String>,
    /// What holds the plan after it.
    paused: crate::plan::Paused,
}

/// Takes in where the waits of plan `plan_id` are, as its watch `seen` them, and starts the plan
/// if that ends the last of them and the check at its start (see [`check_start`]) finds nothing
/// more to wait for. All of it is one change under [`Shared::starting`], which its owner's
/// changes to its waits take too (#4172): what the watch saw may be out of date by then. A wait
/// for an overlap ends early only if it still is one and nothing left of the other plan may
/// change files now, and a plan with a wait left hasn't started. The waits the check finds are
/// added before those that are over are dropped, so the plan is held throughout (#1593).
async fn settle_waits(
    shared: &Shared,
    plan_id: u64,
    plan: &Plan,
    pauses: &crate::plan::RunPauses,
    repo: Option<&str>,
    mut seen: Vec<(crate::plan::Wait, crate::plan::waits::Status)>,
) -> SettledWaits {
    use crate::plan::waits::{self, Status};
    // Whether each wait it has now, but those its owner cleared (#2346), is over.
    let all_over = |seen: &[(crate::plan::Wait, Status)]| {
        let paused = pauses.now();
        let mut waits = paused.waits.iter().filter(|on| !paused.cleared(&on.wait));
        waits.all(|on| {
            seen.iter().any(|(wait, status)| {
                *wait == on.wait
                    && match status {
                        Status::Settled(_) => on.is_overlap(),
                        status => status.over(),
                    }
            })
        })
    };
    let ready = shared.starting.lock().unwrap().contains(&plan_id) && all_over(&seen);
    let mut check = None;
    if ready {
        let profile = shared.profile_now();
        let peers = shared.agent.peers();
        let squads = shared.squads.lock().unwrap().clone();
        let mut linked = crate::plan::conventions::Linked::of_plan(&profile, plan);
        if linked.waits_on_overlap(plan, &peers, &squads) {
            linked.read_pulls(&profile).await;
            check = Some((linked, peers, squads));
        }
    }
    // What it saw met, or blocked, the waits it dropped and those the check finds are kept with
    // the run before a restart (#1800).
    let _section = Box::pin(shared.agent.run_section()).await;
    let mut starting = shared.starting.lock().unwrap();
    let running = running_plans(shared);
    let runs_dir = shared.info.profile.runs_dir();
    seen.retain_mut(|(wait, status)| match status {
        Status::Settled(why) => match waits::overlap_settled(&runs_dir, &running, wait) {
            Some(now) => {
                *why = now;
                true
            }
            None => false,
        },
        _ => true,
    });
    // Its owner may have started it without waiting meanwhile.
    let unstarted = starting.contains(&plan_id);
    let reaches = ready && unstarted && all_over(&seen);
    // What it must wait for, and of that what it didn't wait for yet: another check of it may
    // have added some already.
    let (mut found, mut added) = (Vec::new(), Vec::new());
    if reaches && let Some((mut linked, peers, squads)) = check {
        // The plans that reach their start now too and start before it go first (#1839): it
        // waits for those that change the same files, as for those that started before it.
        let ahead = plans_ahead(shared, plan_id, &starting, &running);
        linked.running = running;
        linked.unstarted = starting
            .iter()
            .filter(|n| !ahead.contains(n))
            .copied()
            .collect();
        let waiting: BTreeMap<u64, Vec<u64>> = shared
            .plans
            .lock()
            .unwrap()
            .iter()
            .map(|(id, control)| (*id, control.waits_for.clone()))
            .collect();
        for on in linked.overlap_waits_naming(plan, Some(plan_id), &peers, &squads, repo) {
            let wait = on.wait.clone();
            // A wait for a plan that waits for this one would never end.
            if matches!(wait, crate::plan::Wait::Plan(n)
                if waits::waits_through(&waiting, n, plan_id))
            {
                continue;
            }
            // Nor does it wait again for what its owner said is not a real overlap, unless it
            // shares another file with it now (#2346).
            if pauses.clears(&on) {
                continue;
            }
            if pauses.wait_for(on) {
                added.push(wait.clone());
            }
            found.push(wait);
        }
    }
    let (met, blocked) = pauses.saw(seen);
    // Not a real overlap already announced the release with its actor and source. The last wait
    // of a plan that isn't checked yet holds it until the next look, which checks it.
    let held = {
        let paused = pauses.now();
        paused.waits.iter().any(|on| !paused.cleared(&on.wait))
    };
    if reaches || !unstarted || held {
        pauses.drop_cleared();
    }
    let paused = pauses.now();
    if reaches && paused.waits.is_empty() {
        starting.remove(&plan_id);
    }
    // A plan whose overlap no longer holds this one still runs, and may wait for this one now
    // (#4172).
    let over = plan_waits_for(
        met.iter()
            .filter(|wait| !paused.waits.iter().any(|on| on.wait == **wait)),
    );
    if let Some(control) = shared.plans.lock().unwrap().get_mut(&plan_id) {
        control.waits_for.extend(plan_waits_for(&added));
        control.waits_for.retain(|n| !over.contains(n));
    }
    drop(starting);
    if !added.is_empty() {
        let names: Vec<String> = added.iter().map(ToString::to_string).collect();
        shared.system(
            "info",
            format!(
                "Plan {plan_id} doesn't start yet: it changes the same files as {} (wait: \
                 overlapping)",
                names.join(" and ")
            ),
        );
    }
    SettledWaits {
        found,
        met,
        blocked,
        paused,
    }
}

/// The plans of `starting`, those that haven't started, that start before plan `plan_id` and
/// reach their start now too (#1839): ahead of it by priority, then the order their owner set by
/// hand, then the one started first; not paused, and waiting for nothing but plans that are
/// done, or whose overlap is over (#4172), as `running` (the plans running here) and the saved
/// runs say.
fn plans_ahead(
    shared: &Shared,
    plan_id: u64,
    starting: &BTreeSet<u64>,
    running: &[crate::plan::waits::Running],
) -> BTreeSet<u64> {
    let waiting: Vec<(u64, PlanControl)> = {
        let plans = shared.plans.lock().unwrap();
        starting
            .iter()
            .filter_map(|n| Some((*n, plans.get(n)?.clone())))
            .collect()
    };
    let Some((_, me)) = waiting.iter().find(|(n, _)| *n == plan_id) else {
        return BTreeSet::new();
    };
    let runs_dir = shared.info.profile.runs_dir();
    let over = |on: &crate::plan::WaitOn| match on.wait {
        crate::plan::Wait::Plan(n) => {
            let ending = &shared.ending;
            crate::plan::waits::plan_wait_status(&runs_dir, running, ending, on, n, None).over()
        }
        crate::plan::Wait::Issue(_) => false,
    };
    waiting
        .iter()
        .filter(|(n, control)| {
            *n != plan_id
                && control.order.starts_before(&me.order)
                && !control.pauses.plan_paused()
                && control.pauses.waits().iter().all(over)
        })
        .map(|(n, _)| *n)
        .collect()
}

/// The open pull requests of `slug` on `host`, if the profile is signed in there; none when
/// GitHub can't be asked (the overlap warning is a hint).
async fn open_pulls_of(
    shared: &Shared,
    host: &str,
    slug: &str,
) -> Vec<crate::plan::waits::OpenPull> {
    let Ok(creds) = shared.profile_now().github() else {
        return Vec::new();
    };
    if !creds.host.eq_ignore_ascii_case(host) {
        return Vec::new();
    }
    let api = crate::tracker::GhApi::new(creds);
    tokio::time::timeout(
        Duration::from_secs(20),
        crate::plan::waits::open_pulls(&api, slug),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or_default()
}

/// A fresh retry of a release's stopped bump isn't the original release checkpoint: its sign-off
/// must not fall through to ordinary model delegation. The release still takes care of its
/// failed CI, so its pull request gets no model round for it (#4743).
fn keep_to_the_release(ready: &mut Plan, progress: &PlanProgress) {
    if progress.via.as_deref() == Some(release_flow::VIA) && progress.release_bump.is_none() {
        ready.delegate_off = true;
        for step in ready.steps.iter_mut().filter(|step| step.pr) {
            step.ci_off = true;
        }
    }
}

/// `plan` as the check at its start takes it (see [`check_start`]). One Fix main first started
/// never waits for overlapping work (#4938), also once a wait it kept, such as one for a
/// release's issue, is over: its text can't say `wait: off` beside that wait.
fn plan_at_start(plan: &Plan, via: Option<&str>) -> Plan {
    let mut plan = plan.clone();
    plan.wait_off |= via == Some(crate::fix_main::VIA);
    plan
}

/// How long a run that goes on after a restart waits for its peers to connect again
/// before its steps that didn't start yet are sent.
const RESUME_WAIT: Duration = Duration::from_secs(30);

/// Runs a plan here: started now (`plan` as written, `ready` prepared to run), or going
/// on after a restart. Its steps show as tasks, it is kept
/// for a restart as it goes, and when it ends its run is saved.
async fn run_plan_here(
    shared: AppState,
    plan: Plan,
    mut ready: Plan,
    recipients: crate::plan::Recipients,
    work: Option<Arc<dyn crate::workiq::context::WorkContext>>,
    progress: PlanProgress,
    launch: PlanLaunch,
) -> crate::schedule::Outcome {
    let PlanLaunch {
        cancellation,
        pauses,
        moves,
        order,
        saved,
        start,
    } = launch;
    // It holds this agent busy while its start posts to GitHub and saves what it is kept with
    // for a restart, and from then on only while it does something else a restart would cut
    // short: it goes on after a restart (#1800, see [`crate::plan::run_plan_reporting`]).
    let (starting, restarted) = match start {
        PlanStart::New(active) => (active, false),
        PlanStart::Restarted => (
            shared
                .agent
                .work_in_progress(crate::agent::WorkKind::PlanRun)
                .await,
            true,
        ),
    };
    let _awake = shared.agent.plan_in_progress();
    let dir = shared.info.profile.runs_in_progress_dir();
    let (run_id, text, started, plan_id) = (
        progress.run_id.clone(),
        progress.text.clone(),
        progress.started,
        progress.plan,
    );
    let step_ids = progress.steps.clone();
    let by_watch = progress.by_watch;
    let via = progress.via.clone();
    let schedule = progress.schedule.clone();
    let release = via.as_deref() == Some(release_flow::VIA) || progress.release_bump.is_some();
    keep_to_the_release(&mut ready, &progress);
    let squads = shared.squads.lock().unwrap().clone();
    let resuming = progress.resumes.clone();
    // Tracked runs get their issues before their steps start; one that goes on after a
    // restart takes up the issues it had, and one that resumes a stopped run takes up
    // that run's (an untracked one resumes untracked).
    let profile = shared.profile_now();
    let runs_dir = shared.info.profile.runs_dir();
    let earlier = resuming
        .as_ref()
        .and_then(|r| RunRecord::load(&runs_dir, &r.run).ok());
    // What its plan record on GitHub says beyond the plan's steps.
    let repos = crate::tracker::work_repositories(&profile, &plan, &shared.agent.peers(), &squads);
    let info = crate::tracker::PlanInfo {
        plan: Some(plan_id),
        text: Some(text.clone()),
        started: Some(started),
        resumes: resuming.as_ref().map(|r| crate::tracker::Resumed {
            run: r.run.clone(),
            plan: earlier.as_ref().and_then(|e| e.plan),
            reused: r.reused.clone(),
        }),
        ended: progress.finished.clone(),
        paused: pauses.now().pauses_only(),
        repos,
        runs: Some(runs_dir.clone()),
    };
    let mut tracking_problem = None;
    // The privacy guard refused it as it started or resumed: none of its steps runs (#2197).
    let refuse = |err: &anyhow::Error| {
        let refused = crate::tracker::refused(err)?;
        shared.system("warn", format!("The run was refused: {refused}"));
        cancellation.request(crate::tracker::REFUSED_BY);
        Some(())
    };
    let tracking = if restarted {
        match &progress.tracked {
            Some(tracked) => {
                match crate::tracker::resume(
                    &profile,
                    &plan,
                    &run_id,
                    shared.agent.name(),
                    tracked,
                    &info,
                )
                .await
                {
                    Ok(tracking) => tracking,
                    Err(err) if refuse(&err).is_some() => None,
                    Err(err) => {
                        let problem = format!("The run's issues aren't followed any more: {err:#}");
                        shared.system("warn", problem.clone());
                        tracking_problem = Some(problem);
                        None
                    }
                }
            }
            None => None,
        }
    } else if resuming.is_some() {
        match &progress.tracked {
            Some(tracked) => {
                let labelled = crate::plan::with_result_labels(&plan, &progress.resume().finished);
                match crate::tracker::take_up(
                    &profile,
                    &labelled,
                    &run_id,
                    shared.agent.name(),
                    tracked,
                    &info,
                )
                .await
                {
                    Ok(tracking) => tracking,
                    Err(err) if refuse(&err).is_some() => None,
                    Err(err) => {
                        let problem = format!("The run's issues aren't taken up: {err:#}");
                        shared.system("warn", problem.clone());
                        tracking_problem = Some(problem);
                        None
                    }
                }
            }
            None => None,
        }
    } else {
        match crate::tracker::start(&profile, &plan, &run_id, shared.agent.name(), &info).await {
            Ok(tracking) => tracking,
            Err(e) if refuse(&e).is_some() => None,
            Err(e) => {
                shared.system("warn", format!("The run isn't tracked: {e:#}"));
                None
            }
        }
    };
    if let Some(t) = &tracking {
        t.hold_with(&shared.agent);
        if !restarted {
            show_tracked(&shared, &step_ids, &t.tracked, 0);
        }
    }
    // Steps that ended before a restart, or in the run this one resumes, were shown and
    // tracked then: until a sign-off has one done again.
    let mut ended_before: std::collections::HashSet<String> =
        progress.finished.keys().cloned().collect();
    let resume = progress.resume();
    // Its failed steps tried again now, and the work its timeouts cut short (#2962).
    let retries = crate::plan::RunRetries::new(progress.retries.clone());
    shared
        .run_retries
        .lock()
        .unwrap()
        .insert(run_id.clone(), retries.clone());
    let work_log = match (&resuming, &earlier) {
        (Some(r), Some(earlier)) => {
            crate::plan::WorkLog::with(crate::resume::reused_workiq(&runs_dir, earlier, &r.reused))
        }
        _ => crate::plan::WorkLog::default(),
    };
    let progress = Arc::new(Mutex::new(PlanProgress {
        tracked: tracking
            .as_ref()
            .map(|t| t.tracked.clone())
            .or(progress.tracked.clone().filter(|_| restarted)),
        running: Default::default(),
        ..progress
    }));
    // Each pause and resume is kept with the run, shown on its steps' cards and told to
    // its plan record (#1035), and to the session keeping watch (#1814). This first keeps the
    // run as it is now, with the changes made to its waits while its issues were set up.
    {
        let (kept, dir, steps) = (progress.clone(), dir.clone(), step_ids.clone());
        let notice = tracking.as_ref().map(crate::tracker::Tracking::pauses);
        let weak = Arc::downgrade(&shared);
        let watched = run_id.clone();
        let keep = move |paused: &crate::plan::Paused| {
            {
                let mut kept = kept.lock().unwrap();
                kept.paused = paused.clone();
                kept.save(&dir);
            }
            if let Some(shared) = weak.upgrade() {
                show_pauses(&shared, &steps, paused);
                plan_controls::show_actions(&shared, plan_id);
                develop::follow::pauses_changed(&shared, &watched, plan_id, paused);
            }
            if let Some(notice) = &notice {
                // The plan record says what its owner paused; waits and overlaps are the card's.
                notice.paused(&paused.pauses_only());
            }
        };
        pauses.set_keep(keep);
    }
    // What ended while the agent was away holds no overlap its card still shows (#5226).
    if restarted {
        plan_overlaps::drop_ended_since_restart(&shared, plan_id);
    }
    // A run that goes on after a restart shows again what happens next to its failed steps.
    queued_resume::show_retries(&shared, &run_id);
    // The step issues its tracking makes after the run started (GitHub's limit held them
    // back) are kept for a restart as they are made, with those still to make (#1695): the
    // run that goes on takes them up, and makes the others.
    if let Some(t) = &tracking {
        let (kept, dir) = (progress.clone(), dir.clone());
        t.set_keep(move |tracked: &crate::tracker::TrackedRun| {
            let mut kept = kept.lock().unwrap();
            if kept.tracked.as_ref() != Some(tracked) {
                kept.tracked = Some(tracked.clone());
                kept.save(&dir);
            }
        });
    }
    // Each move is kept with the run, and shown on its step's card (#1050).
    {
        let (kept, dir, steps) = (progress.clone(), dir.clone(), step_ids.clone());
        let weak = Arc::downgrade(&shared);
        moves.set_keep(move |moved: &crate::plan::Moves| {
            {
                let mut kept = kept.lock().unwrap();
                if kept.moves != *moved {
                    kept.moves = moved.clone();
                    kept.save(&dir);
                }
            }
            if let Some(shared) = weak.upgrade() {
                show_moves(&shared, &steps, moved);
            }
        });
    }
    // Its retries are kept with the run, with the steps they make wait again, at once (#2962).
    {
        let (kept, dir) = (progress.clone(), dir.clone());
        let (weak, watched) = (Arc::downgrade(&shared), run_id.clone());
        retries.set_keep(move |now: &crate::plan::Retries, again: &[String]| {
            let kept_work: Vec<_> = {
                let mut kept = kept.lock().unwrap();
                kept.retried(now, again);
                kept.save(&dir);
                let of = |(step, id): (&String, &u64)| (*id, kept.kept_work(step).cloned());
                kept.steps.iter().map(of).collect()
            };
            let Some(shared) = weak.upgrade() else {
                return;
            };
            show_kept_work(&shared, kept_work);
            // What happens next to its failed steps changes as one is tried again: a resume
            // queued for it no longer runs it once the run stops.
            if !again.is_empty() {
                let profile = &shared.info.profile;
                if let Err(e) = crate::resume::queued::without(profile, &watched, again) {
                    shared.system(
                        "warn",
                        format!("Could not update the queued resume of run {watched}: {e:#}"),
                    );
                }
                queued_resume::show_retries(&shared, &watched);
            }
        });
    }
    // Its priority, its place among the plans waiting to start and its steps' waits in line are
    // kept with the run (#1839), and its cards show its priority.
    {
        let (kept, dir) = (progress.clone(), dir.clone());
        order.set_keep(move |now: &crate::plan::Order| {
            let mut kept = kept.lock().unwrap();
            if kept.order != *now {
                kept.order = now.clone();
                kept.save(&dir);
            }
        });
        plan_priority::show_priority(&shared, &step_ids, order.priority());
    }
    // All it took in on its start is kept: from now on it holds this agent busy only while
    // it does what a restart would cut short (#1800).
    drop(starting);
    // After a restart, its peers connect again before its steps that didn't start are sent.
    if restarted {
        tokio::select! {
            _ = wait_for_peers(&shared, &ready, &ended_before) => {},
            _ = cancellation.cancelled() => {},
        }
    }
    // What it waits for holds it until met (#1094); the plans and open pull requests that
    // touch its files show on its card as it starts.
    let tracker = crate::tracker::plans_tracker(&profile, &plan, &info.repos)
        .ok()
        .flatten();
    let wait_repo = tracker.as_ref().map(|tracker| tracker.slug.clone());
    // A run that resumes another waits for nothing: that run did.
    let asked = match &resuming {
        Some(_) => Vec::new(),
        None => plan.waits.clone(),
    };
    let at_start = Box::new(plan_at_start(&plan, via.as_deref()));
    let watcher = tokio::spawn(watch_waits(
        shared.clone(),
        plan_id,
        (*at_start).clone(),
        tracker,
        pauses.clone(),
        asked.clone(),
    ));
    // One that waits for nothing reaches its start now, before its first step is sent: the
    // check there may make it wait (#1593). One that waits reaches it once all it waits for is
    // done (see watch_waits).
    if pauses.waits().is_empty() {
        // On the heap, as the run itself: the run's future is large enough (#1532).
        let check = Box::pin(check_start(
            &shared,
            plan_id,
            &at_start,
            &pauses,
            wait_repo.as_deref(),
        ));
        tokio::select! {
            _ = check => {},
            () = cancellation.cancelled() => {},
        }
    }
    // Checked again each time one of its steps commits (#1171): what it changed replaces
    // what its text names.
    let recheck = Arc::new(tokio::sync::Notify::new());
    let changed_files = shared
        .plans
        .lock()
        .unwrap()
        .get(&plan_id)
        .map(|c| c.changed.clone());
    let overlaps = (!restarted && resuming.is_none()).then(|| {
        let (shared, plan, pauses) = (shared.clone(), plan.clone(), pauses.clone());
        let recheck = recheck.clone();
        tokio::spawn(async move {
            loop {
                let before = plan_overlaps::PullsOver::now(&shared);
                let found =
                    plan_overlaps(&shared, &plan, Some(plan_id), wait_repo.as_deref()).await;
                pauses.set_overlaps(found);
                plan_overlaps::drop_ended_meanwhile(&shared, plan_id, &before);
                recheck.notified().await;
            }
        })
    });
    // The open pull requests no step running here follows leave its card's overlaps once they merge or
    // close (#5226).
    let outside = plan_overlaps::follow_outside(&shared, plan_id, &plan, &pauses);
    let journal = {
        let (progress, dir) = (progress.clone(), dir.clone());
        crate::plan::Journal(Arc::new(move |step: &str, sent: &crate::plan::SentStep| {
            let mut kept = progress.lock().unwrap();
            kept.sent.insert(step.to_owned(), sent.clone());
            kept.save(&dir);
        }))
    };
    let clocks = {
        let (progress, dir) = (progress.clone(), dir.clone());
        crate::plan::ClockJournal(Arc::new(move |now| {
            let mut kept = progress.lock().unwrap();
            kept.clocks(now);
            kept.save(&dir);
        }))
    };
    // What became of each step it waited for at a peer when this agent restarted (#1991): on
    // its card and in the feed.
    let restarts = restarted.then(|| {
        let (shared, run_id, step_ids) = (shared.clone(), run_id.clone(), step_ids.clone());
        crate::plan::RestartNotes(Arc::new(
            move |step: &str, restart: &crate::plan::StepRestart| {
                if let Some(id) = step_ids.get(step) {
                    shared.update_task(*id, |t| t.restart = Some(restart.clone()));
                }
                let level = if restart.sent_again { "info" } else { "warn" };
                shared.system(level, restart_line(&run_id, step, restart));
            },
        ))
    });
    let ctx = crate::plan::RunContext {
        run_id: Some(run_id.clone()),
        plan: Some(plan_id),
        repos: info.repos.clone(),
        chain: Vec::new(),
        record_pull_request_checks: true,
        issues: tracking
            .as_ref()
            .map(|t| t.refs.clone())
            .unwrap_or_default(),
        issue_texts: tracking
            .as_ref()
            .map(|t| t.texts.clone())
            .unwrap_or_default(),
        recipients,
        work_context: work,
        work_log,
        resume,
        journal: Some(journal),
        clocks: Some(clocks),
        cancellation,
        pauses: pauses.clone(),
        moves: moves.clone(),
        retries: retries.clone(),
        fallback_minute: None,
        clock_look: None,
        notices: crate::plan::notices(
            &shared.info.profile,
            &match &resuming {
                Some(r) => crate::resume::running_plan(&plan, &r.reused),
                None => plan.clone(),
            },
        ),
        retro: crate::retro::Trace::new(&plan),
        // Where its steps' time, tokens and retries go, kept beside its record: going on after
        // a restart, or from the run it resumes (#2267).
        ledger: {
            let earlier = resuming.as_ref().map(|r| r.run.as_str());
            let ledger = crate::run_ledger::Ledger::open(&runs_dir, &run_id, earlier)
                .with_plan(Some(plan_id));
            if let Some(t) = &tracking {
                ledger.tracked(&t.tracked);
            }
            ledger
        },
        lessons: Default::default(),
        owner_profile: Some(shared.info.profile.clone()),
        release_bump: progress.lock().unwrap().release_bump.clone(),
        release,
        skills: None,
        merge_checks: Default::default(),
        // Each step's images are kept under its task's id (#1401).
        images: crate::plan::StepImages::new(
            shared.info.profile.task_images(),
            step_ids
                .iter()
                .map(|(step, id)| (step.clone(), id.to_string()))
                .collect(),
        ),
        // Its steps wait for room in the boss's line, with the other plans' (#1839).
        line: shared.line.clone(),
        order: order.clone(),
        restarts,
    };
    let agent = shared.agent.clone();
    // Steps sent since the run (re)started: one its owner stops waits again, and isn't
    // waited for after a restart.
    let mut sent_steps: std::collections::HashSet<String> = std::collections::HashSet::new();
    let activity = ctx.ledger.activity();
    // The steps it took up as they ended, after a restart or from the run it resumes, show
    // their activity logs from the start: their ends aren't shown again (#2783).
    for (step, id) in &step_ids {
        if let Some(view) = activity.view(step) {
            shared.update_task(*id, |t| t.card.activity = Some(view));
        }
    }
    let states = crate::plan::run_plan_reporting(
        &agent,
        &squads,
        &ready,
        &ctx,
        false,
        |step, state, review| {
            let id = step_ids[step];
            if state.finished() {
                shared.running.lock().unwrap().remove(&id);
            } else if review.is_none() && matches!(state, StepState::Waiting) {
                // A step tried again now (#2962) is the plan's Cancel target again.
                let mut running = shared.running.lock().unwrap();
                if !running.contains_key(&id)
                    && let Some(handle) = step_ids
                        .values()
                        .find_map(|other| running.get(other).cloned())
                {
                    running.insert(id, handle);
                }
            }
            if matches!(state, StepState::Running { .. }) {
                sent_steps.insert(step.to_owned());
            } else if review.is_none()
                && matches!(state, StepState::Waiting)
                && sent_steps.remove(step)
            {
                let mut kept = progress.lock().unwrap();
                if kept.sent.remove(step).is_some() {
                    kept.save(&dir);
                }
            }
            if ended_before.contains(step) {
                if state.finished() {
                    return;
                }
                ended_before.remove(step);
            }
            if let Some(review) = review {
                let signoff_task = step_ids[&review.signoff];
                if id == signoff_task {
                    let mut kept = progress.lock().unwrap();
                    if let Some(sent) = kept.sent.get_mut(step)
                        && let crate::plan::SentWork::Approval {
                            round,
                            superseded,
                            sent_back,
                            ..
                        } = &mut sent.work
                    {
                        *round = review.round;
                        *superseded = true;
                        sent_back.clone_from(&review.sent_back);
                        kept.save(&dir);
                    }
                } else {
                    // A step that finished once can now be the plan's Cancel target again.
                    let mut running = shared.running.lock().unwrap();
                    if let Some(handle) = running.get(&signoff_task).cloned() {
                        running.insert(id, handle);
                    }
                }
                shared.update_task(id, |t| show_review_round(t, review, signoff_task));
            } else {
                // A step taken back to move shows where it goes now (#1050).
                let moved = matches!(state, StepState::Waiting)
                    .then(|| moves.now().get(step).cloned())
                    .flatten();
                // Keep the actual Closes references alongside the pull, even if the
                // step ends with it still open and its journal entry goes away.
                let closes = if let StepState::Running {
                    progress: Some(p), ..
                } = state
                    && p.pull.is_some()
                    && let Some(sent) = progress.lock().unwrap().sent.get(step)
                    && let crate::plan::SentWork::Task { task, .. } = &sent.work
                {
                    Some(task.issues.clone())
                } else {
                    None
                };
                shared.update_task(id, |t| {
                    apply_state(&shared, t, state);
                    if let Some(closes) = closes {
                        t.card.closes = closes;
                    }
                    // Its activity log, as kept beside the run's record (#2783).
                    if let Some(view) = activity.view(step) {
                        t.card.activity = Some(view);
                    }
                    if let Some(to) = &moved {
                        t.target = moved_target(&t.target, to);
                        let who = moved_target(&t.card.who, to);
                        t.card.moved(to, who);
                    }
                });
                develop::follow::step_changed(&shared, &run_id, plan_id, step, state);
            }
            plan_controls::show_actions(&shared, plan_id);
            if let Some(t) = &tracking {
                t.update(step, state);
            }
            if let (Some(changed), Some(files)) = (
                &changed_files,
                crate::plan::waits::step_changed_files(state),
            ) {
                let new = changed
                    .lock()
                    .unwrap()
                    .insert(step.to_owned(), files.clone());
                if new != Some(files) {
                    recheck.notify_one();
                }
            }
            {
                let mut kept = progress.lock().unwrap();
                if kept.running(step, state) && !state.finished() {
                    kept.save(&dir);
                }
            }
            if state.finished() {
                let mut kept = progress.lock().unwrap();
                kept.step(step, state);
                kept.save(&dir);
                drop(kept);
                // What happens next to its failed steps changes as each step ends (#2961).
                queued_resume::show_retries(&shared, &run_id);
                // Once what it changed and whether it may be tried again are known.
                if review.is_none() {
                    plan_overlaps::step_ended(&shared, id);
                }
                if resuming.is_some() {
                    shared.runs_changed();
                }
            }
            if review.is_none()
                && let Some(automatic) = resuming.as_ref().and_then(|r| r.automatic.as_ref())
                && let Some(retries) = shared.auto_resumes.get()
                && let Some(step) = plan.steps.iter().find(|s| s.id == step)
            {
                retries.step_changed(&text, &run_id, step, state, automatic);
            }
        },
    )
    .await;
    // Its end holds this agent busy: its tracking's last posts, its saved record, and its
    // retrospective and development lessons (#1800). It takes its end in at once, as it does
    // what came to it.
    let _ending = Box::pin(shared.agent.take_in()).await;
    // An ended plan has nothing left to pause, resume or move.
    end_watch(&shared, plan_id, watcher, &asked, &pauses).await;
    if let Some(overlaps) = overlaps {
        overlaps.abort();
    }
    outside.abort();
    pauses.set_keep(|_| {});
    moves.set_keep(|_| {});
    retries.set_keep(|_, _| {});
    shared.run_retries.lock().unwrap().remove(&run_id);
    order.set_keep(|_| {});
    // Nor issues to keep for a restart: its record has them once it is saved, and its
    // tracking may end after the file kept for a restart is gone.
    if let Some(t) = &tracking {
        t.set_keep(|_| {});
    }
    // Settling until its resume, if one follows, is known: its steps don't say so meanwhile.
    let settling = shared.settling.mark(crate::plan::waits::Running {
        plan: plan_id,
        run: run_id.clone(),
        ..Default::default()
    });
    // Ending until its record is saved, once its tracking has finished on GitHub (#1763).
    let ending = leave_running(&shared, plan_id);
    plan_overlaps::plan_ended(&shared, plan_id);
    audit_pauses_at_end(&shared, &pauses);
    // Only once it isn't running: no check at another plan's start sees it as started then.
    shared.starting.lock().unwrap().remove(&plan_id);
    show_pauses(&shared, &step_ids, &crate::plan::Paused::default());
    // When it ended, as the plan view shows it (#1399).
    let ended = shared.clock.ms();
    for id in step_ids.values() {
        shared.update_task(*id, |t| {
            t.plan_run.ended_ms = Some(ended);
            t.plan_run.actions.clear();
            // Once it has stopped, its resume is made or offered as its record says.
            t.retry = None;
        });
    }
    let mut run = RunRecord::new(
        shared.agent.name(),
        &shared.agent.id().to_string(),
        &text,
        &plan,
        &states,
        started,
    );
    run.id = run_id;
    run.plan = Some(plan_id);
    run.peer_ids = crate::runs::peer_ids(&shared.agent);
    run.workiq = ctx.work_log.records();
    run.by_watch = by_watch;
    // The run that resumes it holds what it held (#2454); kept even when that is nothing.
    let paused = pauses.now();
    run.holds = Some(crate::plan::RunHolds::of(&paused));
    run.keep_retries(&retries.now());
    run.released_waits = paused.released_waits;
    run.retries = retries.now();
    run.via = via;
    run.schedule = schedule.as_ref().map(|link| link.name.clone());
    match (&resuming, &earlier) {
        (_, Some(earlier)) => crate::resume::mark(&mut run, earlier),
        (Some(r), None) => run.resumes = Some(r.run.clone()),
        (None, None) => {}
    }
    run.automatic_resume = resuming
        .as_ref()
        .and_then(|resuming| resuming.automatic.clone());
    if let Some(t) = tracking {
        let known = t.tracked.problems.len();
        let tracked = t.finish(&run).await;
        show_tracked(&shared, &step_ids, &tracked, known);
        run.tracked = Some(tracked);
    } else if let Some(problem) = tracking_problem {
        run.tracked = Some(crate::tracker::TrackedRun {
            problems: vec![problem],
            ..Default::default()
        });
    }
    let let_go = || {
        let path = PlanProgress::path(&dir, plan_id);
        if let Err(e) = std::fs::remove_file(&path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            shared.system("warn", format!("Could not remove {}: {e}", path.display()));
        }
    };
    // The schedule that started it has its verdict before the file kept for a restart goes: the
    // agent may stop while its lessons are drawn, and the name alone doesn't identify a launch.
    let outcome = crate::schedule::Outcome::from_run(&run);
    let on_schedule = |run: &RunRecord| {
        let Some(link) = &schedule else {
            return true;
        };
        link.record(&shared.info.profile.schedules_path(), &outcome)
            .inspect_err(|e| {
                shared.system(
                    "warn",
                    format!(
                        "Could not record run {} on schedule '{}': {e:#}",
                        run.id, link.name
                    ),
                );
            })
            .is_ok()
    };
    let mut recorded = true;
    let saved_run = match run.save(&runs_dir) {
        Ok(_) => {
            recorded = on_schedule(&run);
            if recorded {
                let_go();
            }
            let level = if run.passed() || run.checked_pull_request().is_some() {
                "info"
            } else {
                "warn"
            };
            shared.system(
                level,
                format!("Evidence run {}: {}", run.id, run.verdict_line()),
            );
            Ok(run.id.clone())
        }
        Err(e) => {
            let problem = format!("Could not save the run: {e:#}");
            shared.system("warn", problem.clone());
            Err(problem)
        }
    };
    ctx.ledger.finish(&run);
    // Saved, or not: it isn't ending any more. Dropped before its steps' cards change below,
    // which wakes the plans that wait for it.
    drop(ending);
    if let Ok(run_id) = &saved_run {
        for id in step_ids.values() {
            shared.update_task(*id, |t| t.run = Some(run_id.clone()));
        }
        develop::follow::plan_ended(
            &shared,
            run_id,
            plan_id,
            &run.verdict_line(),
            run.tracked.as_ref(),
        );
    }
    let labelled = crate::plan::with_actual_labels(&plan, &ctx.work_log);
    let knowledge = crate::plan::save_knowledge(
        &shared.info.profile.knowledge(),
        &match &resuming {
            Some(r) => crate::resume::knowledge_plan(&labelled, &r.reused),
            None => labelled,
        },
        &states,
        &run.id,
    );
    if !knowledge.is_empty() {
        shared.system("info", format!("Knowledge saved: {}", knowledge.join(", ")));
    }
    // A resume its owner queued while it went on takes the place of the automatic one (#2961).
    let queued = saved_run.is_ok() && queued_resume::run_ended(&shared, &run);
    if saved_run.is_ok()
        && !queued
        && let Some(retries) = shared.auto_resumes.get()
    {
        retries.saved(&run);
        develop::follow::resume_coming(&shared, &run.id, plan_id);
    }
    // Before the change below, which wakes the plans that wait for its work.
    drop(settling);
    if saved_run.is_ok() && run.tracked.is_some() {
        let (shared, run_id) = (shared.clone(), run.id.clone());
        tokio::spawn(async move {
            let notify = |level: &str, message: String| shared.system(level, message);
            match crate::tracker::close_ended_run(&shared.profile_now(), &run_id, &notify).await {
                Ok(0) => {}
                Ok(_) => _ = shared.tracker_state.changed(),
                Err(e) => eprintln!("closing what run {run_id} left: {e:#}"),
            }
        });
    }
    shared.runs_changed();
    shared.send(json!({ "type": "ops" }));
    let end = if run.cancelled() {
        PlanEnd::Cancelled
    } else {
        PlanEnd::Finished
    };
    saved.send_replace(Some(saved_run.as_ref().map(|_| end).map_err(Clone::clone)));
    crate::retro::finish(
        shared.executor.as_deref().or(agent.local_executor()),
        &shared.info.profile,
        &ready,
        &ctx.retro,
        &mut run,
        |line| shared.system("info", line),
    )
    .await;
    if run.lessons.is_some() {
        shared.runs_changed();
    }
    crate::repo_lessons::finish(
        shared.executor.as_deref().or(agent.local_executor()),
        &shared.info.profile,
        &ready,
        &ctx.lessons,
        &run,
        |line| shared.system("info", line),
    )
    .await;
    // Still not recorded: the file stays, and the next start records it.
    if !recorded && on_schedule(&run) {
        let_go();
    }
    crate::schedule::Outcome {
        run_id: saved_run.ok(),
        ..outcome
    }
}

/// Waits (up to [`RESUME_WAIT`]) until the peers and squads the open steps of `plan`
/// (those not in `ended`) go to are connected again: a step started before they are
/// would fail for want of its peer.
async fn wait_for_peers(shared: &Shared, plan: &Plan, ended: &std::collections::HashSet<String>) {
    let open: Vec<&crate::plan::Step> = plan
        .steps
        .iter()
        .filter(|s| !ended.contains(&s.id))
        .collect();
    let deadline = std::time::Instant::now() + RESUME_WAIT;
    loop {
        let peers = shared.agent.peers();
        let online = |name: &str| peers.iter().any(|p| p.name == name);
        let squads = shared.squads.lock().unwrap().clone();
        let ready = open.iter().all(|s| match &s.target {
            crate::plan::Target::Peer(name) => name == "me" || online(name),
            crate::plan::Target::Squad(name) => squads
                .online(name, &peers)
                .is_none_or(|members| !members.is_empty()),
            crate::plan::Target::Workiq => true,
        });
        if ready || std::time::Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Goes on with the plan runs this agent stopped in the middle of (see
/// [`PlanProgress`]): their steps' tasks are taken up again. What it took up: how many tasks,
/// and the runs schedules started, for [`start_scheduler`] to hold their schedules.
pub(super) fn resume_plans(shared: &AppState) -> Resumed {
    let dir = shared.info.profile.runs_in_progress_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Resumed::default();
    };
    let mut taken = Resumed::default();
    for path in entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
    {
        let Some(mut progress) = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<PlanProgress>(&bytes).ok())
        else {
            shared.system(
                "warn",
                format!(
                    "A plan run kept to go on after a restart can't be read: {}",
                    path.display()
                ),
            );
            continue;
        };
        // First, as a run that can't go on isn't kept any longer.
        audit_changes_left(shared, &mut progress, &dir);
        mark_kept_overlaps(shared, &mut progress, &dir);
        let run_id = progress.run_id.clone();
        let (kept, steps) = (progress.kept_steps(), progress.steps.clone());
        let schedule = progress.schedule.clone();
        match resume_plan(shared, progress) {
            Ok(resumed) => {
                taken.tasks += resumed.tasks;
                taken.scheduled.extend(resumed.scheduled);
            }
            Err(e) => {
                shared.system(
                    "warn",
                    format!("Plan run {run_id} doesn't go on after the restart: {e}"),
                );
                let_go_of_kept_steps(shared, &run_id, &kept, &steps);
                let _ = std::fs::remove_file(&path);
                taken.lost.extend(schedule.map(|link| (link, run_id, e)));
            }
        }
    }
    taken
}

/// The steps `kept` that run `run_id`, which doesn't go on after the restart, waited for at
/// peers: this agent named them to their peers as its kept runs' (#1991), so it lets go of them
/// and each peer is told to stop its own. Each one's card (`steps` has their tasks) and the feed
/// say so.
fn let_go_of_kept_steps(
    shared: &AppState,
    run_id: &str,
    kept: &[(String, String, iroh::EndpointId, u64)],
    steps: &HashMap<String, u64>,
) {
    let ids: Vec<u64> = kept.iter().map(|(.., task_id)| *task_id).collect();
    let released = shared.agent.release_kept_steps(&ids);
    for (step, peer, _, task_id) in kept {
        if !released.contains(task_id) {
            continue;
        }
        let why = format!("its run doesn't go on after the restart, and {peer} is told to stop it");
        let restart = crate::plan::StepRestart::not_sent(peer, &why);
        if let Some(id) = steps.get(step) {
            shared.update_task(*id, |t| t.restart = Some(restart.clone()));
        }
        shared.system("warn", restart_line(run_id, step, &restart));
    }
}

/// The feed's line for what became of step `step` of run `run_id` after the restart (#1991).
fn restart_line(run_id: &str, step: &str, restart: &crate::plan::StepRestart) -> String {
    format!("Plan run {run_id}: step {step} {}", restart.text)
}

/// A scheduled launch checkpoints its IDs before publishing tasks. A stop before the
/// next tasks.json save must not leave Show in Tasks pointing at a missing card.
fn restore_schedule_tasks(shared: &Shared, progress: &PlanProgress, plan: &Plan, ready: &Plan) {
    let kept: HashSet<_> = shared.tasks.lock().unwrap().iter().map(|t| t.id).collect();
    if progress.steps.values().all(|id| kept.contains(id)) {
        return;
    }
    let started = u128::from(progress.started) * 1000;
    let plan_run = PlanRunView::of(plan, started);
    let repos = project_repos(shared, plan);
    let tracked = progress.tracked.as_ref();
    let mut ended = Vec::new();
    for step in &plan.steps {
        let Some(&id) = progress
            .steps
            .get(&step.id)
            .filter(|id| !kept.contains(*id))
        else {
            continue;
        };
        let mut view = step_view_at(id, progress.plan, step, Some(SCHEDULE_VIA), started);
        view.plan_run = plan_run.clone();
        view.shape = StepShape::in_plan(step, plan, &repos);
        let prepared = ready.steps.iter().find(|r| r.id == step.id);
        view.card.choose(step, plan, prepared, None);
        view.paused = StepPauses::of(&progress.paused, &step.id);
        view.issue = tracked.and_then(|t| t.steps.get(&step.id).cloned());
        view.plan_issue = tracked.and_then(|t| t.issue.clone());
        shared.add_task(&view);
        ended.extend(progress.finished.get(&step.id).map(|state| (id, state)));
    }
    // Only once every step is there: adding a task prunes plans whose steps have all finished.
    for (id, state) in ended {
        shared.update_task(id, |t| apply_state(shared, t, state));
    }
}

/// Shows what each task's step goes on from (#4837) on its card, where that changed: a step
/// sent to another member than the one that kept its work starts over, for one.
fn show_kept_work(shared: &Shared, now: Vec<(u64, Option<crate::plan::GoesOn>)>) {
    for (id, kept_work) in now {
        let changed = shared
            .tasks
            .lock()
            .unwrap()
            .iter()
            .any(|t| t.id == id && t.card.kept_work != kept_work);
        if changed {
            shared.update_task(id, |t| t.card.kept_work = kept_work);
        }
    }
}

impl PlanProgress {
    /// What step `step` goes on from in this run, which resumes another, if there was kept work
    /// of it (#4837); none for a step that was skipped, which goes on from nothing.
    fn kept_work(&self, step: &str) -> Option<&crate::plan::GoesOn> {
        let skipped = matches!(self.finished.get(step), Some(StepState::Skipped { .. }));
        self.retries.goes_on.get(step).filter(|_| !skipped)
    }

    /// A takeover can run checks before its peer first reports the pull. Restore
    /// the same link after a restart, preferring a newer pull the step reported. Its card says
    /// what kept work it goes on from too.
    pub(super) fn show_continuation(&self, task: &mut TaskView, earlier_plan: Option<u64>) {
        let step = task.step.as_deref();
        task.card.kept_work = step.and_then(|step| self.kept_work(step)).cloned();
        if let Some(r) = &self.resumes {
            task.resumes = Some(r.run.clone());
            if r.automatic.is_some() {
                task.plan_run.resumes_plan = earlier_plan.or(task.plan_run.resumes_plan);
            }
        }
        if task.pull_request
            && task.pull.is_none()
            && let Some(step) = &task.step
        {
            task.card.continuing_pull = self
                .running
                .get(step)
                .and_then(|(_, p)| p.pull.clone())
                .or_else(|| Some(self.resumes.as_ref()?.pulls.get(step)?.request.pull.clone()));
        }
    }
}

/// Goes on with one plan run (see [`resume_plans`]); the tasks it took up, and the run if a
/// schedule started it.
fn resume_plan(shared: &AppState, progress: PlanProgress) -> Result<Resumed, String> {
    let profile = &shared.info.profile;
    let mut plan = Plan::parse(&progress.text).map_err(|e| format!("{e:#}"))?;
    // A run that resumes a stopped one: its steps run where it moved them, with the timeouts,
    // models and efforts it gave them, and only those that run need Work IQ.
    let running = match &progress.resumes {
        Some(r) => {
            crate::resume::move_steps(&mut plan, &r.moved).map_err(|e| format!("{e:#}"))?;
            crate::resume::set_timeouts(&mut plan, &r.timeouts);
            crate::resume::set_models(&mut plan, &r.models);
            crate::resume::running_plan(&plan, &r.reused)
        }
        None => plan.clone(),
    };
    let ready = plan
        .prepare(&profile.knowledge(), &profile.skills())
        .map_err(|e| format!("{e:#}"))?;
    let work = crate::plan::work_context(profile, &running).map_err(|e| format!("{e:#}"))?;
    let recipients = crate::plan::Recipients::of(&shared.agent, profile);
    if progress.schedule.is_some() && progress.finished.len() < progress.steps.len() {
        restore_schedule_tasks(shared, &progress, &plan, &ready);
    }
    // Its tasks kept when it started, unless they were kept by an older release (#1399), with
    // what it is about, which an older one didn't keep (#1499).
    let started = u128::from(progress.started) * 1000;
    let title = crate::plan::waits::plan_title(&plan);
    let earlier = progress.resumes.as_ref();
    let resumes_plan = earlier.filter(|r| r.automatic.is_some()).and_then(|r| {
        shared
            .runs_index
            .snapshot()
            .iter()
            .find(|run| run.id == r.run)?
            .plan
    });
    let kept = |t: &mut TaskView| {
        // Its run goes on: the restart didn't end it.
        t.stopped_ms = None;
        t.plan_run.started_ms.get_or_insert(started);
        if t.plan_run.title.is_empty() {
            t.plan_run.title.clone_from(&title);
        }
        progress.show_continuation(t, resumes_plan);
    };
    let mut open = 0;
    for (step, id) in &progress.steps {
        match progress.finished.get(step) {
            // It ended after the tasks were last kept: shown as it ended.
            Some(state) => shared.update_task(*id, |t| {
                kept(t);
                if t.output.as_deref() == Some(STOPPED) {
                    apply_state(shared, t, state);
                }
            }),
            None => {
                open += 1;
                shared.update_task(*id, |t| {
                    kept(t);
                    plan_start::clear_carried(t);
                    t.status = "waiting";
                    t.output = None;
                    t.finished_ms = None;
                    t.progress = None;
                    t.owner_approval = plan
                        .steps
                        .iter()
                        .any(|s| s.id == *step && owner_approval(s));
                });
            }
        }
    }
    let (run_id, ended, all) = (
        progress.run_id.clone(),
        progress.finished.len(),
        progress.steps.len(),
    );
    let schedule = progress.schedule.clone();
    let done = spawn_plan(
        shared,
        plan,
        ready,
        recipients,
        work,
        progress,
        PlanStart::Restarted,
    );
    shared.system(
        "task",
        format!("Plan run {run_id} goes on after the restart: {ended} of {all} steps had ended"),
    );
    Ok(Resumed {
        tasks: open,
        scheduled: schedule
            .map(|link| ScheduledRun { link, run_id, done })
            .into_iter()
            .collect(),
        lost: Vec::new(),
    })
}

/// A run a schedule started that went on after the restart, with what ends it: the scheduler
/// takes it up (see [`start_scheduler`]).
pub(super) struct ScheduledRun {
    link: crate::schedule::ScheduleLink,
    run_id: String,
    done: tokio::task::JoinHandle<crate::schedule::Outcome>,
}

/// What [`resume_plans`] took up: how many tasks, and the runs schedules started; and the
/// runs schedules started that couldn't go on, with why.
#[derive(Default)]
pub(super) struct Resumed {
    pub(super) tasks: usize,
    pub(super) scheduled: Vec<ScheduledRun>,
    pub(super) lost: Vec<(crate::schedule::ScheduleLink, String, String)>,
}

/// The outcome of a scheduled plan run when `done` ends, or a cancellation if its task stopped.
fn scheduled_outcome(
    done: tokio::task::JoinHandle<crate::schedule::Outcome>,
) -> crate::schedule::Run {
    Box::pin(async move {
        done.await.unwrap_or_else(|_| crate::schedule::Outcome {
            verdict: "cancelled: the run was stopped".to_owned(),
            run_id: None,
            all_steps_done: None,
        })
    })
}

pub(super) use crate::schedule::VIA as SCHEDULE_VIA;

/// Runs the profile's scheduled plans like plans started here, so their steps show
/// up as tasks. Checks every 30 seconds (`PROOFKIN_SCHEDULE_TICK_SECS` overrides it). The
/// runs schedules started that went on after a restart (`resumed`) hold their schedules first,
/// before a tick or Run now can start them again; a schedule still recorded as running that
/// none holds is released, with why when its run is `lost`.
pub(super) fn start_scheduler(
    shared: &AppState,
    resumed: Vec<ScheduledRun>,
    lost: Vec<(crate::schedule::ScheduleLink, String, String)>,
) {
    use crate::schedule::{Launch, Schedule, ScheduleLink, Scheduler};
    let weak = Arc::downgrade(shared);
    let launch: Launch = Arc::new(move |schedule: Schedule| {
        let s = weak.upgrade().context("the agent stopped")?;
        let link = ScheduleLink::of(&schedule);
        let run_id = schedule.active_run_id.context("missing scheduled run id")?;
        let started =
            start_scheduled_plan(&s, schedule.plan, &run_id, link).map_err(|e| anyhow!(e))?;
        s.system(
            "task",
            format!(
                "Scheduled plan '{}' started ({})",
                schedule.name, schedule.when
            ),
        );
        Ok(scheduled_outcome(started.done))
    });
    let weak = Arc::downgrade(shared);
    let scheduler = Scheduler::new(shared.info.profile.schedules_path(), launch).on_change(
        Arc::new(move || {
            if let Some(s) = weak.upgrade() {
                s.send(json!({ "type": "schedules" }));
            }
        }),
    );
    for run in resumed {
        let name = run.link.name.clone();
        if let Err(e) = scheduler.adopt(&run.link, &run.run_id, scheduled_outcome(run.done)) {
            shared.system(
                "warn",
                format!(
                    "Plan run {} went on after the restart, but isn't recorded on schedule \
                     '{name}': {e:#}",
                    run.run_id
                ),
            );
        }
    }
    scheduler.release_unheld(&lost);
    let tick = crate::profile::env_setting("SCHEDULE_TICK_SECS")
        .and_then(|v| v.parse().ok())
        .unwrap_or(30);
    let ticks = scheduler.spawn(Duration::from_secs(tick));
    // A stopped agent starts nothing more: its runs go on as the next start's.
    let agent = shared.agent.clone();
    tokio::spawn(async move {
        agent.wait_stopped().await;
        ticks.abort();
    });
    let _ = shared.scheduler.set(scheduler);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::AgentConfig;

    /// Issue #4743: the owner, or the boss itself, can resume a release's stopped bump plan. Its
    /// failed CI is still the release's to repair.
    #[test]
    fn a_resumed_release_bump_still_gets_no_model_round_for_its_ci() {
        let text = "bump @w:app Bump to 1.2.4\nok after bump approve @me Check it\n\
                    ship after ok pr @w:app Bump to 1.2.4";
        for (via, left) in [(release_flow::VIA, true), ("Develop", false)] {
            let mut ready = Plan::parse(text).unwrap();
            let progress = PlanProgress {
                via: Some(via.into()),
                ..PlanProgress::default()
            };
            keep_to_the_release(&mut ready, &progress);
            let ship = ready.steps.iter().find(|step| step.pr).unwrap();
            assert_eq!((ship.ci_off, ready.delegate_off), (left, left), "{via}");
        }
    }

    #[tokio::test]
    async fn only_the_plan_owner_can_mark_review_threads_handled() {
        use plan_controls::{OwnerAsker, owner_asker};

        let boss = super::super::images::tests::boss().await;
        let shared = boss.server.shared.clone();
        // A remote link doesn't identify its user. Refuse before looking up the PR.
        let req = Request::builder()
            .method("POST")
            .uri("/api/pr/mark-handled")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(r#"{"pr":"7","threads":[]}"#))
            .unwrap();
        let (status, Json(body)) = mark_handled(State(shared.clone()), Query(HashMap::new()), req)
            .await
            .unwrap_err();
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(body["error"].as_str().unwrap().contains("link"));

        let profile = &shared.info.profile;
        for asker in [
            owner_asker(false, Some("peer"), Some("boss")),
            owner_asker(false, Some("peer"), None),
            OwnerAsker::LinkSession,
            OwnerAsker::StandIn,
        ] {
            let (status, Json(body)) = review_owner(&asker, profile, "decide").unwrap_err();
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert!(
                body["error"]
                    .as_str()
                    .unwrap()
                    .contains("only the plan's owner")
            );
        }
        let owner = owner_asker(false, Some("Boss"), Some("boss"));
        assert_eq!(review_owner(&owner, profile, "decide").unwrap(), "Boss");
        boss.agent.shutdown().await;
    }

    /// #4455: a remote link doesn't identify its user, so it posts nothing in the owner's name.
    #[tokio::test]
    async fn only_the_plan_owner_can_reply_in_a_review_thread_with_address_reviews() {
        let boss = super::super::images::tests::boss().await;
        let req = Request::builder()
            .method("POST")
            .uri("/api/pr/address-reviews")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                r#"{"pr":"7","reply":{"thread":"fix","note":"Fix it."}}"#,
            ))
            .unwrap();
        let (status, Json(body)) =
            address_pull_request_reviews(State(boss.server.shared.clone()), req)
                .await
                .unwrap_err();
        assert_eq!(status, StatusCode::FORBIDDEN);
        let error = body["error"].as_str().unwrap();
        assert!(error.contains("only the plan's owner may reply in a review thread"));
        assert!(error.contains("link"), "{error}");
        boss.agent.shutdown().await;
    }

    #[test]
    fn review_grants_from_peers_link_sessions_or_the_stand_in_leave_the_pending_ask_alone() {
        use crate::pulls::retry::{PullRef, PullRepo, PullWork, Watching};
        use plan_controls::{OwnerAsker, owner_asker};

        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        let watch = Watching::keep(
            &profile.pull_retries_dir(),
            "run",
            "ship",
            7,
            &PullRef {
                number: 7,
                url: "https://github.com/acme/app/pull/7".into(),
            },
            PullWork {
                peer: "worker".into(),
                branch: "feature".into(),
                commit: "a".repeat(40),
                repo: Some(PullRepo {
                    host: "github.com".into(),
                    slug: "acme/app".into(),
                }),
                workers: Vec::new(),
            },
        )
        .unwrap();
        crate::pulls::retry::request_address_reviews(&profile, "7").unwrap();
        let files = [".proofkin/skills/review.md".into()];
        for (asker, who) in [
            (owner_asker(false, Some("peer"), Some("boss")), "peer"),
            (OwnerAsker::LinkSession, "link"),
            (OwnerAsker::StandIn, "stand-in"),
        ] {
            for allow in [&files[..], &[]] {
                let (status, Json(body)) =
                    grant_review_round(&profile, &asker, "7", allow, &[]).unwrap_err();
                assert_eq!(status, StatusCode::FORBIDDEN);
                let error = body["error"].as_str().unwrap();
                assert!(error.contains("only the plan's owner") && error.contains(who));
            }
        }
        let mut pending = None;
        watch
            .send_reviews(|grant| {
                pending = Some(grant);
                true
            })
            .unwrap();
        assert_eq!(pending, Some(None), "the original ask, without any grant");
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

    /// #4742: a release's bump that is resumed here still asks for its owner's permission before
    /// its pull request opens, and so does the run that resumes that one. Its folder is linked to
    /// the protected repository, whose releases nobody allowed, so it is refused by that alone.
    #[tokio::test]
    async fn a_releases_bump_resumed_in_the_web_ui_still_asks_for_its_owners_permission() {
        use crate::github::{Repo, RepoStore};
        use crate::plan::testing::{
            BUMP_EMPTY, BUMP_REFUSED, BUMPER, join, stand_in, stopped_bump, why_not_shipped,
        };

        let boss = super::super::images::tests::boss().await;
        let s = boss.server.shared.clone();
        let profile = &s.info.profile;
        RepoStore {
            repos: vec![Repo {
                name: "app".into(),
                slug: "mcbelton/proofkin".into(),
                host: "github.com".into(),
                branch: "main".into(),
                path: s.info.workspace.join("app"),
            }],
        }
        .save(&profile.repos_path())
        .unwrap();
        let peers = stand_in(BUMPER);
        peers.allow(profile).unwrap();
        for peer in peers.trusted().unwrap() {
            s.agent.allow(peer);
        }
        join(&s.agent, &peers).await;
        let (runs, going) = (profile.runs_dir(), profile.runs_in_progress_dir());
        for (via, expected) in [(Some(release_flow::VIA), BUMP_REFUSED), (None, BUMP_EMPTY)] {
            let _ = std::fs::remove_dir_all(&runs);
            stopped_bump(&runs, &s.agent.id().to_string(), via);
            let mut id = "run-1".to_owned();
            for _ in 0..2 {
                let ask = crate::resume::Ask::default();
                let Json(started) = resume_run_for(&s, &id, &ask, None).await.unwrap();
                id = started["run"].as_str().unwrap().to_owned();
                until("the resumed run is saved", || {
                    RunRecord::load(&runs, &id).is_ok()
                        && crate::resume::still_going(&going, &id).is_none()
                })
                .await;
                let run = RunRecord::load(&runs, &id).unwrap();
                let why = why_not_shipped(&run);
                assert!(why.contains(expected), "{via:?}: {why}");
            }
        }
        boss.agent.shutdown().await;
    }

    /// A boss connected to stand-in w, which answers step a with `a` and any other step with
    /// `others`. Its run run-1 of plan `text`, each of whose steps `kept` names timed out after
    /// so many edits, kept on that member, is as it ended: not saved yet.
    async fn timed_out(
        [a, others]: [&str; 2],
        text: &str,
        kept: &[(&str, &str, u64)],
    ) -> (super::super::images::tests::Boss, RunRecord) {
        use crate::plan::testing::{join, stand_in};

        let boss = super::super::images::tests::boss().await;
        let s = &boss.server.shared;
        let peers = stand_in(&format!(
            r#"{{ "name": "w", "trust": {{ "own": true }},
                 "hello": {{ "capabilities": ["copilot"],
                             "shares": [{{ "name": "app", "access": "workspace-write" }}] }},
                 "messages": [{{ "type": "load", "running": 0, "queued": 0, "slots": 8 }}],
                 "steps": {{ "a": {a}, "b": {others}, "c": {others}, "d": {others} }} }}"#
        ));
        peers.allow(&s.info.profile).unwrap();
        for peer in peers.trusted().unwrap() {
            s.agent.allow(peer);
        }
        join(&s.agent, &peers).await;

        let text = format!("track: off\nretro: off\n{text}");
        let plan = Plan::parse(&text).unwrap();
        let error = "cancelled: it took longer than its timeout=1s";
        let states = kept.iter().map(|(step, peer, _)| {
            let state = StepState::failed(Some((*peer).into()), error.into());
            ((*step).to_owned(), state)
        });
        let id = s.agent.id().to_string();
        let mut run = RunRecord::new("boss", &id, &text, &plan, &states.collect(), 0);
        run.id = "run-1".into();
        for (step, peer, edits) in kept {
            let record = run.steps.iter_mut().find(|s| &s.step.id == step).unwrap();
            record.cut_work = Some(crate::plan::CutWork {
                peer: (*peer).into(),
                task_id: Some(900_000 + edits),
                edits: *edits,
                cut_at: Some(1),
                ..Default::default()
            });
        }
        (boss, run)
    }

    const BUILT: &str = r#"{ "result": { "output": "built" } }"#;
    const EDITS: &str = r#"{ "progress": { "phase": "running", "text": "Editing", "activity":
        { "tool_calls": 4, "edits": 3, "files": ["src/lib.rs"], "idle_secs": 0 } } }"#;

    /// What the card of step `step` of run `run` says it goes on from, as the page reads it.
    async fn card_kept_work(boss: &super::super::images::tests::Boss, id: &Value) -> Value {
        let (_, state) = boss.get("/api/state").await;
        let tasks = state["tasks"].as_array().unwrap();
        let task = tasks.iter().find(|t| &t["id"] == id).unwrap();
        task["card"]["kept_work"].clone()
    }

    /// The run that resumed run-1, once it is saved.
    async fn resumed_run(s: &AppState) -> RunRecord {
        let runs = s.info.profile.runs_dir();
        let next = || {
            let runs = RunRecord::list(&runs).unwrap_or_default().into_iter();
            runs.into_iter()
                .find(|run| run.resumes.as_deref() == Some("run-1"))
        };
        until("the resumed run is saved", || next().is_some()).await;
        RunRecord::load(&runs, &next().unwrap().id).unwrap()
    }

    /// Issue #4837: before a run is resumed, the preview says what each step with kept work goes
    /// on from, and once it is, so does the step's card. `start_over` in the request has the one
    /// of two steps it names start over, and a step that kept no work says nothing. One whose
    /// member is away starts over unless that member is back, until it is sent to another.
    #[tokio::test]
    async fn a_resumes_preview_and_cards_say_what_each_step_goes_on_from() {
        let text = "a @w:app timeout=1h Build it\nb @w:app timeout=1h Test it\n\
                    c #any:app timeout=1h Check it\nd @w:app timeout=1h Write it";
        let kept = [
            ("a", "w", 87),
            ("b", "w", 1),
            ("c", "gone", 5),
            ("d", "w", 0),
        ];
        let (boss, run) = timed_out([BUILT, BUILT], text, &kept).await;
        let s = &boss.server.shared;
        run.save(&s.info.profile.runs_dir()).unwrap();

        let on_w =
            |edits: u64| json!({ "edits": edits, "member": "w", "how": "member", "reason": null });
        let away = json!({
            "edits": 5, "member": "gone", "how": "over",
            "reason": "gone isn't connected, and there is no patch of that work",
        });
        let mut unless_back = away.clone();
        unless_back["unless_back"] = json!(true);
        let (status, preview) = boss.get("/api/runs/run-1/resume-preview").await;
        assert_eq!(status, 200, "{preview}");
        let rows = preview["steps"].as_array().unwrap();
        let said: Vec<_> = rows.iter().map(|row| row.get("kept_work")).collect();
        assert_eq!(
            said,
            [Some(&on_w(87)), Some(&on_w(1)), Some(&unless_back), None]
        );

        let ask = json!({ "start_over": ["b"] });
        let (status, started) = boss.post("/api/runs/run-1/resume", ask).await;
        assert_eq!(status, 200, "{started}");
        let over = json!({
            "edits": 1, "member": "w", "how": "over", "reason": "its owner asked for it",
        });
        let cards = [
            ("a", on_w(87)),
            ("b", over),
            ("c", away.clone()),
            ("d", Value::Null),
        ];
        for (step, want) in &cards {
            let mut said = card_kept_work(&boss, &started["steps"][step]).await;
            // It may not be sent to another member yet.
            if *step == "c" && said == unless_back {
                said = away.clone();
            }
            assert_eq!(&said, want, "{step} as it starts");
        }
        let next = resumed_run(s).await;
        for (record, (step, want)) in next.steps.iter().zip(&cards) {
            assert_eq!(&json!(record.kept_work), want, "{step} in the record");
            let said = card_kept_work(&boss, &started["steps"][step]).await;
            assert_eq!(&said, want, "{step} once it ended");
        }
        let told = |step: &str| {
            let sent = crate::test_peers::sent(s.agent.id(), step);
            sent.last().unwrap().prompt.contains("earlier attempt")
        };
        assert_eq!(["a", "b", "c", "d"].map(told), [true, false, false, false]);
        boss.agent.shutdown().await;
    }

    /// Issue #4837: the preview says whose work a step with kept work builds on, so the dialog can
    /// tell that it starts over once its owner sends that work back. No other step's row does.
    #[tokio::test]
    async fn a_resumes_preview_says_whose_work_a_step_with_kept_work_builds_on() {
        let text = "a @w:app timeout=1h Build it\nb after a @w:app apply=a timeout=1h Test it\n\
                    c after a @w:app apply=a timeout=1h Check it";
        let (boss, run) = timed_out([BUILT, BUILT], text, &[("b", "w", 3)]).await;
        run.save(&boss.server.shared.info.profile.runs_dir())
            .unwrap();
        let (status, preview) = boss.get("/api/runs/run-1/resume-preview").await;
        assert_eq!(status, 200, "{preview}");
        let rows = preview["steps"].as_array().unwrap();
        let said: Vec<_> = rows.iter().map(|row| row.get("apply")).collect();
        assert_eq!(said, [None, Some(&json!(["a"])), None]);
        boss.agent.shutdown().await;
    }

    /// Issue #4837: a resume queued with `start_over` has the step it names start over once it
    /// is made, and the other goes on from its kept work.
    #[tokio::test]
    async fn a_queued_resume_starts_over_the_step_it_names() {
        let text = "a @w:app timeout=1h Build it\nb @w:app timeout=1h Test it";
        let kept = [("a", "w", 87), ("b", "w", 1)];
        let (boss, run) = timed_out([BUILT, BUILT], text, &kept).await;
        let s = &boss.server.shared;
        let going = s.info.profile.runs_in_progress_dir();
        let states = run.steps.iter();
        PlanProgress {
            run_id: run.id.clone(),
            text: run.plan_text.clone(),
            plan: 4,
            finished: states
                .map(|record| (record.step.id.clone(), record.state.clone()))
                .collect(),
            ..PlanProgress::default()
        }
        .keep(&going)
        .unwrap();
        let again = json!({ "how": "again" });
        let ask = json!({ "steps": { "a": again, "b": again }, "start_over": ["b"] });
        let (status, queued) = boss.post("/api/runs/run-1/queued-resume", ask).await;
        assert_eq!(status, 200, "{queued}");

        run.save(&s.info.profile.runs_dir()).unwrap();
        std::fs::remove_file(PlanProgress::path(&going, 4)).unwrap();
        assert!(queued_resume::run_ended(s, &run));
        let next = resumed_run(s).await;
        let how = |i: usize| next.steps[i].kept_work.as_ref().map(|work| work.how);
        assert_eq!(how(0), Some(crate::plan::How::Member));
        assert_eq!(how(1), Some(crate::plan::How::Over));
        boss.agent.shutdown().await;
    }

    /// Issue #4837: a step's card no longer says what the resume had it go on from once it is
    /// tried again now, from newer work, nor once it was skipped, also after a restart.
    #[tokio::test]
    async fn a_card_drops_what_its_step_went_on_from_once_that_no_longer_holds() {
        let text = "a @w:app timeout=1s Build it\nb @w:app timeout=1h Test it";
        let (boss, run) = timed_out([EDITS, EDITS], text, &[("a", "w", 87), ("b", "w", 1)]).await;
        let s = &boss.server.shared;
        run.save(&s.info.profile.runs_dir()).unwrap();
        let (status, started) = boss.post("/api/runs/run-1/resume", json!({})).await;
        assert_eq!(status, 200, "{started}");
        let a = &started["steps"]["a"];
        until("a times out again", || {
            let tasks = s.tasks.lock().unwrap();
            tasks
                .iter()
                .any(|t| json!(t.id) == *a && t.retry.as_ref().is_some_and(|r| r.now))
        })
        .await;
        assert_eq!(card_kept_work(&boss, a).await["edits"], 87);
        let path = format!(
            "/api/runs/{}/steps/a/retry-now",
            started["run"].as_str().unwrap()
        );
        let (status, tried) = boss.post(&path, json!({})).await;
        assert!(matches!(status, 200 | 202), "{tried}");
        until("a is tried again", || {
            let tasks = s.tasks.lock().unwrap();
            tasks
                .iter()
                .any(|t| json!(t.id) == *a && t.card.kept_work.is_none())
        })
        .await;
        let b = &started["steps"]["b"];
        assert_eq!(card_kept_work(&boss, b).await["edits"], 1);

        let id = b.as_u64().unwrap();
        let find = |t: &&TaskView| t.id == id;
        let mut task = s.tasks.lock().unwrap().iter().find(find).unwrap().clone();
        let skipped = StepState::Skipped {
            reason: "step a did not succeed".into(),
        };
        let mut progress = PlanProgress::default();
        progress.retries.goes_on = [("b".to_owned(), task.card.kept_work.clone().unwrap())].into();
        plan_view::show_state(&mut task, &skipped, 1, |_| None);
        assert_eq!(task.card.kept_work, None);
        progress.show_continuation(&mut task, None);
        assert!(task.card.kept_work.is_some(), "it runs after the restart");
        progress.step("b", &skipped);
        progress.show_continuation(&mut task, None);
        assert_eq!(task.card.kept_work, None);
        boss.agent.shutdown().await;
    }

    /// The boss whose folder data's plan conventions say `wait: overlapping`, with plan 1 (a code
    /// step that changed src/x.rs, its pull request, then a sign-off) running and plan 2, which
    /// changes src/x.rs too, about to start.
    struct Overlapping {
        _root: tempfile::TempDir,
        agent: Agent,
        server: UiServer,
        shared: AppState,
        plan: Plan,
        pauses: crate::plan::RunPauses,
        watch: Option<tokio::task::JoinHandle<()>>,
    }

    impl Overlapping {
        const FIRST: &str = "fix @worker:data Change src/x.rs\nship after fix pr @worker:data\n\
                             live after ship approve @me Is it live?";

        /// Plan 2's text starts with `header`: its `wait:` lines.
        async fn new(header: &str) -> Self {
            use crate::github::{Repo, RepoStore};

            let root = tempfile::tempdir().unwrap();
            let clone = root.path().join("clone");
            std::fs::create_dir_all(clone.join(".proofkin")).unwrap();
            std::fs::write(
                clone.join(".proofkin").join("plan-conventions.md"),
                "---\nwait: overlapping\n---\n",
            )
            .unwrap();
            let profile = Profile::open_in(root.path(), "boss").unwrap();
            RepoStore {
                repos: vec![Repo {
                    name: "data".into(),
                    slug: "acme/data".into(),
                    host: "github.com".into(),
                    path: clone,
                    branch: "main".into(),
                }],
            }
            .save(&profile.repos_path())
            .unwrap();
            let mut config = AgentConfig::new("boss", profile.identity().unwrap());
            config.network = Network::Local;
            config.bind = Some("127.0.0.1:0".parse().unwrap());
            let (agent, events) = Agent::bind(config).await.unwrap();
            let info = UiInfo {
                profile,
                network: Network::Local,
                serving: false,
                access: Access::Full,
                workspace: root.path().to_path_buf(),
                providers: Vec::new(),
                accounts: Vec::new(),
                workers: None,
            };
            let bind = "127.0.0.1:0".parse().unwrap();
            let server = start(agent.clone(), events, info, None, bind)
                .await
                .unwrap();
            let shared = server.shared.clone();
            Self::run(&shared, 1, Self::FIRST);
            let first = shared.plans.lock().unwrap()[&1].clone();
            first
                .changed
                .lock()
                .unwrap()
                .insert("fix".to_owned(), BTreeSet::from(["src/x.rs".to_owned()]));
            shared.update_task(10, |t| t.status = "done");
            shared.update_task(11, |t| {
                t.status = "running";
                t.pull = Some(crate::pulls::retry::PullRef {
                    number: 5,
                    url: "https://github.com/acme/data/pull/5".into(),
                });
                t.card.pull = Some(plan_view::PullSeen {
                    state: plan_view::PullState::Open,
                    ci: None,
                });
            });
            let text = format!("{header}edit @worker:data Change src/x.rs");
            let (plan, pauses) = Self::run(&shared, 2, &text);
            shared.starting.lock().unwrap().insert(2);
            Self {
                _root: root,
                agent,
                server,
                shared,
                plan,
                pauses,
                watch: None,
            }
        }

        /// Plan `id` runs here, its steps' tasks numbered from `id * 10`.
        fn run(s: &Shared, id: u64, text: &str) -> (Plan, crate::plan::RunPauses) {
            let plan = Plan::parse(text).unwrap();
            let pauses = crate::plan::RunPauses::new(Default::default());
            for wait in &plan.waits {
                pauses.wait_for(crate::plan::WaitOn::new(wait.clone()));
            }
            let mut steps = HashMap::new();
            for (task_id, step) in (id * 10..).zip(&plan.steps) {
                steps.insert(step.id.clone(), task_id);
                let mut task = super::super::tests::task(task_id, "waiting", Some(id));
                task.step = Some(step.id.clone());
                s.tasks.lock().unwrap().push(task);
            }
            s.plans.lock().unwrap().insert(
                id,
                PlanControl {
                    pauses: pauses.clone(),
                    moves: crate::plan::RunMoves::new(Default::default()),
                    plan: Arc::new(plan.clone()),
                    steps,
                    run: format!("run-{id}"),
                    resumes: None,
                    title: crate::plan::waits::plan_title(&plan),
                    repo: None,
                    changed: Default::default(),
                    written: Arc::new(plan.clone()),
                    waits_for: plan_waits_for(&plan.waits),
                    wait_repo: None,
                    order: Default::default(),
                },
            );
            (plan, pauses)
        }

        /// Has plan 2 reach its start and watch over its waits, as its run does.
        async fn reach_start(&mut self) {
            if self.pauses.waits().is_empty() {
                check_start(&self.shared, 2, &self.plan, &self.pauses, None).await;
            }
            self.watch = Some(tokio::spawn(watch_waits(
                self.shared.clone(),
                2,
                self.plan.clone(),
                None,
                self.pauses.clone(),
                self.plan.waits.clone(),
            )));
        }

        /// Plan 1's pull request merges, which leaves its sign-off alone.
        fn merge(&self) {
            self.shared.update_task(11, |t| {
                t.status = "done";
                t.card.pull.as_mut().unwrap().state = plan_view::PullState::Merged;
            });
            self.shared.changed.notify_waiters();
        }

        /// What plan 2's card says of its wait.
        fn line(&self) -> Option<plan_view::WaitLine> {
            let tasks = self.shared.tasks.lock().unwrap();
            let task = tasks.iter().find(|t| t.id == 20).unwrap();
            task.plan_run.waits.first().cloned()
        }

        /// Waits until plan 2, still waiting, has seen `done` steps of plan 1 done.
        async fn still_waits(&self, done: usize) {
            until("plan 2 looked at plan 1's steps", || {
                let by = self.line().and_then(|line| line.by);
                by.is_some_and(|by| by.done == done)
            })
            .await;
            assert_eq!(self.line().unwrap().state, plan_view::WaitState::Waiting);
            assert_eq!(self.pauses.waits().len(), 1);
            assert!(!self.started());
        }

        fn started(&self) -> bool {
            self.pauses.waits().is_empty() && !self.shared.starting.lock().unwrap().contains(&2)
        }

        async fn stop(self) {
            self.watch.unwrap().abort();
            self.agent.shutdown().await;
            self.server.stopped().await.unwrap();
        }
    }

    /// Issue #4172: plan 2 waits for plan 1, which changes the same file. Once plan 1's pull
    /// request has merged and only its sign-off is left, plan 2 starts without anyone clearing
    /// the wait, and its card and the feed say why.
    #[tokio::test]
    async fn an_overlap_wait_ends_once_the_other_plan_has_only_its_sign_off_left() {
        let mut plans = Overlapping::new("").await;
        plans.reach_start().await;
        plans.still_waits(1).await;

        plans.merge();
        until("plan 2 starts", || plans.started()).await;
        let why = "plan 1's pull request #5 merged; its remaining step `live` changes no files";
        until("its card says why", || {
            plans.line().is_some_and(|line| line.why.is_some())
        })
        .await;
        let line = plans.line().unwrap();
        assert_eq!(line.why.as_deref(), Some(why));
        assert_eq!(line.text, format!("No longer waits for plan 1: {why}"));
        assert_eq!(line.state, plan_view::WaitState::Met);
        let paused = plans.pauses.now();
        assert!(paused.not_overlaps.is_empty() && paused.released_waits.is_empty());
        // Kept with the run, so its card says so after a restart too.
        let kept: crate::plan::Paused =
            serde_json::from_value(serde_json::to_value(&paused).unwrap()).unwrap();
        assert_eq!(kept.settled_by(&crate::plan::Wait::Plan(1)), Some(why));
        let said = format!("Plan 2 starts: {why}");
        let feed = plans.shared.feed.lock().unwrap().clone();
        assert!(feed.iter().any(|item| item["text"] == said), "{feed:#?}");
        let sign_off = |t: &TaskView| t.id == 12 && t.status == "waiting";
        assert!(plans.shared.tasks.lock().unwrap().iter().any(sign_off));
        // Plan 1 still runs, and may be told to run after plan 2 now.
        assert!(plans.shared.plans.lock().unwrap()[&2].waits_for.is_empty());
        plans.stop().await;
    }

    /// Issue #4938: beside plan 1, which runs with its pull request #5 open and changes the same
    /// file, a plan as Fix main first starts it begins at once, whatever its draft waited for. An
    /// ordinary plan waits for plan 1, and a wait for a release's issue (#4800) holds the fix too.
    #[tokio::test]
    async fn a_fix_main_first_plan_starts_beside_the_work_an_ordinary_plan_waits_for() {
        let launched = |waits: &str| {
            let edit = "edit @worker:data Change src/x.rs";
            let drafted = format!("{waits}{edit}");
            let unheld = crate::fix_main::unheld(&drafted, |issue| issue.number() == 5);
            unheld.starting().strip_suffix(edit).unwrap().to_owned()
        };
        for waits in [
            "wait: plan 1\nwait: #5\nwait: overlapping\n",
            "wait: plan 1\n",
            "",
        ] {
            let mut plans = Overlapping::new(&launched(waits)).await;
            plans.reach_start().await;
            assert!(plans.started(), "{waits:?}: {:?}", plans.pauses.waits());
            let ship = |t: &TaskView| t.id == 11 && t.status == "running";
            assert!(plans.shared.tasks.lock().unwrap().iter().any(ship));
            plans.stop().await;
        }

        for (waits, held_by) in [
            (String::new(), "plan 1"),
            ("wait: plan 1\n".to_owned(), "plan 1"),
            (launched("wait: plan 1\nwait: #4800\n"), "#4800"),
        ] {
            let mut plans = Overlapping::new(&waits).await;
            plans.reach_start().await;
            until("its card says what it waits for", || {
                plans.line().is_some_and(|line| line.text.contains(held_by))
            })
            .await;
            let held: Vec<String> = plans
                .pauses
                .waits()
                .iter()
                .map(|on| on.wait.to_string())
                .collect();
            assert_eq!(held, [held_by]);
            assert!(!plans.started());
            plans.stop().await;
        }
    }

    /// Issue #4938: a plan Fix main first starts that keeps a wait begins once that is over, beside
    /// plan 1, which changes the same file. An ordinary plan with the same text waits for plan 1
    /// then. Plan 2 stands in for the release's issue, as the test has no GitHub to ask.
    #[tokio::test]
    async fn a_fix_main_first_plan_waits_for_no_overlap_once_the_wait_it_kept_is_over() {
        use crate::plan::testing::{join, stand_in};

        for (via, starts) in [(Some(crate::fix_main::VIA), true), (None, false)] {
            let plans = Overlapping::new("").await;
            let s = plans.shared.clone();
            let profile = &s.info.profile;
            let peers = stand_in(
                r#"{ "name": "worker", "trust": { "own": true },
                     "hello": { "capabilities": ["copilot"],
                                "shares": [{ "name": "data", "repo": "acme/data",
                                             "access": "workspace-write" }] },
                     "messages": [{ "type": "load", "running": 0, "queued": 0, "slots": 2 }],
                     "steps": { "fix": { "result": { "output": "fixed" } } } }"#,
            );
            peers.allow(profile).unwrap();
            for peer in peers.trusted().unwrap() {
                s.agent.allow(peer);
            }
            join(&s.agent, &peers).await;
            // Past the plans and tasks that run here already.
            s.next_task_id.store(100, Ordering::Relaxed);
            let text = "track: off\nretro: off\nwait: plan 2\nfix @worker:data Change src/x.rs";
            let started = start_plan(&s, text.to_owned(), via).await.unwrap();

            let state = StepState::Done {
                peer: "worker".into(),
                output: "done".into(),
                evidence: None,
                verified: false,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            };
            let states = BTreeMap::from([("edit".to_owned(), state)]);
            let written = "edit @worker:data Change src/x.rs";
            let mut run = RunRecord::new("boss", "id", written, &plans.plan, &states, 1);
            run.id = "run-2".to_owned();
            run.plan = Some(2);
            run.save(&profile.runs_dir()).unwrap();
            s.starting.lock().unwrap().remove(&2);
            s.plans.lock().unwrap().remove(&2);
            s.changed.notify_waiters();

            let said = |text: &str| {
                let text = format!("Plan {} {text}", started.plan);
                let feed = s.feed.lock().unwrap();
                feed.iter().any(|item| item["text"] == text)
            };
            let begins = || said("starts: plan 2 is done");
            let held = || {
                said("doesn't start yet: it changes the same files as plan 1 (wait: overlapping)")
            };
            until("plan 2's end is seen", || begins() || held()).await;
            assert_eq!((begins(), held()), (starts, !starts), "{via:?}");
            assert!(s.plans.lock().unwrap().contains_key(&1), "plan 1 runs");
            plans.agent.shutdown().await;
            plans.server.stopped().await.unwrap();
        }
    }

    /// Issue #4172: a `wait: plan 1` line, on a plan that changes the same file, still waits for
    /// all of plan 1: also once its pull request has merged, until its sign-off is answered and
    /// it has ended.
    #[tokio::test]
    async fn an_explicit_wait_for_a_plan_waits_for_its_sign_off_too() {
        let mut plans = Overlapping::new("wait: plan 1\n").await;
        plans.reach_start().await;
        plans.still_waits(1).await;
        plans.merge();
        plans.still_waits(2).await;

        // The sign-off is answered: plan 1 ends, its record saved.
        let written = Plan::parse(Overlapping::FIRST).unwrap();
        let done = StepState::Done {
            peer: "worker".into(),
            output: "done".into(),
            evidence: None,
            verified: false,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let states = ["fix", "ship", "live"].map(|step| (step.to_owned(), done.clone()));
        let states = BTreeMap::from(states);
        let mut run = RunRecord::new("boss", "id", Overlapping::FIRST, &written, &states, 1);
        run.id = "run-1".to_owned();
        run.plan = Some(1);
        run.save(&plans.shared.info.profile.runs_dir()).unwrap();
        plans.shared.plans.lock().unwrap().remove(&1);
        plans.shared.update_task(12, |t| t.status = "done");
        plans.shared.changed.notify_waiters();
        until("plan 2 starts", || plans.started()).await;
        until("its card says plan 1 is done", || {
            plans
                .line()
                .is_some_and(|line| line.text == "plan 1 is done")
        })
        .await;
        assert_eq!(plans.line().unwrap().why, None);
        plans.stop().await;
    }

    /// Issue #4172: while plan 1's pull request is open, plan 2 waits for it, also once the step
    /// that made the change and the one that opened the pull request are done.
    #[tokio::test]
    async fn an_overlap_wait_holds_while_the_other_plans_pull_request_is_open() {
        let mut plans = Overlapping::new("").await;
        plans.reach_start().await;
        plans.still_waits(1).await;
        plans.shared.update_task(11, |t| t.status = "done");
        plans.shared.changed.notify_waiters();
        plans.still_waits(2).await;
        assert!(plans.pauses.now().settled.is_empty());
        plans.stop().await;
    }

    /// Issue #4172: a wait for an overlap that ends while another still holds the plan is said in
    /// the feed as it ends, with why, and the one that ends last says why the plan starts.
    #[tokio::test]
    async fn each_overlap_wait_says_in_the_feed_why_it_ended() {
        let mut plans = Overlapping::new("").await;
        let s = plans.shared.clone();
        let three = "fix @worker:data Change src/x.rs\n\
                     live after fix approve @me changes=0 Is it live?";
        Overlapping::run(&s, 3, three);
        plans.reach_start().await;
        assert_eq!(plans.pauses.waits().len(), 2);
        let said = |text: &str| {
            let feed = s.feed.lock().unwrap();
            feed.iter().any(|item| item["text"] == text)
        };

        plans.merge();
        until("the feed says why the first ended", || {
            said(
                "Plan 2 no longer waits for plan 1: plan 1's pull request #5 merged; its \
                 remaining step `live` changes no files",
            )
        })
        .await;
        assert_eq!(plans.pauses.waits().len(), 1);
        assert!(!plans.started());

        s.update_task(30, |t| t.status = "done");
        s.changed.notify_waiters();
        until("the feed says why plan 2 starts", || {
            said(
                "Plan 2 starts: plan 3's steps that change files are done; its remaining step \
                 `live` changes no files",
            )
        })
        .await;
        assert!(plans.started());
        plans.stop().await;
    }

    /// Issue #4172: what the watch saw may change before the plan starts. A step of the other
    /// plan that runs again keeps the wait for the overlap, and a Run after it in its place
    /// waits for all of that plan: either way plan 2 hasn't started, so it holds nobody.
    #[tokio::test]
    async fn a_change_after_the_watch_looked_keeps_the_plan_waiting_and_unstarted() {
        let plans = Overlapping::new("").await;
        let s = plans.shared.clone();
        let one = crate::plan::Wait::Plan(1);
        check_start(&s, 2, &plans.plan, &plans.pauses, None).await;
        plans.merge();
        let looked = || {
            let running = running_plans(&s);
            let why = running.iter().find(|r| r.plan == 1).unwrap().settled(1);
            let settled = crate::plan::waits::Status::Settled(why.unwrap());
            vec![(one.clone(), settled)]
        };
        let settle = |seen| settle_waits(&s, 2, &plans.plan, &plans.pauses, None, seen);
        let holds = || {
            let held = plans.pauses.waits().len() == 1;
            held && s.starting.lock().unwrap().contains(&2)
                && s.plans.lock().unwrap()[&2].waits_for == [1]
        };

        let seen = looked();
        s.update_task(10, |t| t.status = "waiting");
        assert!(settle(seen).await.met.is_empty());
        assert!(holds());

        s.update_task(10, |t| t.status = "done");
        let seen = looked();
        assert!(plans.pauses.not_overlapping(&one));
        assert!(plans.pauses.wait_for(crate::plan::WaitOn::new(one.clone())));
        assert!(settle(seen).await.met.is_empty());
        assert!(holds());

        // Seen done, it lets the plan start.
        let done = vec![(one.clone(), crate::plan::waits::Status::Met)];
        assert_eq!(settle(done).await.met, [one]);
        assert!(plans.started());
        plans.agent.shutdown().await;
        plans.server.stopped().await.unwrap();
    }

    /// Issue #4172: a plan that ends before its watch shows how its last wait ended still has
    /// its cards say so.
    #[tokio::test]
    async fn a_plan_that_ends_at_once_still_shows_why_its_wait_ended() {
        let mut plans = Overlapping::new("").await;
        plans.reach_start().await;
        plans.still_waits(1).await;
        let why = "plan 1's pull request #5 merged; its remaining step `live` changes no files";
        let settled = crate::plan::waits::Status::Settled(why.to_owned());
        plans
            .pauses
            .saw(vec![(crate::plan::Wait::Plan(1), settled)]);
        let watcher = plans.watch.take().unwrap();
        end_watch(&plans.shared, 2, watcher, &[], &plans.pauses).await;
        let line = plans.line().unwrap();
        assert_eq!(line.state, plan_view::WaitState::Met);
        assert_eq!(line.why.as_deref(), Some(why));
        plans.agent.shutdown().await;
        plans.server.stopped().await.unwrap();
    }

    /// Issue #4172: a step that runs again after its commit may change the files its text names
    /// as well as those the commit changed: a plan that starts meanwhile and changes one of
    /// them waits for it. Once the step is done, its commit alone says what it changed.
    #[tokio::test]
    async fn a_step_that_runs_again_holds_the_files_its_text_names_too() {
        let plans = Overlapping::new("").await;
        let s = plans.shared.clone();
        Overlapping::run(&s, 4, "fix @worker:data Change src/y.rs");
        let changed = s.plans.lock().unwrap()[&4].changed.clone();
        let commit = BTreeSet::from(["docs/z.md".to_owned()]);
        changed.lock().unwrap().insert("fix".to_owned(), commit);
        s.update_task(40, |t| t.status = "running");
        let (plan, pauses) = Overlapping::run(&s, 5, "edit @worker:data Change src/y.rs");
        s.starting.lock().unwrap().insert(5);
        let found = check_start(&s, 5, &plan, &pauses, None).await;
        assert_eq!(found, [crate::plan::Wait::Plan(4)]);
        assert_eq!(pauses.waits()[0].files, ["src/y.rs"]);

        s.update_task(40, |t| t.status = "done");
        let running = running_plans(&s);
        let four = running.iter().find(|r| r.plan == 4).unwrap();
        assert_eq!(four.files.files, BTreeSet::from(["docs/z.md".to_owned()]));
        plans.agent.shutdown().await;
        plans.server.stopped().await.unwrap();
    }

    /// Issue #4172: while a sign-off that can send a step back is still to be answered, a plan
    /// that changes a file that step's text names, but its commit didn't change, waits for it at
    /// its start, and its card shows the overlap, each with the sentence that names the file.
    /// With `changes=0` the step can't run again, so its commit alone says what it changed.
    #[tokio::test]
    async fn a_sign_off_still_to_be_answered_holds_the_files_a_step_it_can_send_back_names() {
        let plans = Overlapping::new("").await;
        let s = plans.shared.clone();
        for (id, options, holds) in [(4, "", true), (6, "changes=0 ", false)] {
            let file = format!("src/y{id}.rs");
            let text = format!(
                "fix @worker:data Change {file}\nok after fix approve @me {options}Go on?\n\
                 more after ok @worker:data Change docs/m{id}.md"
            );
            Overlapping::run(&s, id, &text);
            let changed = s.plans.lock().unwrap()[&id].changed.clone();
            let commit = BTreeSet::from(["docs/z.md".to_owned()]);
            changed.lock().unwrap().insert("fix".to_owned(), commit);
            s.update_task(id * 10, |t| t.status = "done");

            let edit = format!("edit @worker:data Change {file}");
            let (plan, pauses) = Overlapping::run(&s, id + 1, &edit);
            let shown = plan_overlaps(&s, &plan, Some(id + 1), None).await;
            assert_eq!(!shown.is_empty(), holds, "{shown:?}");
            s.starting.lock().unwrap().insert(id + 1);
            let found = check_start(&s, id + 1, &plan, &pauses, None).await;
            if holds {
                assert_eq!(found, [crate::plan::Wait::Plan(id)]);
                let on = &pauses.waits()[0];
                assert_eq!(on.files, [file]);
                assert!(!on.guesses.is_empty());
            } else {
                assert!(found.is_empty(), "{found:?}");
            }
        }
        plans.agent.shutdown().await;
        plans.server.stopped().await.unwrap();
    }

    /// Issue #4172: a plan whose overlap wait goes on, because the plan it waits for has a step
    /// left that may change files, isn't ahead of a third plan at its start: that one starts.
    /// Once nothing left may change files, it is ahead.
    #[tokio::test]
    async fn a_plan_whose_overlap_wait_goes_on_is_not_ahead_of_a_third() {
        let plans = Overlapping::new("").await;
        let s = plans.shared.clone();
        let four = "fix @worker:data Change src/x.rs\n\
                    more after fix @worker:data Change src/y.rs\n\
                    live after more approve @me changes=0 Is it live?";
        Overlapping::run(&s, 4, four);
        s.update_task(40, |t| t.status = "done");
        let five = "edit @worker:data Change src/x.rs and src/w.rs";
        let (_, waiting) = Overlapping::run(&s, 5, five);
        waiting.wait_for(crate::plan::WaitOn {
            files: vec!["src/x.rs".to_owned()],
            overlap: Some(true),
            ..crate::plan::WaitOn::new(crate::plan::Wait::Plan(4))
        });
        let (six, pauses) = Overlapping::run(&s, 6, "edit @worker:data Change src/w.rs");
        s.starting.lock().unwrap().extend([5, 6]);
        assert!(check_start(&s, 6, &six, &pauses, None).await.is_empty());

        s.starting.lock().unwrap().insert(6);
        s.update_task(41, |t| t.status = "done");
        let found = check_start(&s, 6, &six, &pauses, None).await;
        assert_eq!(found, [crate::plan::Wait::Plan(5)]);
        plans.agent.shutdown().await;
        plans.server.stopped().await.unwrap();
    }

    /// Issue #4172: a plan with only a sign-off left still holds the files of the steps its
    /// approver can send back, with or without a merged pull request: a plan that changes one of
    /// them waits for it. With `changes=0` nothing can run again, so it holds nobody.
    #[tokio::test]
    async fn a_sign_off_that_can_send_the_work_back_holds_an_overlapping_plan() {
        let plans = Overlapping::new("").await;
        let s = plans.shared.clone();
        for (id, file, rest, holds) in [
            (4, "src/a.rs", "ok after fix approve @me Go on?", true),
            (
                6,
                "src/b.rs",
                "ship after fix pr @worker:data\nlive after fix,ship approve @me Is it live?",
                true,
            ),
            (
                8,
                "src/c.rs",
                "ok after fix approve @me changes=0 Go on?",
                false,
            ),
        ] {
            let text = format!("fix @worker:data Change {file}\n{rest}");
            let (plan, _) = Overlapping::run(&s, id, &text);
            for (task, step) in (id * 10..).zip(&plan.steps) {
                if step.approve {
                    continue;
                }
                s.update_task(task, |t| {
                    t.status = "done";
                    if step.pr {
                        t.pull = Some(crate::pulls::retry::PullRef {
                            number: 7,
                            url: "https://github.com/acme/data/pull/7".into(),
                        });
                        t.card.pull = Some(plan_view::PullSeen {
                            state: plan_view::PullState::Merged,
                            ci: None,
                        });
                    }
                });
            }
            let running = running_plans(&s);
            let first = running.iter().find(|r| r.plan == id).unwrap();
            let settled = first.settled(id);
            assert_eq!(settled.is_none(), holds, "{rest}: {settled:?}");

            let edit = format!("edit @worker:data Change {file}");
            let (next, pauses) = Overlapping::run(&s, id + 1, &edit);
            s.starting.lock().unwrap().insert(id + 1);
            let found = check_start(&s, id + 1, &next, &pauses, None).await;
            let waits = found.contains(&crate::plan::Wait::Plan(id));
            assert_eq!(waits, holds, "{rest}");
        }
        plans.agent.shutdown().await;
        plans.server.stopped().await.unwrap();
    }

    /// Issue #1763: a plan whose run has ended leaves the running plans marked as ending, until
    /// its record is saved (once its tracking has finished on GitHub). Meanwhile `POST
    /// /api/plans` starts a plan with `wait: plan N` on it, whose wait is neither met nor
    /// failed: its sign-off isn't asked. Once the record is saved and says the plan is done,
    /// the wait is met and the sign-off is asked. A plan number that never ran here is still
    /// refused.
    #[tokio::test]
    async fn a_plan_waiting_for_one_that_ended_starts_once_its_record_is_saved() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        let mut config = AgentConfig::new("boss", profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, events) = Agent::bind(config).await.unwrap();
        let server = start(
            agent.clone(),
            events,
            UiInfo {
                profile: profile.clone(),
                network: Network::Local,
                serving: false,
                access: Access::Full,
                workspace: root.path().to_path_buf(),
                providers: Vec::new(),
                accounts: Vec::new(),
                workers: None,
            },
            None,
            "127.0.0.1:0".parse().unwrap(),
        )
        .await
        .unwrap();
        let s = server.shared.clone();
        let post_plan = |text: String| {
            let s = s.clone();
            async move {
                let body = serde_json::from_value(json!({ "text": text })).unwrap();
                create_plan_route(State(s), Json(body)).await
            }
        };

        // Plan `ended` has run its step and leaves the running plans.
        let text = "make @worker Change ui/app.js";
        let written = Plan::parse(text).unwrap();
        let ended = s.next_task_id.fetch_add(1, Ordering::Relaxed);
        s.plans.lock().unwrap().insert(
            ended,
            PlanControl {
                pauses: crate::plan::RunPauses::new(Default::default()),
                moves: crate::plan::RunMoves::new(Default::default()),
                plan: Arc::new(written.clone()),
                steps: HashMap::new(),
                run: "run-ended".to_owned(),
                resumes: None,
                title: crate::plan::waits::plan_title(&written),
                repo: None,
                changed: Default::default(),
                written: Arc::new(written.clone()),
                waits_for: Vec::new(),
                wait_repo: None,
                order: Default::default(),
            },
        );
        let ending = leave_running(&s, ended).expect("the plan was running");
        assert!(running_plans(&s).iter().all(|r| r.plan != ended));

        let Json(started) = post_plan(format!("wait: plan {ended}\nok approve @me Go on?"))
            .await
            .expect("the plan starts");
        let waiting = started["plan"].as_u64().unwrap();
        let ok = started["steps"]["ok"].as_u64().unwrap();
        let paused = || {
            s.plans
                .lock()
                .unwrap()
                .get(&waiting)
                .map(|control| control.pauses.now())
                .unwrap_or_default()
        };
        let asked = || {
            s.tasks
                .lock()
                .unwrap()
                .iter()
                .any(|t| t.id == ok && t.approval_wait.is_some())
        };
        let looked = format!(
            "Waiting for plan {ended} (Change ui/app.js) to finish and merge its pull requests"
        );
        until("the waiting plan looked at the plan it waits for", || {
            paused()
                .waits
                .iter()
                .any(|w| w.text == looked && !w.blocked)
        })
        .await;
        assert!(!asked(), "its sign-off waits");

        // Its record is saved, saying it is done, and then it isn't ending any more.
        let done = StepState::Done {
            peer: "worker".into(),
            output: "changed".into(),
            evidence: None,
            verified: false,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let mut run = RunRecord::new(
            "boss",
            "id",
            text,
            &written,
            &BTreeMap::from([("make".to_owned(), done)]),
            1,
        );
        run.id = "run-ended".to_owned();
        run.plan = Some(ended);
        run.save(&profile.runs_dir()).unwrap();
        drop(ending);
        // As the cards of its steps change then.
        s.changed.notify_waiters();
        until("the waiting plan's sign-off is asked", asked).await;
        assert_eq!(paused().met, [crate::plan::Wait::Plan(ended)]);

        let never_ran = "wait: plan 999999\nok approve @me Go on?".to_owned();
        let (status, Json(refused)) = post_plan(never_ran)
            .await
            .expect_err("a plan that never ran here");
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        let never = "wait: there is no plan 999999: name a plan that is running or ran here";
        let error = refused["error"].as_str().unwrap();
        assert!(error.contains(never), "{error}");
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #1991: as the boss starts, the steps its kept runs wait for at peers are read from
    /// their journals, all but those that had ended, for its agent to name to each peer. A kept
    /// run that doesn't go on after the restart lets go of its own: its peer is told to stop
    /// it, no peer hears it named again, and its card and the feed say why it wasn't sent
    /// again.
    #[tokio::test]
    async fn a_kept_run_that_does_not_go_on_lets_go_of_its_named_steps_and_says_so() {
        use crate::plan::{SentStep, SentWork, StepRestart};

        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        let worker = iroh::SecretKey::generate().public();
        let sent = |task_id| SentStep {
            peer: "worker".into(),
            peer_id: Some(worker.to_string()),
            task_id,
            pr_note: None,
            skipped: Vec::new(),
            merge_attempts: Default::default(),
            reviewed_declines: Default::default(),
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
            work: SentWork::Task {
                task: Box::new(LlmTask::new(Provider::Copilot, "Build the ui")),
                origin: None,
                handoff: None,
            },
        };
        // Its plan doesn't read any more: it can't go on.
        let text = "ui after missing @worker Build the ui";
        assert!(Plan::parse(text).is_err());
        let ended = StepState::Cancelled {
            peer: None,
            by: "you".into(),
            why: None,
        };
        PlanProgress {
            run_id: "run-kept".into(),
            text: text.into(),
            plan: 4,
            steps: HashMap::from([("ui".to_owned(), 5), ("docs".to_owned(), 6)]),
            sent: BTreeMap::from([("ui".to_owned(), sent(7)), ("docs".to_owned(), sent(8))]),
            finished: BTreeMap::from([("docs".to_owned(), ended)]),
            ..PlanProgress::default()
        }
        .keep(&profile.runs_in_progress_dir())
        .unwrap();
        let kept_task = json!({
            "id": 5, "provider": Provider::Copilot, "prompt": "Build the ui", "target": "worker",
            "status": "running", "started_ms": 1, "plan": 4, "step": "ui",
        });
        let tasks = json!({ "tasks": [kept_task], "next_id": 10 });
        std::fs::write(profile.tasks_path(), tasks.to_string()).unwrap();

        let mut config = AgentConfig::new("boss", profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.kept_steps = kept_plan_steps(&profile.runs_in_progress_dir());
        assert_eq!(config.kept_steps, [(worker, 7)]);
        let (agent, events) = Agent::bind(config).await.unwrap();
        let server = start(
            agent.clone(),
            events,
            UiInfo {
                profile: profile.clone(),
                network: Network::Local,
                serving: false,
                access: Access::Full,
                workspace: root.path().to_path_buf(),
                providers: Vec::new(),
                accounts: Vec::new(),
                workers: None,
            },
            None,
            "127.0.0.1:0".parse().unwrap(),
        )
        .await
        .unwrap();
        let s = server.shared.clone();

        let why = "its run doesn't go on after the restart, and worker is told to stop it";
        let restart = StepRestart::not_sent("worker", why);
        let card = s.tasks.lock().unwrap().iter().find(|t| t.id == 5).cloned();
        assert_eq!(card.and_then(|t| t.restart), Some(restart.clone()));
        let line = format!("Plan run run-kept: step ui {}", restart.text);
        let feed = s.feed.lock().unwrap().clone();
        assert!(
            feed.iter()
                .any(|item| item["text"] == line.as_str() && item["level"] == "warn"),
            "{feed:?}"
        );
        // Let go of: none of them is named to a peer any more.
        assert!(agent.release_kept_steps(&[7, 8]).is_empty());
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// A scheduled run that goes on after the boss restarts holds its own schedule from the
    /// start, not another one running the same plan: Schedules shows it running and Run now
    /// refuses it, and when it is cancelled its verdict and saved run go on that schedule and
    /// free it. A run an older release kept without its schedule's link, though its origin is a
    /// schedule, is no schedule's: that schedule's record says its run didn't go on after the
    /// restart and it isn't held. Nor is a schedule whose run couldn't go on (its plan no
    /// longer reads): its record says why.
    #[tokio::test]
    async fn a_scheduled_run_that_goes_on_after_a_restart_stays_its_own_schedules() {
        use crate::schedule::{NOT_RESUMED, Schedule, ScheduleLink, ScheduleStore};

        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        let text = "check @worker Report the health of the service";
        let ran_unix = chrono::Local::now().timestamp() - 3600;
        let mut store = ScheduleStore::default();
        for name in ["nightly", "hourly", "weekly"] {
            let mut s = Schedule::new(name, "every 1d", text, "").unwrap();
            s.created_unix -= 3 * 3600;
            s.last_run_unix = Some(ran_unix);
            s.last_result = Some("running".into());
            // Nightly predates run reservations; weekly has one but can't resume.
            if name == "weekly" {
                s.active_run_id = Some("run-weekly".into());
            }
            store.add(s);
        }
        store.save(&profile.schedules_path()).unwrap();
        let dir = profile.runs_in_progress_dir();
        // Its plan doesn't read any more: it can't go on.
        let broken = "ui after missing @worker Build the ui";
        for (plan, step, run, link, text) in [
            (
                4,
                5,
                "run-nightly",
                Some(ScheduleLink::of(store.get("nightly").unwrap())),
                text,
            ),
            (6, 7, "run-hourly", None, text),
            (
                8,
                9,
                "run-weekly",
                Some(ScheduleLink::of(store.get("weekly").unwrap())),
                broken,
            ),
        ] {
            PlanProgress {
                run_id: run.into(),
                text: text.into(),
                started: crate::runs::unix_now(),
                plan,
                steps: HashMap::from([("check".to_owned(), step)]),
                via: Some(SCHEDULE_VIA.into()),
                schedule: link,
                ..PlanProgress::default()
            }
            .keep(&dir)
            .unwrap();
        }
        let card = |id, plan| {
            json!({
                "id": id, "provider": Provider::Copilot, "prompt": "Report", "target": "worker",
                "status": "waiting", "started_ms": 1, "plan": plan, "step": "check",
                "via": SCHEDULE_VIA,
            })
        };
        let tasks = json!({ "tasks": [card(5, 4), card(7, 6)], "next_id": 10 });
        std::fs::write(profile.tasks_path(), tasks.to_string()).unwrap();

        let mut config = AgentConfig::new("boss", profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, events) = Agent::bind(config).await.unwrap();
        let server = start(
            agent.clone(),
            events,
            UiInfo {
                profile: profile.clone(),
                network: Network::Local,
                serving: false,
                access: Access::Full,
                workspace: root.path().to_path_buf(),
                providers: Vec::new(),
                accounts: Vec::new(),
                workers: None,
            },
            None,
            "127.0.0.1:0".parse().unwrap(),
        )
        .await
        .unwrap();
        let s = server.shared.clone();
        let going = s.tasks.lock().unwrap().iter().find(|t| t.id == 5).cloned();
        assert_eq!(
            going.unwrap().stopped_ms,
            None,
            "the restart didn't end a step whose run goes on"
        );
        let scheduler = s.scheduler.get().unwrap().clone();
        let path = profile.schedules_path();
        let saved = |name: &str| {
            ScheduleStore::load(&path)
                .unwrap()
                .get(name)
                .unwrap()
                .clone()
        };
        assert!(scheduler.is_running_schedule(&saved("nightly")));
        assert!(!scheduler.is_running_schedule(&saved("hourly")));
        assert!(!scheduler.is_running_schedule(&saved("weekly")));
        let hourly = saved("hourly");
        assert_eq!(
            (hourly.last_result.as_deref(), hourly.last_run_id),
            (Some(NOT_RESUMED), None),
            "an older release's run is no schedule's"
        );
        let weekly = saved("weekly");
        assert_eq!(weekly.active_run_id, None);
        let weekly = weekly.last_result.unwrap();
        assert!(
            weekly.starts_with(&format!("{NOT_RESUMED}: ")) && weekly.len() > NOT_RESUMED.len() + 2,
            "says why: {weekly}"
        );
        let Json(listed) = list_schedules(State(s.clone())).await.unwrap();
        let shown = |name: &str| {
            let all = listed["schedules"].as_array().unwrap();
            let one = all.iter().find(|x| x["name"] == name).unwrap();
            (one["running"].clone(), one["last_status"].clone())
        };
        assert_eq!(shown("nightly"), (json!(true), json!("running")));
        assert_eq!(shown("hourly"), (json!(false), json!("cancelled")));
        assert_eq!(shown("weekly"), (json!(false), json!("cancelled")));
        let refused = scheduler.trigger("nightly").unwrap_err().to_string();
        assert!(refused.contains("already running"), "{refused}");

        assert_eq!(cancel_running(&s, 5, "boss", None).await, Ok(true));
        until("the schedule is free", || !scheduler.is_running("nightly")).await;
        let nightly = saved("nightly");
        assert_eq!(nightly.last_status(), Some("cancelled"), "{nightly:?}");
        assert_eq!(nightly.last_run_id.as_deref(), Some("run-nightly"));
        assert_eq!(nightly.last_run_unix, Some(ran_unix));

        assert_eq!(cancel_running(&s, 7, "boss", None).await, Ok(true));
        let hourly = saved("hourly");
        assert_eq!(
            (hourly.last_result.as_deref(), hourly.last_run_id),
            (Some(NOT_RESUMED), None),
            "the unlinked run's end isn't recorded on a schedule"
        );
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    #[tokio::test]
    async fn a_restored_schedule_plan_keeps_its_ended_steps_and_issues_among_many_live_tasks() {
        let boss = super::super::images::tests::boss_with(None).await;
        let s = boss.server.shared.clone();
        let text = "build @worker Build\ncheck after build @worker Check";
        let plan = Plan::parse(text).unwrap();
        let live = step_view(0, 0, &plan.steps[0], None);
        s.tasks
            .lock()
            .unwrap()
            .extend((0..TASK_LIMIT as u64).map(|n| {
                let mut task = live.clone();
                (task.id, task.plan) = (1000 + n, None);
                task
            }));
        let issue = |number: u64| crate::tracker::IssueRef {
            number,
            url: format!("https://github.com/acme/app/issues/{number}"),
        };
        let progress = PlanProgress {
            run_id: "run-daily".into(),
            text: text.into(),
            started: 1,
            plan: 41,
            steps: HashMap::from([("build".to_owned(), 42), ("check".to_owned(), 43)]),
            finished: [(
                "build".to_owned(),
                StepState::Skipped {
                    reason: "not needed".into(),
                },
            )]
            .into(),
            tracked: Some(crate::tracker::TrackedRun {
                issue: Some(issue(10)),
                steps: [
                    ("build".to_owned(), issue(11)),
                    ("check".to_owned(), issue(12)),
                ]
                .into(),
                ..Default::default()
            }),
            ..PlanProgress::default()
        };

        restore_schedule_tasks(&s, &progress, &plan, &plan);

        let restored: Vec<_> = s
            .tasks
            .lock()
            .unwrap()
            .iter()
            .filter(|t| t.plan == Some(41))
            .map(|t| (t.id, t.status, t.issue.clone(), t.plan_issue.clone()))
            .collect();
        assert_eq!(
            restored,
            [
                (42, "skipped", Some(issue(11)), Some(issue(10))),
                (43, "waiting", Some(issue(12)), Some(issue(10))),
            ]
        );
        boss.agent.shutdown().await;
    }

    #[tokio::test]
    async fn only_the_live_checkpoint_holds_a_schedule_started_twice_in_one_second() {
        use crate::schedule::{Outcome, Schedule, ScheduleLink, ScheduleStore, Scheduler};
        use chrono::{Local, TimeZone};

        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        let path = profile.schedules_path();
        let dir = profile.runs_in_progress_dir();
        let text = "check @worker Check";
        let start = Local.timestamp_opt(1_700_000_000, 0).unwrap();
        let mut schedule = Schedule::new("hourly", "every 1h", text, "").unwrap();
        schedule.created_unix = start.timestamp() - 3600;
        schedule.last_run_unix = Some(start.timestamp());
        schedule.last_result = Some("running".into());
        let stale = Outcome {
            verdict: "FAIL: earlier run".into(),
            run_id: Some("run-a".into()),
            all_steps_done: None,
        };
        let live = Outcome {
            verdict: "PASS: current run".into(),
            run_id: Some("run-b".into()),
            all_steps_done: None,
        };
        for (plan, run) in [(1, "run-a"), (2, "run-b")] {
            let mut checkpoint = PlanProgress {
                run_id: run.into(),
                text: text.into(),
                plan,
                started: start.timestamp() as u64,
                steps: HashMap::from([("check".to_owned(), plan + 2)]),
                schedule: Some(ScheduleLink::of(&schedule)),
                ..PlanProgress::default()
            };
            if plan == 1 {
                checkpoint.finished.insert(
                    "check".into(),
                    StepState::Skipped {
                        reason: "earlier run stopped".into(),
                    },
                );
            }
            checkpoint.keep(&dir).unwrap();
        }
        let saved = || ScheduleStore::load(&path).unwrap().schedules.remove(0);
        schedule.active_run_id = Some("run-b".into());
        let mut running = ScheduleStore::default();
        running.add(schedule.clone());
        for order in [[1, 2], [2, 1]] {
            running.save(&path).unwrap();
            let scheduler = Scheduler::new(
                path.clone(),
                Arc::new(|s| {
                    Ok(Box::pin(std::future::ready(Outcome {
                        verdict: "PASS: next run".into(),
                        run_id: s.active_run_id,
                        all_steps_done: None,
                    })))
                }),
            );
            let (release, wait) = tokio::sync::watch::channel(false);
            for plan in order {
                let bytes = std::fs::read(PlanProgress::path(&dir, plan)).unwrap();
                let checkpoint: PlanProgress = serde_json::from_slice(&bytes).unwrap();
                let link = checkpoint.schedule.unwrap();
                if checkpoint.finished.contains_key("check") {
                    let old = Box::pin(std::future::ready(stale.clone()));
                    assert!(scheduler.adopt(&link, &checkpoint.run_id, old).is_err());
                    let before = saved();
                    link.record(&path, &stale).unwrap();
                    assert_eq!(saved(), before, "late verdict before or after adoption");
                } else {
                    let (mut wait, outcome) = (wait.clone(), live.clone());
                    let run = Box::pin(async move {
                        wait.wait_for(|go| *go).await.unwrap();
                        outcome
                    });
                    scheduler.adopt(&link, &checkpoint.run_id, run).unwrap();
                }
            }
            scheduler.release_unheld(&[]);
            assert!(scheduler.is_running("hourly"));
            let refused = scheduler.trigger("hourly").unwrap_err();
            assert!(refused.to_string().contains("already running"));
            let due = start + chrono::Duration::hours(1);
            assert!(saved().due(&due));
            assert!(scheduler.run_due(&due).is_empty());
            assert_eq!(saved().last_status(), Some("running"));
            assert_eq!(saved().active_run_id, live.run_id);
            assert_eq!(saved().last_run_id, None);
            release.send(true).unwrap();
            until("the live run ends", || !scheduler.is_running("hourly")).await;
            let ended = saved();
            assert_eq!(ended.active_run_id, None);
            assert_eq!(ended.last_result.as_ref(), Some(&live.verdict));
            assert_eq!(ended.last_run_id, live.run_id);
            ScheduleLink::of(&schedule).record(&path, &stale).unwrap();
            assert_eq!(saved(), ended);
            scheduler.trigger("hourly").unwrap();
            until("the next run ends", || !scheduler.is_running("hourly")).await;
            assert_eq!(saved().last_result.as_deref(), Some("PASS: next run"));
        }
    }

    /// The boss's model, which answers once the test lets it.
    struct HeldModel {
        asked: std::sync::atomic::AtomicBool,
        go: tokio::sync::Semaphore,
    }

    #[async_trait::async_trait]
    impl crate::llm::Executor for HeldModel {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(
            &self,
            _: &crate::llm::LlmTask,
            _: &crate::llm::TaskContext,
        ) -> anyhow::Result<crate::llm::Ran> {
            self.asked.store(true, Ordering::Relaxed);
            self.go.acquire().await?.forget();
            Ok(crate::llm::Ran::new("[]", None))
        }
    }

    #[tokio::test]
    async fn saved_runs_name_and_filter_by_their_schedule_even_after_deletion() {
        use super::super::images::tests::{boss, model};
        use crate::llm::{Executor, LlmTask, Ran, TaskContext};

        struct SmokeCheck;

        #[async_trait::async_trait]
        impl Executor for SmokeCheck {
            fn providers(&self) -> Vec<Provider> {
                vec![Provider::Copilot]
            }

            async fn execute(&self, task: &LlmTask, _: &TaskContext) -> anyhow::Result<Ran> {
                if task.prompt.contains("Fail this check") {
                    bail!("smoke check failed");
                }
                Ok(Ran::new("ok", None))
            }
        }

        let boss = boss().await;
        let worker = boss
            .peer("worker", Arc::new(SmokeCheck), vec![model("sees", false)])
            .await;
        let s = &boss.server.shared;
        let scheduler = s.scheduler.get().unwrap();
        for (name, prompt) in [("smoke", "Fail this check"), ("smoke-long", "Say hello")] {
            let body = json!({
                "name": name, "when": "every 1h", "plan": format!("check @worker model=sees {prompt}"),
            });
            let (status, added) = boss.post("/api/schedules", body).await;
            assert_eq!(status, 200, "{added}");
            scheduler.trigger(name).unwrap();
            until("the schedule finishes", || !scheduler.is_running(name)).await;
        }
        let (_, schedules) = boss.get("/api/schedules").await;
        let cli: ScheduleListing = serde_json::from_value(schedules.clone()).unwrap();
        for (i, status, count) in [(0, "failed", "0/1"), (1, "unverified", "1/1")] {
            let row = &schedules["schedules"][i];
            let verdict =
                format!("NO CLAIMS: {count} steps done (add claim: lines to prove something)");
            assert_eq!(row["last_status"], status, "{row}");
            assert_eq!(row["last_result"], verdict);
            assert_eq!(row["recent_runs"][0]["status"], status);
            assert_eq!(
                cli.schedules[i].result().unwrap(),
                format!("{status} - {verdict}")
            );
            assert!(cli.schedules[i].earlier_results().is_empty());
        }
        let smoke = &schedules["schedules"][0];
        let id = smoke["last_run_id"].as_str().unwrap();
        assert_eq!(smoke["recent_runs"][0]["id"], id);
        let (status, removed) = boss
            .call(reqwest::Method::DELETE, "/api/schedules/smoke", Value::Null)
            .await;
        assert_eq!(status, 200, "{removed}");
        let saved = RunRecord::load(&s.info.profile.runs_dir(), id).unwrap();
        assert_eq!(saved.schedule.as_deref(), Some("smoke"));
        assert!(matches!(saved.steps[0].state, StepState::Failed { .. }));
        let (_, all) = boss.get("/api/runs").await;
        let rows = all["runs"].as_array().unwrap();
        let row = rows.iter().find(|run| run["id"] == id).unwrap();
        assert_eq!(row["schedule"], "smoke");
        let (_, page) = boss.get("/api/runs?limit=1&schedule=smoke").await;
        assert_eq!(page["schedule_names"], json!(["smoke", "smoke-long"]));
        assert_eq!(page["total"], 1);
        assert_eq!(page["runs"][0]["id"], id);
        assert_eq!(page["runs"][0]["schedule"], "smoke");
        assert!(page["next"].is_null());
        worker.agent.shutdown().await;
        boss.agent.shutdown().await;
    }

    /// A scheduled run's verdict and evidence run are on its schedule before the file kept for
    /// a restart goes, while its retrospective is still drawn: an agent that stops then keeps
    /// them at its next start, instead of saying the run didn't go on. The schedule is held
    /// until the run ends.
    #[tokio::test]
    async fn a_scheduled_runs_verdict_is_kept_when_the_agent_stops_during_its_retrospective() {
        use super::super::images::tests::{Recorder, boss_with, model};
        use crate::schedule::{Launch, ScheduleStore, Scheduler};

        let held = Arc::new(HeldModel {
            asked: Default::default(),
            go: tokio::sync::Semaphore::new(0),
        });
        let boss = boss_with(Some(held.clone())).await;
        let s = boss.server.shared.clone();
        let mut profile = s.info.profile.clone();
        profile.config.copilot = Some(crate::profile::CopilotAuth::Token {
            host: "github.com".into(),
        });
        profile.save().unwrap();
        let worker = boss
            .peer(
                "worker",
                Arc::new(Recorder::default()),
                vec![model("sees", false)],
            )
            .await;
        let body = json!({
            "name": "nightly", "when": "every 1h", "plan": "check @worker model=sees Say hello",
        });
        let (status, added) = boss.post("/api/schedules", body).await;
        assert_eq!(status, 200, "{added}");
        let (status, ran) = boss.post("/api/schedules/nightly/run", Value::Null).await;
        assert_eq!(status, 200, "{ran}");
        until("the retrospective is asked for", || {
            held.asked.load(Ordering::Relaxed)
        })
        .await;

        let path = profile.schedules_path();
        let saved = || {
            let store = ScheduleStore::load(&path).unwrap();
            store.get("nightly").unwrap().clone()
        };
        let kept = std::fs::read_dir(profile.runs_in_progress_dir()).unwrap();
        assert_eq!(kept.count(), 0, "nothing goes on after a restart");
        let ended = saved();
        assert_eq!(ended.active_run_id, None);
        let run = ended.last_run_id.as_deref().expect("its evidence run");
        let run = RunRecord::load(&profile.runs_dir(), run).unwrap();
        assert_eq!(ended.last_result, Some(run.verdict_line()));
        let scheduler = s.scheduler.get().unwrap();
        assert!(scheduler.is_running_schedule(&ended), "held until it ends");
        let (_, schedules) = boss.get("/api/schedules").await;
        let cli: ScheduleListing = serde_json::from_value(schedules).unwrap();
        assert_eq!(cli.schedules[0].result().as_deref(), Some("running"));
        assert!(cli.schedules[0].earlier_results().is_empty());

        // The next start, after the agent stopped here.
        let launch: Launch = Arc::new(|_| bail!("nothing is due"));
        Scheduler::new(path.clone(), launch).release_unheld(&[]);
        assert_eq!(saved(), ended);

        held.go.add_permits(100);
        until("the run ends", || !scheduler.is_running("nightly")).await;
        assert_eq!(saved(), ended);
        worker.agent.shutdown().await;
        boss.agent.shutdown().await;
    }

    /// The release of the owner's factory agent the plan tests below recommend.
    const PIN: &str = "fin-analyst@1.0.0";

    /// The boss's web UI with `fin-analyst` 1.0.0 released and proven in its owner's factory
    /// (no MCP server, read-only access), and peer `analyst` connected, sharing its read-only
    /// `data` folder, whose model records the tasks it runs.
    async fn factory_boss() -> (
        super::super::images::tests::Boss,
        crate::factory::release::tests::Fixture,
        super::super::images::tests::Peer,
        Arc<super::super::images::tests::Recorder>,
    ) {
        use super::super::images::tests::{Recorder, boss, model};
        let boss = boss().await;
        let store = crate::factory::FactoryStore::of(&boss.server.shared.info.profile);
        let mut factory = crate::factory::release::tests::Fixture::in_store(store);
        // Its owner, the boss, signs the release and its evaluation: usable here (#3046).
        factory.owner = boss.server.shared.info.profile.identity().unwrap();
        let evaluated = factory.evaluated(
            |v| {
                v["approvers"] = json!([]);
                v["capabilities"]["mcp"] = json!([]);
                v["model"]["needs_mcp"] = json!(false);
            },
            false,
        );
        factory.release(&evaluated.id, None).unwrap();
        let recorder = Arc::new(Recorder::default());
        let analyst = boss
            .peer("analyst", recorder.clone(), vec![model("gpt-6-sol", false)])
            .await;
        (boss, factory, analyst, recorder)
    }

    /// Plan step task `id`'s record in its evidence run, once the run has ended and is saved.
    async fn recorded(
        boss: &super::super::images::tests::Boss,
        id: u64,
    ) -> crate::runs::StepRecord {
        let s = &boss.server.shared;
        let runs = s.info.profile.runs_dir();
        let saved = || {
            let task = s.tasks.lock().unwrap().iter().find(|t| t.id == id).cloned();
            let task = task.expect("the step's task");
            let run = RunRecord::load(&runs, task.run.as_deref()?).ok()?;
            run.steps
                .into_iter()
                .find(|r| Some(&r.step.id) == task.step.as_ref())
        };
        until("the step's run is saved", || saved().is_some()).await;
        saved().unwrap()
    }

    /// Issue #3048, end to end: a proven factory release suits a plan step, `POST
    /// /api/plans/agents` recommends it and `POST /api/plans/agents/accept` pins it as
    /// `agent=fin-analyst@1.0.0`. The plan check previews that release, with its provenance;
    /// the run (`POST /api/plans`) sends the step's task as it, with its instructions; and the
    /// step's signed task evidence credits exactly that release: its name, version, manifest
    /// and releaser.
    #[tokio::test]
    async fn an_accepted_factory_agent_is_pinned_previewed_run_and_credited_in_the_evidence() {
        let (boss, factory, analyst, model) = factory_boss().await;
        let text =
            "a @analyst Extract the operating margin from the quarterly reports and flag risks";
        let (status, picks) = boss
            .post("/api/plans/agents", json!({ "text": text }))
            .await;
        assert_eq!(status, 200, "{picks}");
        let pick = &picks["recommendations"][0];
        assert_eq!(
            (&pick["step"], &pick["pin"]),
            (&json!("a"), &json!(PIN)),
            "{picks}"
        );
        assert_eq!(
            pick["why"][2], "Folder data gives what it needs: read-only access.",
            "{picks}"
        );
        assert_eq!(pick["needs"]["access"], "read-only");

        let accept = json!({ "text": text, "step": "a", "agent": PIN });
        let (status, accepted) = boss.post("/api/plans/agents/accept", accept).await;
        assert_eq!(status, 200, "{accepted}");
        let pinned = accepted["text"].as_str().unwrap().to_owned();
        let plan = Plan::parse(&pinned).unwrap();
        assert_eq!(plan.steps[0].agent.as_deref(), Some(PIN), "{pinned}");
        assert_eq!(
            plan.steps[0].own_text(),
            Plan::parse(text).unwrap().steps[0].own_text()
        );
        assert_eq!(accepted["recommendations"], json!([]), "{accepted}");
        assert_eq!(accepted["kept"][0]["release"], "1.0.0", "{accepted}");

        // The preview shows the release the store has, as the run will resolve it.
        let stored = crate::factory::release::load(&factory.store, "fin-analyst", "1.0.0").unwrap();
        let release = crate::plan::AgentRelease::of(&stored);
        assert_eq!(release.signer, "alice");
        let (status, checked) = boss
            .post("/api/plans/check", json!({ "text": pinned }))
            .await;
        assert_eq!(status, 200, "{checked}");
        assert_eq!(checked["ok"], true, "{checked}");
        let previewed: Vec<&Value> = checked["problems"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["code"] == "agent-release")
            .collect();
        let line = format!("it runs agent release {PIN} ({})", release.provenance());
        assert_eq!(previewed.len(), 1, "{checked}");
        assert_eq!(
            (&previewed[0]["step"], &previewed[0]["message"]),
            (&json!("a"), &json!(line))
        );
        assert_eq!(
            checked["agents"]["kept"][0]["release"], "1.0.0",
            "{checked}"
        );

        let (status, started) = boss.post("/api/plans", json!({ "text": pinned })).await;
        assert_eq!(status, 200, "{started}");
        let step = recorded(&boss, started["steps"]["a"].as_u64().unwrap()).await;
        assert_eq!(step.step.agent.as_deref(), Some(PIN));
        let StepState::Done {
            evidence: Some(evidence),
            verified,
            ..
        } = &step.state
        else {
            panic!("{:?}", step.state);
        };
        assert!(*verified, "signed by its member for its output");
        assert_eq!(evidence.agent.as_deref(), Some(PIN));
        let credited = evidence.release.as_ref().expect("the release it ran as");
        assert_eq!(credited, &release);
        assert_eq!(
            (credited.name.as_str(), credited.version.as_str()),
            ("fin-analyst", "1.0.0")
        );
        assert_eq!(credited.manifest_sha256, stored.manifest_sha256);
        assert_eq!(credited.provenance(), release.provenance());

        let ran = model.got.lock().unwrap().clone();
        assert_eq!(ran.len(), 1);
        assert_eq!(ran[0].agent.as_deref(), Some(PIN));
        assert_eq!(ran[0].release.as_ref(), Some(&release));
        assert!(
            ran[0].prompt.contains("You analyze financial reports"),
            "with the release's instructions: {}",
            ran[0].prompt
        );
        analyst.agent.shutdown().await;
        boss.agent.shutdown().await;
    }

    /// Issue #3048: a step no proven factory agent suits is recommended none, and accepting one
    /// for it is refused; the plan check previews no release, the step runs as no agent, and
    /// its signed task evidence credits none.
    #[tokio::test]
    async fn a_step_no_factory_agent_suits_runs_as_no_agent_and_its_evidence_credits_none() {
        let (boss, _factory, analyst, model) = factory_boss().await;
        let text = "a @analyst Rename the build script";
        let (status, picks) = boss
            .post("/api/plans/agents", json!({ "text": text }))
            .await;
        assert_eq!(status, 200, "{picks}");
        assert_eq!(picks, json!({ "recommendations": [], "kept": [] }));
        let accept = json!({ "text": text, "step": "a", "agent": PIN });
        let (status, refused) = boss.post("/api/plans/agents/accept", accept).await;
        assert_eq!(status, 409, "{refused}");
        let error = refused["error"].as_str().unwrap();
        assert!(error.contains("no proven agent suits it now"), "{error}");

        let (status, checked) = boss.post("/api/plans/check", json!({ "text": text })).await;
        assert_eq!(status, 200, "{checked}");
        assert_eq!(checked["ok"], true, "{checked}");
        let problems = checked["problems"].as_array().unwrap();
        assert!(
            problems.iter().all(|p| p["code"] != "agent-release"),
            "{checked}"
        );

        let (status, started) = boss.post("/api/plans", json!({ "text": text })).await;
        assert_eq!(status, 200, "{started}");
        let step = recorded(&boss, started["steps"]["a"].as_u64().unwrap()).await;
        assert_eq!(step.step.agent, None);
        let StepState::Done {
            evidence: Some(evidence),
            verified,
            ..
        } = &step.state
        else {
            panic!("{:?}", step.state);
        };
        assert!(*verified, "signed by its member for its output");
        assert_eq!((&evidence.agent, &evidence.release), (&None, &None));
        let ran = model.got.lock().unwrap().clone();
        assert_eq!(ran.len(), 1);
        assert_eq!((&ran[0].agent, &ran[0].release), (&None, &None));
        analyst.agent.shutdown().await;
        boss.agent.shutdown().await;
    }
}
