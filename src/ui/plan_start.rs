use super::*;

#[derive(Deserialize)]
pub(super) struct PlanBody {
    pub(super) text: String,
    /// The images sent with it in the Plan box, and those its steps carry (#1401).
    #[serde(flatten)]
    pub(super) images: plan_images::PlanImages,
}

#[derive(Deserialize)]
pub(super) struct CreatePlanBody {
    pub(super) text: String,
    /// A lead session's request to run a plan, which running this edited plan approves.
    #[serde(default)]
    pub(super) develop_approval: Option<String>,
    /// The images sent with it in the Plan box, and those its steps carry (#1401).
    #[serde(flatten)]
    pub(super) images: plan_images::PlanImages,
}

pub(super) async fn create_plan_route(
    State(s): State<AppState>,
    Json(mut body): Json<CreatePlanBody>,
) -> Result<Json<Value>, ApiError> {
    // A step may name its peer by the name the owner shows it by: it is saved by its real
    // name (#1890).
    body.text = s.shown_names().real_targets(&body.text);
    if let Some(request) = body.develop_approval {
        if !body.images.images.is_empty() || !body.images.step_images.is_empty() {
            return Err(bad_request(
                "a lead session's plan is run without images: send it without them",
            ));
        }
        // Carried out in a task of its own, which a browser that goes doesn't cancel.
        let (shared, text) = (s.clone(), body.text);
        let decided = tokio::spawn(async move {
            develop::decide(&shared, &request, develop::Answer::Edited(text)).await
        })
        .await
        .map_err(|e| internal(format!("running the edited plan stopped: {e}")))??;
        return Ok(Json(json!({
            "plan": decided["result"]["plan"],
            "steps": decided["result"]["steps"],
            "develop": decided["session"]["id"],
        })));
    }
    create_plan(
        State(s),
        Json(PlanBody {
            text: body.text,
            images: body.images,
        }),
    )
    .await
}

/// Runs a plan (see [`crate::plan`]); each step shows up as a task, updated live.
/// When it ends, the run and its evidence report are saved in the profile. With images
/// (#1401), it answers with those kept with the plan too.
pub(super) async fn create_plan(
    State(s): State<AppState>,
    Json(body): Json<PlanBody>,
) -> Result<Json<Value>, ApiError> {
    s.agent.settle_peers().await;
    let started = start_plan_with_images(&s, body.text, body.images)
        .await
        .map_err(bad_request)?;
    let mut answer = json!({ "plan": started.plan, "steps": started.steps });
    if !started.images.is_empty() {
        answer["images"] = json!(started.images);
    }
    Ok(Json(answer))
}

/// A plan started by [`start_plan`].
pub(super) struct StartedPlan {
    pub(super) plan: u64,
    pub(super) run: String,
    pub(super) steps: HashMap<String, u64>,
    /// The images sent with it, kept with the plan (#1401).
    pub(super) images: Vec<crate::images::ShownImage>,
    /// The saved run's verdict line and id, when the plan ends.
    pub(super) done: tokio::task::JoinHandle<crate::schedule::Outcome>,
}

/// The target a plan step's task shows before the step starts: its peer or squad and its
/// folder, the controlled peer's name for an availability step, or who answers a
/// `@workiq` step (`workiq` or `workiq:<agent id>`).
fn first_target(step: &crate::plan::Step) -> String {
    if step.is_workiq() {
        return step.workiq_name();
    }
    if step.availability.is_some()
        && let crate::plan::Target::Peer(name) = &step.target
    {
        return name.clone();
    }
    format!(
        "{}{}",
        step.target,
        step.share
            .as_ref()
            .map(|f| format!(":{f}"))
            .unwrap_or_default()
    )
}

/// Names `peer` in the target of plan step `t`, keeping the folder its target already has.
/// An availability step names the peer it controls, not the boss that runs it.
/// A `@workiq` step has no folder: its "peer" is who answered it, whose agent id may have
/// colons of its own.
pub(super) fn step_target(t: &TaskView, peer: &str) -> String {
    if t.availability.is_some() {
        return t.target.clone();
    }
    if t.workiq {
        return peer.to_owned();
    }
    match t.target.split_once(':') {
        Some((_, folder)) => format!("{peer}:{folder}"),
        None => peer.to_owned(),
    }
}

/// The run record gives `apply_state` the result, but only the earlier task knows when
/// the step ran. Keep the new plan's own start and its link to the immediate predecessor.
pub(super) fn carry_steps(
    shared: &Shared,
    resumed: &crate::resume::Resumed,
    views: &mut [TaskView],
) {
    let tasks = shared.tasks.lock().unwrap();
    let earlier: HashMap<_, _> = tasks
        .iter()
        .filter(|t| {
            t.plan.is_some()
                && t.plan == resumed.earlier.plan
                && t.status == "done"
                && t.run.as_ref().is_none_or(|run| run == &resumed.earlier.id)
        })
        .filter_map(|t| Some((t.step.as_deref()?, t)))
        .collect();
    for view in views.iter_mut().filter(|t| t.status == "done") {
        let source = view.step.as_deref().and_then(|step| earlier.get(step));
        view.carried_from = source
            .and_then(|t| t.carried_from.clone())
            .or_else(|| resumed.carried_from(source.map(|t| t.id)));
        if let Some(t) = source {
            view.started_ms = t.started_ms;
            view.finished_ms = t.finished_ms.or(view.finished_ms);
            view.card.started_ms = t.card.started_ms;
            view.card.waits.clone_from(&t.card.waits);
            view.card.attempt = t.card.attempt;
            view.card.attempts = t.card.attempts;
            if let Some(peer) = &t.card.peer {
                view.target = step_target(view, peer);
                view.card.peer = Some(peer.clone());
            }
        }
    }
}

/// A later review can send a reused step back to run in this plan after all.
pub(super) fn clear_carried(t: &mut TaskView) {
    if t.carried_from.take().is_some() {
        t.started_ms = t.plan_run.started_ms.unwrap_or(t.started_ms);
        t.finished_ms = None;
        t.card.peer = None;
        t.card.started_ms = None;
        t.card.waits.clear();
        t.card.attempt = None;
        t.card.attempts = None;
    }
}

/// The note an ended step's card keeps: a pull request step's without why it was asked to
/// follow an open pull request.
fn ended_note(t: &TaskView, note: Option<&str>) -> Option<String> {
    if t.pull_request {
        note.and_then(crate::pulls::without_takeover)
    } else {
        note.map(str::to_owned)
    }
}

/// Shows plan step `state` on its task `t` (a step of a plan run here, or of a team
/// run this agent leads): its peer, what it is doing, and its result and evidence.
pub(super) fn apply_state(shared: &Shared, t: &mut TaskView, state: &StepState) {
    let now = shared.clock.ms();
    if !matches!(state, StepState::Done { .. }) {
        clear_carried(t);
    }
    if state.finished() {
        t.clear_review();
    }
    t.outcome = state.finished().then(|| Status::of_step(state));
    match state {
        // A step its owner stopped, or held while it waited for its peer, waits again (#1035).
        StepState::Waiting => {
            t.status = "waiting";
            t.progress = None;
            t.waiting_since_ms = None;
            t.last_round = None;
            t.rerun = None;
            // One that ended, tried again now (#2962), no longer shows its end.
            t.finished_ms = None;
            t.output = None;
            t.note = None;
            if matches!(t.approval_wait, Some(ApprovalWait::Answer { .. })) {
                t.approval_wait = None;
            }
        }
        StepState::WaitingForPeer { progress } => {
            t.status = "waiting";
            t.progress = Some(progress.clone());
            t.waiting_since_ms = None;
            t.note = None;
        }
        StepState::Running { peer, progress } => {
            // Progress updates (and a move to another squad member) keep its start.
            if t.status != "running" {
                t.started_ms = now;
            }
            if t.approval {
                t.status = "waiting";
                t.approval_wait = Some(ApprovalWait::Answer {
                    owner: t.owner_approval,
                });
            } else {
                t.status = "running";
            }
            t.target = step_target(t, peer);
            if t.pull_request
                && let Some(pull) = progress.as_ref().and_then(|progress| progress.pull.clone())
            {
                t.pull = Some(pull);
            }
            // A wait keeps its start while it waits for the same kind of thing; the boss
            // leaving a merge to its owner starts a new one (#1132).
            let waiting = progress.as_ref().and_then(|progress| progress.waiting);
            let before = t.progress.as_ref().and_then(|progress| progress.waiting);
            let left_now = progress.as_ref().is_some_and(|p| p.merge_left);
            let left_before = t.progress.as_ref().is_some_and(|p| p.merge_left);
            let same = before == waiting && left_now == left_before;
            t.waiting_since_ms = match waiting {
                Some(_) if same => t.waiting_since_ms.or(Some(now)),
                Some(_) => Some(now),
                None => None,
            };
            if let Some(round) = progress
                .as_ref()
                .and_then(|progress| progress.last_round.clone())
            {
                t.last_round = Some(round);
                t.rerun = None;
            }
            if let Some(rerun) = progress
                .as_ref()
                .and_then(|progress| progress.rerun.clone())
            {
                t.rerun = Some(rerun);
            }
            let mut progress = progress.clone();
            // Notes between polls don't repeat what it needs approved: its card keeps it.
            if t.pull_request
                && let Some(progress) = progress.as_mut()
                && progress.approvals.is_none()
            {
                progress.approvals = t.progress.as_ref().and_then(|p| p.approvals.clone());
            }
            if t.pull_request {
                // The graph's card reads it from the progress, the step's card from its note.
                if let Some(warning) = progress.as_ref().and_then(|p| p.opening_warning.clone()) {
                    t.note = Some(warning.into());
                }
            } else {
                t.note = None;
            }
            t.progress = progress;
        }
        StepState::Done {
            peer,
            output,
            evidence,
            verified,
            patch,
            model,
            note,
            pull: _,
            built_on: _,
            repo: _,
            handed_on_by: _,
        } => {
            t.status = "done";
            t.target = step_target(t, peer);
            t.output = Some(output.clone());
            t.finished_ms = Some(now);
            t.progress = None;
            t.waiting_since_ms = None;
            t.last_round = None;
            t.rerun = None;
            t.model = model.clone();
            t.note = ended_note(t, note.as_deref());
            if t.pull_request
                && let Some(warning) = evidence
                    .as_ref()
                    .and_then(|e| crate::evidence::timed_out_note(&e.checks))
            {
                t.note = Some(match &t.note {
                    Some(note) => format!("{note} {warning}"),
                    None => warning,
                });
            }
            t.evidence = evidence
                .as_ref()
                .map(|_| if *verified { "verified" } else { "unverified" });
            t.team = TeamView::of(evidence.as_ref());
            if let Some(patch) = patch.as_deref() {
                let sources = crate::preview::sources_from_patch(patch);
                t.preview_label = crate::preview::label(&sources);
                t.preview = t
                    .preview_label
                    .and_then(|_| shared.previews.add(crate::preview::site(&sources)))
                    .map(|cap| format!("/preview/{cap}/"));
            }
        }
        StepState::Failed {
            peer,
            error,
            evidence,
            verified,
            model,
            note,
            machine_stop: _,
            judged: _,
        } => {
            t.status = "failed";
            if let Some(peer) = peer {
                t.target = step_target(t, peer);
            }
            t.output = Some(error.clone());
            t.finished_ms = Some(now);
            t.progress = None;
            t.waiting_since_ms = None;
            t.last_round = None;
            t.rerun = None;
            t.model = model.clone();
            t.note = ended_note(t, note.as_deref());
            t.evidence = evidence
                .as_ref()
                .map(|_| if *verified { "verified" } else { "unverified" });
            t.team = TeamView::of(evidence.as_ref());
        }
        StepState::Skipped { reason } => {
            t.status = "skipped";
            t.output = Some(format!("Skipped: {reason}"));
            t.finished_ms = Some(now);
            t.progress = None;
            t.waiting_since_ms = None;
            t.last_round = None;
            t.rerun = None;
        }
        StepState::Cancelled { peer, by, why } => {
            t.status = "cancelled";
            if let Some(peer) = peer {
                t.target = step_target(t, peer);
            }
            t.output = Some(cancelled_by(shared, by, why.as_deref()));
            t.finished_ms = Some(now);
            t.progress = None;
            t.waiting_since_ms = None;
            t.last_round = None;
            t.rerun = None;
            t.evidence = None;
            t.team = None;
            t.preview = None;
            t.preview_label = None;
            t.model = None;
            t.note = None;
        }
    }
    // What the plan view shows of it beyond its card (#1399).
    plan_view::show_state(t, state, now, |name| {
        shared.agent.peers().into_iter().find(|p| p.name == name)
    });
}

/// A sign-off waits while the steps sent back have only their earlier results, and a review
/// that changes nothing waits while the work it reviewed is fixed (#2531).
pub(super) fn show_review_round(
    task: &mut TaskView,
    review: &crate::plan::ReviewRound,
    signoff_task: u64,
) {
    clear_carried(task);
    task.status = "waiting";
    task.progress = None;
    if task.id == signoff_task {
        let steps = review.steps.join(", ");
        let verb = if review.steps.len() == 1 { "is" } else { "are" };
        let text = if review.fix {
            format!(
                "reviews again once {steps} {verb} fixed with what it found (fix round {} of {})",
                review.round, review.allowed,
            )
        } else {
            format!(
                "asks {} again once {steps} {verb} redone (round {} of {})",
                task.target, review.round, review.allowed,
            )
        };
        task.approval_wait = Some(ApprovalWait::Redo { text });
    } else {
        task.redo = Some(RedoView {
            signoff: review.signoff.clone(),
            signoff_task,
            note: review.note.clone(),
            round: review.round,
            allowed: review.allowed,
        });
        task.approval_wait = None;
        task.finished_ms = None;
        task.model = None;
        task.note = None;
        task.preview = None;
        task.preview_label = None;
    }
}

/// Shows a tracked run's issues on its steps' tasks, and its tracking problems from
/// the `known`-th on in the feed.
pub(super) fn show_tracked(
    shared: &Shared,
    step_ids: &HashMap<String, u64>,
    tracked: &crate::tracker::TrackedRun,
    known: usize,
) {
    if known == 0
        && let Some(line) = tracked.issue_line()
    {
        shared.system(
            "info",
            format!("Tracking the run {}: {line}", tracked.place()),
        );
    }
    for (step, id) in step_ids {
        shared.update_task(*id, |t| {
            t.issue = tracked.steps.get(step).cloned();
            t.plan_issue = tracked.issue.clone();
        });
    }
    for problem in tracked.warnings(known) {
        shared.system("warn", format!("Tracker: {problem}"));
    }
}

pub(super) fn owner_approval(step: &crate::plan::Step) -> bool {
    step.approve && matches!(&step.target, crate::plan::Target::Peer(name) if name == "me")
}

#[cfg(test)]
pub(super) fn step_view(
    id: u64,
    plan_id: u64,
    step: &crate::plan::Step,
    via: Option<&'static str>,
) -> TaskView {
    step_view_at(id, plan_id, step, via, now_ms())
}

/// The task of plan step `step` (task `id` of plan `plan_id`) before it starts.
pub(super) fn step_view_at(
    id: u64,
    plan_id: u64,
    step: &crate::plan::Step,
    via: Option<&'static str>,
    started_ms: u128,
) -> TaskView {
    let target = first_target(step);
    TaskView {
        id,
        provider: step.provider,
        model: None,
        usage: None,
        prompt: step
            .availability_line()
            .unwrap_or_else(|| step.prompt.clone()),
        target: target.clone(),
        folder: None,
        status: "waiting",
        output: None,
        started_ms,
        finished_ms: None,
        stopped_ms: None,
        plan: Some(plan_id),
        step: Some(step.id.clone()),
        after: step.after.clone(),
        approval: step.approve,
        owner_approval: owner_approval(step),
        team_step: step.team.is_some(),
        availability: step.availability,
        pull_request: step.pr,
        pull: None,
        workiq: step.is_workiq(),
        workiq_ask: None,
        evidence: None,
        preview: None,
        preview_label: None,
        via,
        run: None,
        progress: None,
        waiting_since_ms: None,
        last_round: None,
        rerun: None,
        redo: None,
        approval_wait: None,
        team: None,
        for_peer: None,
        issue: None,
        plan_issue: None,
        squad: None,
        note: None,
        resumes: None,
        carried_from: None,
        shape: StepShape::of(step, None),
        paused: StepPauses::default(),
        card: StepCard::of(step, target),
        plan_run: PlanRunView::default(),
        images: Vec::new(),
        attachments: Vec::new(),
        chat: None,
        asked_again: None,
        restart: None,
        retry: None,
        outcome: None,
        cancelling: false,
    }
}

/// Starts plan `text` (`via`: another agent started it, over MCP or A2A).
pub(super) async fn start_plan(
    s: &AppState,
    text: String,
    via: Option<&'static str>,
) -> Result<StartedPlan, String> {
    start_plan_for(s, text, via, None).await
}

/// What is wrong with `plan`'s `wait:` lines (see [`crate::plan::waits::check`] and
/// [`crate::plan::waits::check_superseded`]): each as an error.
pub(super) fn wait_problems(
    s: Option<&Shared>,
    profile: &crate::profile::Profile,
    plan: &Plan,
    repos: &tracker::WorkRepos,
) -> Vec<String> {
    if plan.waits.is_empty() {
        return Vec::new();
    }
    let repo = match tracker::plans_repository(profile, plan, repos) {
        Ok(repo) => repo,
        Err(e) => return vec![format!("{e:#}")],
    };
    let running = s.map(running_plans).unwrap_or_default();
    let ending = s.map(|s| s.ending.clone()).unwrap_or_default();
    let runs_dir = profile.runs_dir();
    let mut errors = crate::plan::waits::check(&plan.waits, repo.as_deref(), |n| {
        crate::plan::waits::known_plan(&runs_dir, &running, &ending, n)
    });
    if !plan.supersedes.is_empty() {
        let squads = s
            .map(|s| s.squads.lock().unwrap().clone())
            .unwrap_or_default();
        let peers = s.map(|s| s.agent.peers()).unwrap_or_default();
        let work = crate::plan::work_repo(plan, &peers, &squads).map(|(_, slug)| slug);
        errors.extend(crate::plan::waits::check_superseded(
            &plan.waits,
            &plan.supersedes,
            repo.as_deref(),
            work,
        ));
    }
    errors
}

/// Starts plan `text` (see [`start_plan`]); lead session `session` asked for it, and follows
/// through on its run. The clones of the linked repositories its folders use are brought up
/// to date first, as a task's is before it starts (#1576): [`crate::plan::Plan::prepare`]
/// looks the skills its steps name up in them. One that can't be is read as it is, which the
/// feed says; the plan starts all the same.
pub(super) async fn start_plan_for(
    s: &AppState,
    text: String,
    via: Option<&'static str>,
    session: Option<&str>,
) -> Result<StartedPlan, String> {
    bring_clones_up(s, &text).await;
    start_plan_now(s, text, via, session)
}

/// [`start_plan`] with the images sent with it and those its steps carry (#1401): the Plan
/// box's, and From an idea's (see [`plan_images`]).
pub(super) async fn start_plan_with_images(
    s: &AppState,
    text: String,
    images: plan_images::PlanImages,
) -> Result<StartedPlan, String> {
    bring_clones_up(s, &text).await;
    start_plan_now_with(s, text, None, None, images, None)
}

pub(super) async fn start_bump(
    s: &AppState,
    text: String,
    run: &str,
    bump: crate::plan::ReleaseBump,
) -> Result<StartedPlan, String> {
    bring_clones_up(s, &text).await;
    start_plan_now_with(
        s,
        text,
        Some(release_flow::VIA),
        None,
        Default::default(),
        Some(Reserved::Release(run, bump)),
    )
}

enum Reserved<'a> {
    Release(&'a str, crate::plan::ReleaseBump),
    Schedule(&'a str, crate::schedule::ScheduleLink),
    /// With the place the boss gave it, until the start takes it.
    Backlog(&'a str, Option<crate::agent::Work>),
}

/// Starts plan `text`, which the boss has admitted as `work`: an error is about the plan.
pub(super) fn start_backlog(
    s: &AppState,
    text: String,
    run: &str,
    work: crate::agent::Work,
) -> Result<StartedPlan, String> {
    start_plan_now_with(
        s,
        text,
        Some("Backlog"),
        None,
        Default::default(),
        Some(Reserved::Backlog(run, Some(work))),
    )
}

/// Brings the clones of the linked repositories plan `text`'s folders use up to date (see
/// [`start_plan_for`]).
pub(super) async fn bring_clones_up(s: &AppState, text: &str) {
    if let Ok(plan) = Plan::parse(text) {
        let profile = s.profile_now();
        let squads = s.squads.lock().unwrap().clone();
        plan_clones(s, &profile, &plan, &s.agent.peers(), &squads).await;
    }
}

/// [`start_plan_for`] with the linked repositories' clones as they are: for the scheduler,
/// which starts its plans where it can't wait. A plan that can't start then (one names a
/// skill its folder's repository added since its clone was last brought up to date) is tried
/// again every few minutes, and [`keep_clones_current`] brings the clone up to date
/// meanwhile.
pub(super) fn start_plan_now(
    s: &AppState,
    text: String,
    via: Option<&'static str>,
    session: Option<&str>,
) -> Result<StartedPlan, String> {
    let images = plan_images::PlanImages::default();
    start_plan_now_with(s, text, via, session, images, None)
}

/// [`start_plan_now`] for the run of a schedule `link` names: its plan, shown as the
/// schedule's on Tasks, and kept with that link so it stays the schedule's after a restart.
pub(super) fn start_scheduled_plan(
    s: &AppState,
    text: String,
    run: &str,
    link: crate::schedule::ScheduleLink,
) -> Result<StartedPlan, String> {
    let images = plan_images::PlanImages::default();
    start_plan_now_with(
        s,
        text,
        Some(plan_runs::SCHEDULE_VIA),
        None,
        images,
        Some(Reserved::Schedule(run, link)),
    )
}

/// [`start_plan_now`] with `images`, kept with the plan and its steps' tasks once checked, and
/// the schedule, backlog or release that started it, if any.
fn start_plan_now_with(
    s: &AppState,
    text: String,
    via: Option<&'static str>,
    session: Option<&str>,
    images: plan_images::PlanImages,
    mut reserved: Option<Reserved<'_>>,
) -> Result<StartedPlan, String> {
    let admitted = match &mut reserved {
        Some(Reserved::Backlog(_, work)) => work.take(),
        _ => None,
    };
    let active = match admitted {
        Some(work) => work,
        None => s
            .agent
            .try_work(crate::agent::WorkKind::PlanRun)
            .map_err(|error| error.to_string())?,
    };
    let plan = Plan::parse(&text).map_err(|e| format!("{e:#}"))?;
    let profile = s.profile_now();
    let squads_now = s.squads.lock().unwrap().clone();
    let works = tracker::work_repositories(&profile, &plan, &s.agent.peers(), &squads_now);
    tracker::check_plan(&profile, &plan, &works).map_err(|err| format!("{err:#}"))?;
    let wait_errors = wait_problems(Some(s), &profile, &plan, &works);
    if !wait_errors.is_empty() {
        return Err(format!(
            "the plan was not started:\n{}",
            wait_errors.join("\n")
        ));
    }
    let kb = profile.knowledge();
    let skills = profile.skills();
    let recipients = crate::plan::Recipients::of(&s.agent, &profile);
    let errors: Vec<String> = crate::plan::preflight(
        &plan,
        &s.agent.peers(),
        &squads_now,
        &kb,
        &skills,
        &recipients,
    )
    .into_iter()
    .filter(|p| p.error)
    .map(|p| match p.step {
        Some(step) => format!("step {step}: {}", p.message),
        None => p.message,
    })
    .collect();
    if !errors.is_empty() {
        return Err(format!("the plan was not started:\n{}", errors.join("\n")));
    }
    let ready = plan.prepare(&kb, &skills).map_err(|e| format!("{e:#}"))?;
    let work = crate::plan::work_context(&profile, &plan).map_err(|e| format!("{e:#}"))?;
    // Its images, checked before anything of it is kept or shown (#1401).
    let images = plan_images::check(s, &ready, images)?;
    let plan_id = s.next_task_id.fetch_add(1, Ordering::Relaxed);
    let ids: HashMap<String, u64> = plan
        .steps
        .iter()
        .map(|step| {
            let id = s.next_task_id.fetch_add(1, Ordering::Relaxed);
            (step.id.clone(), id)
        })
        .collect();
    let mut kept = plan_images::keep(s, plan_id, &ids, &images)?;
    let repos = project_repos(s, &plan);
    let peers = s.agent.peers();
    if let Some(Reserved::Release(_, bump)) = &reserved {
        bump.ensure_enabled(
            &profile,
            plan.steps.first().and_then(|s| s.share.as_deref()),
        )
        .map_err(|e| e.to_string())?;
        let repos = tracker::work_repositories(&profile, &plan, &peers, &squads_now);
        if !repos.unknown.is_empty()
            || !repos.one().is_some_and(|r| {
                r.host.eq_ignore_ascii_case(&bump.repository.host)
                    && r.slug.eq_ignore_ascii_case(&bump.repository.slug)
            })
        {
            return Err(format!("the bump must run only in {}", bump.repository));
        }
    }
    let (run, release_bump, schedule, checkpoint) = match reserved {
        Some(Reserved::Release(run, bump)) => (run.to_owned(), Some(bump), None, Some("release")),
        Some(Reserved::Backlog(run, _)) => (run.to_owned(), None, None, Some("backlog")),
        Some(Reserved::Schedule(run, link)) => {
            (run.to_owned(), None, Some(link), Some("scheduled"))
        }
        None => (crate::runs::new_run_id(), None, None, None),
    };
    let progress = PlanProgress {
        release_bump,
        // The run's id is known from the start: each step's peer is told it.
        run_id: run.clone(),
        text,
        started: crate::runs::unix_now(),
        plan: plan_id,
        steps: ids.clone(),
        // Nothing starts before what it waits for is looked at (#1094).
        paused: crate::plan::Paused {
            waits: plan
                .waits
                .iter()
                .cloned()
                .map(crate::plan::WaitOn::new)
                .collect(),
            ..Default::default()
        },
        by_watch: develop::follow::started_by_watch(s, session),
        via: via.map(str::to_owned),
        schedule,
        ..PlanProgress::default()
    };
    if let Some(source) = checkpoint {
        // The caller can recover this run even if it stopped before recording the plan id.
        progress
            .keep(&profile.runs_in_progress_dir())
            .map_err(|e| format!("Could not checkpoint the {source} plan: {e:#}"))?;
    }
    let plan_run = PlanRunView {
        p0_issue: crate::fix_main::hold::issue_of_plan(&profile, &plan, &works),
        ..PlanRunView::of(&plan, s.clock.ms())
    };
    for step in &plan.steps {
        let id = ids[&step.id];
        let mut view = step_view_at(id, plan_id, step, via, s.clock.ms());
        view.shape = StepShape::in_plan(step, &plan, &repos);
        let prepared = ready.steps.iter().find(|r| r.id == step.id);
        let peer = plan_view::named_peer(step, &peers);
        view.card.choose(step, &plan, prepared, peer);
        view.plan_run = plan_run.clone();
        view.images = kept.steps.remove(&step.id).unwrap_or_default();
        view.attachments = kept.attached.remove(&step.id).unwrap_or_default();
        s.add_task(&view);
    }
    if let Some(session) = session {
        // Before it starts, so the session misses none of what it does.
        develop::follow::follow_run(s, session, plan_id, &run);
    }
    let done = spawn_plan(
        s,
        plan,
        ready,
        recipients,
        work,
        progress,
        PlanStart::New(active),
    );
    s.system(
        "task",
        format!(
            "Plan started: {} step{}",
            ids.len(),
            if ids.len() == 1 { "" } else { "s" }
        ),
    );
    Ok(StartedPlan {
        plan: plan_id,
        run,
        steps: ids,
        images: kept.plan,
        done,
    })
}
