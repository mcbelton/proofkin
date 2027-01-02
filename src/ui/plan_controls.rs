use super::*;
use crate::audit::{
    AuditRecord, PausePlace, PlanActionFrom, PlanPauseEvent, PlanPauseRecord, PlanWaitAction,
    PlanWaitRecord, UiPage,
};
use crate::owner_keeps::Who;
use crate::plan::{Pause, PlanAction, PlanNow, Step};

/// Who pauses or resumes a plan or a step, and where they asked (#4359).
pub(super) struct PauseCaller {
    by: String,
    from: PlanActionFrom,
    place: Option<PausePlace>,
}

impl PauseCaller {
    /// Lead session `by`, as its other changes name it.
    pub(super) fn lead(by: String) -> Self {
        Self {
            by,
            from: PlanActionFrom::Lead,
            place: None,
        }
    }

    /// The same person, through Idea `id`, whose pause or resume takes its running plan along.
    pub(super) fn idea(self, id: &str) -> Self {
        Self {
            by: self.by,
            from: PlanActionFrom::Idea,
            place: Some(PausePlace::Idea(id.to_owned())),
        }
    }

    /// The pause it asks for, as of now.
    fn pause(&self) -> Pause {
        Pause {
            from: Some(self.from),
            place: self.place.clone(),
            ..Pause::now(&self.by)
        }
    }
}

/// The page of the web UI a pause or resume names in its optional body.
#[derive(Deserialize)]
struct PausePage {
    page: UiPage,
}

/// A request with a session is recorded as the web UI's, whatever it says, and no other is: one
/// with the agent's own link is the CLI's when it says so, else the API's. That is where the
/// request says it is from, not proof of it: a script with the link can make a session too, and
/// name a page. Only requests with a session have a page, and one it can't read is left out: a
/// pause isn't refused for it.
impl axum::extract::FromRequest<AppState> for PauseCaller {
    type Rejection = ApiError;

    async fn from_request(
        request: axum::extract::Request,
        s: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let tab = request.extensions().get::<sessions::Caller>().cloned();
        let said = request.headers().get("x-proofkin-from");
        let from = if tab.is_some() {
            PlanActionFrom::WebUi
        } else if said.is_some_and(|said| said == "cli") {
            PlanActionFrom::CommandLine
        } else {
            PlanActionFrom::Api
        };
        let by = asked_by(s, tab).await?;
        let place = if from == PlanActionFrom::WebUi {
            axum::body::Bytes::from_request(request, s)
                .await
                .ok()
                .and_then(|body| serde_json::from_slice::<PausePage>(&body).ok())
                .map(|body| PausePlace::Page(body.page))
        } else {
            None
        };
        Ok(Self { by, from, place })
    }
}

/// Who sent a request, by the session it signed in with: "you" on this computer or through
/// the owner's own GitHub account, "peer LOGIN" through another the owner allows, else "a
/// token", as with the agent's link.
async fn asked_by(s: &Shared, caller: Option<sessions::Caller>) -> Result<String, ApiError> {
    if caller.as_ref().is_some_and(|c| c.local) {
        return Ok("you".to_owned());
    }
    let Some(login) = sessions::github_login_of(s, caller).await? else {
        return Ok("a token".to_owned());
    };
    let own = s.info.profile.reload().map_err(internal)?.github_com_user();
    Ok(if own.is_some_and(|own| login.eq_ignore_ascii_case(&own)) {
        "you".to_owned()
    } else {
        format!("peer {login}")
    })
}

/// Shows what is paused of a plan on its steps' cards (see [`StepPauses`]).
pub(super) fn show_pauses(
    shared: &Shared,
    steps: &HashMap<String, u64>,
    paused: &crate::plan::Paused,
) {
    for (step, id) in steps {
        let shown = StepPauses::of(paused, step);
        let unchanged = shared
            .tasks
            .lock()
            .unwrap()
            .iter()
            .find(|t| t.id == *id)
            .is_none_or(|t| t.paused == shown);
        if !unchanged {
            shared.update_task(*id, |t| t.paused = shown);
        }
    }
}

/// Where the steps and waits of the running plan of `control`, whose steps' cards are in `tasks`,
/// are now (#5226); `paused` is what holds it.
fn plan_now(control: &PlanControl, paused: &crate::plan::Paused, tasks: &[TaskView]) -> PlanNow {
    let ids: HashSet<u64> = control.steps.values().copied().collect();
    let cards: HashMap<u64, &TaskView> = (tasks.iter())
        .filter(|t| ids.contains(&t.id))
        .map(|t| (t.id, t))
        .collect();
    let steps: Vec<(&Step, &TaskView)> = control
        .plan
        .steps
        .iter()
        .filter_map(|step| {
            let id = control.steps.get(&step.id)?;
            Some((step, *cards.get(id)?))
        })
        .collect();
    let left: Vec<(&Step, &TaskView)> = (steps.iter().copied())
        .filter(|(_, t)| !t.finished())
        .collect();
    let pull_step_runs = left
        .iter()
        .any(|(_, t)| t.pull_request && t.status == "running");
    let makes_rounds =
        (left.iter()).any(|(_, t)| t.pull_request && t.status == "running" && !watched_alone(t));
    // Changes asked for at a sign-off run the steps before it again, and a failed step may be
    // tried again now.
    let runs_again = |(step, t): &(&Step, &TaskView)| {
        t.retry.as_ref().is_some_and(|retry| retry.now)
            || left
                .iter()
                .any(|(signoff, _)| crate::plan::waits::may_run_again(&control.plan, signoff, step))
    };
    PlanNow {
        unstarted: left.iter().filter(|(_, t)| !has_started(t)).count(),
        unfinished: left.len(),
        pull_step_runs,
        queues_again: makes_rounds
            || left.iter().any(|(_, t)| queued_at_peer(t))
            || steps.iter().any(runs_again),
        waits: paused.waits.iter().any(|on| !paused.cleared(&on.wait)),
    }
}

/// What the owner can do now to running plan `plan` as a whole (see
/// [`crate::plan::plan_actions`]).
fn actions_now(shared: &Shared, control: &PlanControl) -> Vec<PlanAction> {
    let paused = control.pauses.now();
    let tasks = shared.tasks.lock().unwrap();
    crate::plan::plan_actions(&plan_now(control, &paused, &tasks))
}

/// A 409 saying why, unless running plan `plan` takes `action` now: its card may have offered it
/// before the plan went on (#5226).
pub(super) fn allows(
    shared: &Shared,
    plan: u64,
    control: &PlanControl,
    action: PlanAction,
) -> Result<(), ApiError> {
    if actions_now(shared, control).contains(&action) {
        return Ok(());
    }
    let error = json!({ "error": action.refusal(plan) });
    Err((StatusCode::CONFLICT, Json(error)))
}

/// Shows what the owner can do now to plan `plan`, if it runs here, on its steps' cards (#5226).
pub(super) fn show_actions(shared: &Shared, plan: u64) {
    let control = shared.plans.lock().unwrap().get(&plan).cloned();
    let Some(control) = control else {
        return;
    };
    let ids: HashSet<u64> = control.steps.values().copied().collect();
    // Worked out again after the cards are written: what was written meanwhile from a newer state
    // isn't undone.
    loop {
        let paused = control.pauses.now();
        let (actions, stale) = {
            let tasks = shared.tasks.lock().unwrap();
            let actions = crate::plan::plan_actions(&plan_now(&control, &paused, &tasks));
            let stale: Vec<u64> = (tasks.iter())
                .filter(|t| ids.contains(&t.id) && t.plan_run.actions != actions)
                .map(|t| t.id)
                .collect();
            (actions, stale)
        };
        if stale.is_empty() {
            return;
        }
        for id in stale {
            shared.update_task(id, |t| t.plan_run.actions.clone_from(&actions));
        }
    }
}

/// [`show_actions`] of the plan that run `run` runs here.
pub(super) fn show_actions_of_run(shared: &Shared, run: &str) {
    let plan = (shared.plans.lock().unwrap().iter())
        .find(|(_, control)| control.run == run)
        .map(|(plan, _)| *plan);
    if let Some(plan) = plan {
        show_actions(shared, plan);
    }
}

/// Pauses (or with `resume`, resumes) running plan `plan`, or its step `step` (#1035), for
/// `caller`, audited and said in the activity with where it came from (#4359): what to tell its
/// owner, or a 404 for a plan that isn't running here or an unknown step, and a 409 for one
/// that already is so, a step that ended or a plan with nothing to pause (#5226).
pub(super) fn pause_plan(
    shared: &Shared,
    plan: u64,
    step: Option<&str>,
    resume: bool,
    caller: &PauseCaller,
) -> Result<String, ApiError> {
    let not_found = |what: String| (StatusCode::NOT_FOUND, Json(json!({ "error": what })));
    let conflict = |what: String| (StatusCode::CONFLICT, Json(json!({ "error": what })));
    let control = shared
        .plans
        .lock()
        .unwrap()
        .get(&plan)
        .cloned()
        .ok_or_else(|| not_found(format!("plan {plan} isn't running here")))?;
    let pauses = &control.pauses;
    let _turn = pauses.in_turn();
    // Kept with the change until it is audited, so a restart in between still audits it.
    let record = |held: &str| PlanPauseRecord {
        ts_ms: now_ms() as u64,
        plan_pause: if resume {
            PlanPauseEvent::Resume
        } else {
            PlanPauseEvent::Pause
        },
        by: caller.by.clone(),
        from: caller.from,
        place: caller.place.clone(),
        plan,
        run: control.run.clone(),
        step: step.map(str::to_owned),
        held: held.to_owned(),
    };
    let report = |record: &PlanPauseRecord| {
        shared.system("info", record.text());
        audit_pauses(shared, pauses);
    };
    let Some(step) = step else {
        return if resume {
            let record = record("its steps can start again");
            if pauses.resume_plan_as(Some(&record)) {
                report(&record);
                Ok(format!("Resumed plan {plan}."))
            } else {
                Err(conflict(format!("plan {plan} isn't paused")))
            }
        } else {
            if !pauses.plan_paused() {
                allows(shared, plan, &control, PlanAction::Pause)?;
            }
            let record = record("no step starts until you resume it");
            if pauses.pause_plan_as(caller.pause(), Some(&record)) {
                report(&record);
                Ok(format!(
                    "Paused plan {plan}: no step starts until you resume it; steps already \
                     running finish."
                ))
            } else {
                Err(conflict(format!("plan {plan} is already paused")))
            }
        };
    };
    let task = *control
        .steps
        .get(step)
        .ok_or_else(|| not_found(format!("plan {plan} has no step {step}")))?;
    let (ended, round, pull_step) = shared
        .tasks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.id == task)
        .map_or((false, None, false), |t| {
            (
                t.finished_ms.is_some(),
                pull_round_running(t),
                t.pull_request,
            )
        });
    if resume {
        let record = record(if pull_step {
            "its review, conflict and CI rounds and its merge can go on"
        } else {
            "it can run again"
        });
        return if pauses.resume_step_as(step, Some(&record)) {
            report(&record);
            Ok(format!("Resumed step {step} of plan {plan}."))
        } else {
            Err(conflict(format!("step {step} isn't paused")))
        };
    }
    if ended {
        return Err(conflict(format!("step {step} has already ended")));
    }
    // Pausing doesn't stop Microsoft 365 changes being made: none is made twice.
    let applies_changes = control
        .plan
        .steps
        .iter()
        .any(|s| s.id == step && s.applies_changes().is_some());
    // The round's own words come from its peer: they stay out of the log.
    let record = record(match (&round, pull_step) {
        (Some(_), _) => {
            "its peer stops the round in progress; no review, conflict or CI round and no merge \
             until you resume it"
        }
        (None, true) => "no review, conflict or CI round and no merge until you resume it",
        (None, false) if applies_changes => {
            "it doesn't start until you resume it; Microsoft 365 changes already being made finish"
        }
        (None, false) => "it doesn't run until you resume it",
    });
    if !pauses.pause_step_as(step, caller.pause(), Some(&record)) {
        return Err(conflict(format!("step {step} is already paused")));
    }
    report(&record);
    // Its peer stops a round in progress, and drops what it hasn't committed (#1309).
    Ok(match (round, pull_step) {
        (Some(round), _) => format!(
            "Paused step {step} of plan {plan}: its peer stops the round in progress \
             ({round}) and drops what it changed and hasn't committed; no review, conflict \
             or CI round and no merge until you resume it."
        ),
        (None, true) => format!(
            "Paused step {step} of plan {plan}: no review, conflict or CI round and no merge \
             until you resume it."
        ),
        (None, false) if applies_changes => format!(
            "Paused step {step} of plan {plan}: it doesn't start until you resume it; Microsoft \
             365 changes already being made finish."
        ),
        (None, false) => format!("Paused step {step} of plan {plan} until you resume it."),
    })
}

/// What a pull request step's card says its round in progress does, if one runs (#1309):
/// its peer follows an open pull request and works on it (a conflict, review or CI round,
/// or the checks of a head without CI), rather than waiting for something.
fn pull_round_running(t: &TaskView) -> Option<String> {
    use crate::protocol::Phase;
    let progress = t.progress.as_ref()?;
    let working = matches!(
        progress.phase,
        Phase::PullRequest | Phase::Running | Phase::Checking | Phase::Committing
    ) && progress.waiting.is_none();
    (t.pull_request && t.status == "running" && t.pull.is_some() && working)
        .then(|| crate::runs::one_line(&progress.text))
}

pub(super) async fn pause_plan_route(
    State(s): State<AppState>,
    Path(id): Path<u64>,
    caller: PauseCaller,
) -> Result<Json<Value>, ApiError> {
    let message = pause_plan(&s, id, None, false, &caller)?;
    Ok(Json(json!({ "message": message })))
}

pub(super) async fn resume_plan_route(
    State(s): State<AppState>,
    Path(id): Path<u64>,
    caller: PauseCaller,
) -> Result<Json<Value>, ApiError> {
    let message = pause_plan(&s, id, None, true, &caller)?;
    Ok(Json(json!({ "message": message })))
}

pub(super) async fn pause_step_route(
    State(s): State<AppState>,
    Path((id, step)): Path<(u64, String)>,
    caller: PauseCaller,
) -> Result<Json<Value>, ApiError> {
    let message = pause_plan(&s, id, Some(&step), false, &caller)?;
    Ok(Json(json!({ "message": message })))
}

pub(super) async fn resume_step_route(
    State(s): State<AppState>,
    Path((id, step)): Path<(u64, String)>,
    caller: PauseCaller,
) -> Result<Json<Value>, ApiError> {
    let message = pause_plan(&s, id, Some(&step), true, &caller)?;
    Ok(Json(json!({ "message": message })))
}

/// Holds (or with `release`, releases) the merge of pull request step `step` of running plan
/// `plan` for `by` (#1125), audited and said in the activity: what to tell its owner, or a
/// 404 for a plan that isn't running here or an unknown step, a 400 for a step that isn't a
/// pull request step, and a 409 for one that already is so or a step that ended. `from` is
/// where the ask came from (#1198), as the audit record and the activity say.
pub(super) fn hold_merge(
    shared: &Shared,
    plan: u64,
    step: &str,
    release: bool,
    by: &str,
    from: MergeHoldFrom,
) -> Result<String, ApiError> {
    hold_merge_from(shared, plan, step, release, by, Some(from))
}

/// [`hold_merge`], from where `from` says, or from no place (none) for what released it on
/// its own: the end of the review round a lead's hold waited for, say (#2339).
pub(super) fn hold_merge_from(
    shared: &Shared,
    plan: u64,
    step: &str,
    release: bool,
    by: &str,
    from: Option<MergeHoldFrom>,
) -> Result<String, ApiError> {
    let not_found = |what: String| (StatusCode::NOT_FOUND, Json(json!({ "error": what })));
    let conflict = |what: String| (StatusCode::CONFLICT, Json(json!({ "error": what })));
    let control = shared
        .plans
        .lock()
        .unwrap()
        .get(&plan)
        .cloned()
        .ok_or_else(|| not_found(format!("plan {plan} isn't running here")))?;
    let task = *control
        .steps
        .get(step)
        .ok_or_else(|| not_found(format!("plan {plan} has no step {step}")))?;
    let (pull_request, ended, pull) = shared
        .tasks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.id == task)
        .map(|t| (t.pull_request, t.finished_ms.is_some(), t.pull.clone()))
        .unwrap_or_default();
    if !pull_request {
        return Err(bad_request(format!(
            "step {step} of plan {plan} isn't a pull request step"
        )));
    }
    if ended {
        return Err(conflict(format!("step {step} has already ended")));
    }
    let (event, message) = if release {
        if !control.pauses.release_merge(step) {
            return Err(conflict(format!("step {step}'s merge isn't held")));
        }
        (
            crate::audit::MergeHoldEvent::Release,
            format!(
                "Released the merge hold of step {step} of plan {plan}: the boss merges it once \
                 it is ready."
            ),
        )
    } else {
        if !control.pauses.hold_merge_from(step, by, from) {
            return Err(conflict(format!("step {step}'s merge is already held")));
        }
        (
            crate::audit::MergeHoldEvent::Hold,
            format!(
                "Held the merge of step {step} of plan {plan}: it stays ready, and the boss \
                 merges it only once you release the hold."
            ),
        )
    };
    shared.agent.report_merge_hold(
        &shared.info.profile,
        &crate::audit::MergeHoldRecord {
            ts_ms: now_ms() as u64,
            merge_hold: event,
            by: by.to_owned(),
            from,
            // The running plan's run (the step's task has it only once the run is saved), so
            // a resume of it knows its holds and releases (#2454).
            run: Some(control.run.clone()),
            step: Some(step.to_owned()),
            pull: pull.map(|pull| pull.url),
            carried: None,
        },
    );
    Ok(message)
}

pub(super) async fn hold_step_route(
    State(s): State<AppState>,
    Path((id, step)): Path<(u64, String)>,
) -> Result<Json<Value>, ApiError> {
    let message = hold_merge(&s, id, &step, false, "you", MergeHoldFrom::WebUi)?;
    Ok(Json(json!({ "message": message })))
}

/// Only a step card's Release hold… and the Merging card's held pull requests ask this.
pub(super) async fn release_step_route(
    State(s): State<AppState>,
    Path((id, step)): Path<(u64, String)>,
) -> Result<Json<Value>, ApiError> {
    let message = hold_merge(&s, id, &step, true, "you", MergeHoldFrom::WebUi)?;
    Ok(Json(json!({ "message": message })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HoldPullRequest {
    pr: String,
}

/// Who asks for an owner-only pull request action (#3040, #3975, #3976).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum OwnerAsker {
    /// The owner: on this computer ("you"), or signed in with their own GitHub account.
    Owner { by: String },
    /// Someone else signed in with a GitHub account the owner allowed in the web UI.
    Peer(String),
    /// The agent's link, or a session it made, at an allowed host: it doesn't say who opened it.
    LinkSession,
    /// The owner's stand-in, which answers for them but never approves such a change.
    #[cfg_attr(not(test), allow(dead_code))]
    StandIn,
}

/// Who asks, for a request that came straight from this computer (`local`), or signed in with
/// GitHub account `login`, where the profile's own account is `own`.
pub(super) fn owner_asker(local: bool, login: Option<&str>, own: Option<&str>) -> OwnerAsker {
    if local {
        return OwnerAsker::Owner { by: "you".into() };
    }
    match (login, own) {
        (Some(login), Some(own)) if login.eq_ignore_ascii_case(own) => OwnerAsker::Owner {
            by: login.to_owned(),
        },
        (Some(login), _) => OwnerAsker::Peer(login.to_owned()),
        (None, _) => OwnerAsker::LinkSession,
    }
}

impl OwnerAsker {
    pub(super) async fn identify(
        s: &Shared,
        local: bool,
        caller: Option<sessions::Caller>,
    ) -> Result<Self, ApiError> {
        let login = sessions::github_login_of(s, caller).await?;
        // The profile's account now: its owner may have connected another since the start.
        let own = s.info.profile.reload().map_err(internal)?.github_com_user();
        Ok(owner_asker(local, login.as_deref(), own.as_deref()))
    }

    pub(super) fn require_owner(&self, action: &str) -> Result<&String, ApiError> {
        let who = match self {
            Self::Owner { by } => return Ok(by),
            Self::Peer(login) => format!("{login} isn't its owner"),
            Self::LinkSession => "a link's session doesn't say who opened it".to_owned(),
            Self::StandIn => "the stand-in can't make this decision".to_owned(),
        };
        let error = format!(
            "only the plan's owner may {action}, from this computer \
             or signed in with their own GitHub account: {who}"
        );
        Err((StatusCode::FORBIDDEN, Json(json!({ "error": error }))))
    }
}

/// The `.proofkin/` change its owner approves: as their card showed it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MergeAsOwner {
    files: Vec<String>,
    diff_hash: String,
}

/// The most a Merge as owner request may send: room for the 3,000 files a host lists of a pull
/// request (see [`crate::pulls::MergeHost::changed_files`]), at over 1 KiB a path.
const MERGE_AS_OWNER_BODY: usize = 4 * 1024 * 1024;

/// Merge as owner (#3040): its owner approves the `.proofkin/` change of a pull request step
/// whose merge the boss left to them, as their card showed it, and the boss merges it through
/// its merge queue.
pub(super) async fn merge_as_owner_route(
    State(s): State<AppState>,
    Path((id, step)): Path<(u64, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let local = super::is_local_request(&s, &req);
    let caller = req.extensions().get::<super::sessions::Caller>().cloned();
    let asker = OwnerAsker::identify(&s, local, caller).await?;
    let body = axum::body::to_bytes(req.into_body(), MERGE_AS_OWNER_BODY)
        .await
        .map_err(|_| bad_request("the request's body is too large"))?;
    let ask: MergeAsOwner = serde_json::from_slice(&body)
        .map_err(|error| bad_request(format!("give the files and diff_hash: {error}")))?;
    let message = merge_as_owner(&s, id, &step, &asker, &ask)?;
    Ok(Json(json!({ "message": message })))
}

/// Approves for `asker` the `.proofkin/` change of pull request step `step` of running plan
/// `plan` that `ask` names: audited, kept with the run, and said in the activity. What to tell
/// the owner, who may approve the same change again to no effect; a 403 for anyone but the
/// owner, a 404 for a plan that isn't running here or an unknown step, and a 409 when the boss
/// hasn't left such a change to its owner or it differs from the one asked.
fn merge_as_owner(
    shared: &Shared,
    plan: u64,
    step: &str,
    asker: &OwnerAsker,
    ask: &MergeAsOwner,
) -> Result<String, ApiError> {
    let conflict = |what: String| (StatusCode::CONFLICT, Json(json!({ "error": what })));
    let not_found = |what: String| (StatusCode::NOT_FOUND, Json(json!({ "error": what })));
    let by = asker.require_owner("merge a .proofkin/ change as owner")?;
    let control = shared
        .plans
        .lock()
        .unwrap()
        .get(&plan)
        .cloned()
        .ok_or_else(|| not_found(format!("plan {plan} isn't running here")))?;
    let task = *control
        .steps
        .get(step)
        .ok_or_else(|| not_found(format!("plan {plan} has no step {step}")))?;
    let left = shared
        .tasks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.id == task && t.pull_request && t.finished_ms.is_none())
        .and_then(|t| {
            let change = t.progress.as_ref()?.owner_merge.as_deref()?.clone();
            Some((change, t.pull.clone()))
        });
    let Some((change, pull)) = left else {
        return Err(conflict(format!(
            "the boss hasn't left a .proofkin/ change of step {step} to you"
        )));
    };
    if change.head.is_empty() || change.base.is_empty() || change.base_commit.is_empty() {
        return Err(conflict(format!(
            "wait for the boss to check the head and base of step {step} again"
        )));
    }
    let mut files = ask.files.clone();
    files.sort();
    files.dedup();
    if files != change.files || ask.diff_hash != change.diff_hash {
        return Err(conflict(format!(
            "the .proofkin/ change of step {step} differs from the one you looked at: look at \
             it again ({})",
            change.files.join(", ")
        )));
    }
    let approval = crate::plan::OwnerMergeApproval {
        by: by.clone(),
        at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        head: change.head.clone(),
        base: change.base.clone(),
        base_commit: change.base_commit.clone(),
        files: change.files.clone(),
        diff_hash: change.diff_hash.clone(),
    };
    let files = change.files.join(", ");
    // The same change, approved already (from another tab, say): nothing more to note.
    if !control.pauses.approve_owner_merge(step, approval.clone()) {
        return Ok(format!(
            "The .proofkin/ change of step {step} ({files}) is approved already: the boss merges \
             it through its merge queue once its turn comes."
        ));
    }
    AuditLog::new(shared.info.profile.audit_path()).record_owner_merge(
        crate::audit::OwnerMergeRecord {
            ts_ms: 0,
            owner_merge: crate::audit::OwnerMergeEvent::Approved,
            by: by.clone(),
            run: control.run.clone(),
            step: step.to_owned(),
            pull: pull.as_ref().map(|pull| pull.url.clone()),
            head: approval.head,
            base: approval.base,
            base_commit: approval.base_commit,
            files: approval.files,
            diff_hash: approval.diff_hash,
        },
    );
    shared.system(
        "info",
        format!(
            "Merge as owner: {by} approved the .proofkin/ change of step {step} ({files}): the \
             boss merges it through its merge queue"
        ),
    );
    Ok(format!(
        "Approved the .proofkin/ change of step {step} ({files}): the boss merges it through its \
         merge queue once its turn comes."
    ))
}

/// A hold or release of pull request `pr`: `from` is `command_line` from `proofkin pr`, and
/// left out by other clients of the API (#1198).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HoldPullRequestAsk {
    pr: String,
    #[serde(default)]
    from: Option<MergeHoldFrom>,
}

/// The running plan and pull request step of pull request `pr` (its number or URL), or a
/// 404 if none here has it, and a 409 if several pull requests have its number.
fn pull_request_step(shared: &Shared, pr: &str) -> Result<(u64, String), ApiError> {
    let pr = pr.trim();
    let url = |text: &str| text.trim_end_matches('/').to_ascii_lowercase();
    let number = pr.trim_start_matches('#').parse::<u64>().ok();
    if number.is_none() && !pr.starts_with("https://") {
        return Err(bad_request("give a pull request number or its HTTPS URL"));
    }
    let plans: HashSet<u64> = shared.plans.lock().unwrap().keys().copied().collect();
    let found: Vec<(u64, String, String)> = shared
        .tasks
        .lock()
        .unwrap()
        .iter()
        .filter(|t| t.pull_request && t.finished_ms.is_none())
        .filter_map(|t| {
            let (plan, step, pull) = (t.plan?, t.step.clone()?, t.pull.as_ref()?);
            let matches = match number {
                Some(number) => pull.number == number,
                None => url(&pull.url) == url(pr),
            };
            (matches && plans.contains(&plan)).then(|| (plan, step, url(&pull.url)))
        })
        .collect();
    let urls: HashSet<&str> = found.iter().map(|(.., url)| url.as_str()).collect();
    if urls.len() > 1 {
        let mut urls: Vec<_> = urls.into_iter().collect();
        urls.sort_unstable();
        return Err((
            StatusCode::CONFLICT,
            Json(json!({ "error": format!(
                "pull request {pr} is in more than one repository; give its URL: {}",
                urls.join(", ")
            ) })),
        ));
    }
    found
        .into_iter()
        .next()
        .map(|(plan, step, _)| (plan, step))
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(json!({
                    "error": format!("no running pull request step has pull request {pr}")
                })),
            )
        })
}

pub(super) async fn hold_pull_request(
    State(s): State<AppState>,
    body: Result<Json<HoldPullRequestAsk>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(ask) = body.map_err(|error| bad_request(error.body_text()))?;
    let (plan, step) = pull_request_step(&s, &ask.pr)?;
    let from = ask.from.unwrap_or(MergeHoldFrom::Api);
    let message = hold_merge(&s, plan, &step, false, "you", from)?;
    Ok(Json(json!({ "message": message })))
}

pub(super) async fn release_pull_request(
    State(s): State<AppState>,
    body: Result<Json<HoldPullRequestAsk>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(ask) = body.map_err(|error| bad_request(error.body_text()))?;
    let (plan, step) = pull_request_step(&s, &ask.pr)?;
    let from = ask.from.unwrap_or(MergeHoldFrom::Api);
    let message = hold_merge(&s, plan, &step, true, "you", from)?;
    Ok(Json(json!({ "message": message })))
}

/// What pull request `pr` (its number or URL) still needs approved, and by whom, as its
/// running step last read it (#1126): its approvals line, or a 409 before it has read them.
pub(super) async fn pull_request_approvals(
    State(s): State<AppState>,
    body: Result<Json<HoldPullRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(ask) = body.map_err(|error| bad_request(error.body_text()))?;
    let (plan, step) = pull_request_step(&s, &ask.pr)?;
    let found = s
        .tasks
        .lock()
        .unwrap()
        .iter()
        .find(|t| {
            t.plan == Some(plan)
                && t.step.as_deref() == Some(step.as_str())
                && t.pull_request
                && t.finished_ms.is_none()
        })
        .and_then(|t| {
            Some((
                t.pull.as_ref()?.number,
                t.progress.as_ref()?.approvals.clone()?,
            ))
        });
    let Some((number, approvals)) = found else {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({
                "error": format!(
                    "pull request {}: its step hasn't read its approvals yet",
                    ask.pr.trim()
                )
            })),
        ));
    };
    let now = u64::try_from(now_ms()).unwrap_or(u64::MAX);
    let message = format!("Pull request #{number}: {}", approvals.summary(now));
    Ok(Json(json!({ "message": message, "approvals": approvals })))
}

/// Asks the boss to try again the merge of pull request `pr` (its number or URL) it left
/// to its owner (#1132): it checks the pull request and merges it as it would have done
/// itself. A 409 if the boss hasn't left that merge to its owner. The ask names the head its
/// card showed (`head`): one that names none, or a head that isn't the pull request's ready
/// head now, is refused with `"reason": "changed"` (#2623, see [`crate::approval_bound`]).
pub(super) async fn merge_pull_request(
    State(s): State<AppState>,
    body: Result<Json<MergePullRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(ask) = body.map_err(|error| bad_request(error.body_text()))?;
    let (plan, step) = pull_request_step(&s, &ask.pr)?;
    let message = retry_merge(&s, plan, &step, ask.head.as_deref())?;
    Ok(Json(json!({ "message": message })))
}

/// An ask to try a merge left to its owner again, or to merge it anyway: pull request `pr`, of
/// the head its card showed.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MergePullRequest {
    pr: String,
    #[serde(default)]
    head: Option<String>,
}

/// Asks the boss to try again the merge of pull request step `step` of running plan `plan`
/// that it left to its owner, of head `head`, as its card showed it: what to tell the owner,
/// or a 404 for a plan that isn't running here or an unknown step, and a 409 when the boss
/// hasn't left that merge to its owner, or when `head` is missing or isn't its ready head now.
fn retry_merge(
    shared: &Shared,
    plan: u64,
    step: &str,
    head: Option<&str>,
) -> Result<String, ApiError> {
    let not_found = |what: String| (StatusCode::NOT_FOUND, Json(json!({ "error": what })));
    let control = shared
        .plans
        .lock()
        .unwrap()
        .get(&plan)
        .cloned()
        .ok_or_else(|| not_found(format!("plan {plan} isn't running here")))?;
    let task = *control
        .steps
        .get(step)
        .ok_or_else(|| not_found(format!("plan {plan} has no step {step}")))?;
    let left = shared
        .tasks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.id == task && t.pull_request && t.finished_ms.is_none())
        .filter(|t| t.progress.as_ref().is_some_and(|p| p.merge_left))
        .and_then(|t| {
            let ready = t.progress.as_ref()?.ready_pull_request.as_ref();
            Some((t.pull.clone()?, ready.map(|ready| ready.head.clone())))
        });
    let Some((pull, ready)) = left else {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({
                "error": format!("the boss hasn't left the merge of step {step} to you")
            })),
        ));
    };
    let number = pull.number;
    let Some(ready) = ready else {
        return Err(super::changed_since(format!(
            "{}: pull request #{number} has no head ready to merge now",
            crate::approval_bound::CHANGED_SINCE
        )));
    };
    match crate::approval_bound::check(&ready, head) {
        Ok(()) => {}
        Err(crate::approval_bound::Stale::Missing) => {
            return Err(super::changed_since(format!(
                "name the head of pull request #{number} you merge, as its card shows it (or \
                 --head of proofkin pr merge): its head is {ready} now"
            )));
        }
        Err(crate::approval_bound::Stale::Changed) => {
            return Err(super::changed_since(format!(
                "{}: pull request #{number}'s head is {ready} now, not {}",
                crate::approval_bound::CHANGED_SINCE,
                head.unwrap_or_default().trim()
            )));
        }
    }
    control.pauses.retry_merge_of(step, &ready);
    Ok(format!(
        "Asked the boss to check pull request #{number} and merge it again."
    ))
}

/// Releases pull request `pr` (its number or URL) from the hold of its repository's failing
/// main (#1879, Merge anyway): the boss merges it once it is ready, though main is failing.
/// Only its owner releases one that a setting keeps with them (#4620).
pub(super) async fn merge_anyway_pull_request(
    State(s): State<AppState>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    use axum::extract::FromRequest;

    let local = super::is_local_request(&s, &req);
    let caller = req.extensions().get::<super::sessions::Caller>().cloned();
    let asker = OwnerAsker::identify(&s, local, caller).await?;
    let Json(ask) = Json::<MergePullRequest>::from_request(req, &())
        .await
        .map_err(|error| bad_request(error.body_text()))?;
    let (plan, step) = pull_request_step(&s, &ask.pr)?;
    let message = merge_anyway(&s, plan, &step, &asker, ask.head.as_deref())?;
    Ok(Json(json!({ "message": message })))
}

/// Releases the pull request of step `step` of running plan `plan` from the hold of the issue
/// that says its repository's main is failing, as its card shows it: audited and said in the
/// activity. Where a setting keeps the merge with its owner (#4620), the boss merges its ready
/// head for them, and no other. What to tell the owner, or a 404 for a plan that isn't running
/// here or an unknown step, a 403 when `asker` isn't the owner of a kept merge, and a 409 when
/// no failing main holds it, it was released already, or a kept merge's `head`, which its card
/// showed, is missing or isn't its ready head now.
fn merge_anyway(
    shared: &Shared,
    plan: u64,
    step: &str,
    asker: &OwnerAsker,
    head: Option<&str>,
) -> Result<String, ApiError> {
    let not_found = |what: String| (StatusCode::NOT_FOUND, Json(json!({ "error": what })));
    let conflict = |what: String| (StatusCode::CONFLICT, Json(json!({ "error": what })));
    let control = shared
        .plans
        .lock()
        .unwrap()
        .get(&plan)
        .cloned()
        .ok_or_else(|| not_found(format!("plan {plan} isn't running here")))?;
    let task = *control
        .steps
        .get(step)
        .ok_or_else(|| not_found(format!("plan {plan} has no step {step}")))?;
    let held = shared
        .tasks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.id == task && t.pull_request && t.finished_ms.is_none())
        .and_then(|t| {
            let progress = t.progress.as_ref()?;
            let kept = (progress.merge_by.as_ref()).is_some_and(|by| by.who == Who::Owner);
            Some((
                t.pull.clone()?,
                **progress.main_failing.as_ref()?,
                kept,
                (progress.ready_pull_request.as_ref()).map(|ready| ready.head.clone()),
            ))
        });
    let Some((pull, issue, kept, ready)) = held else {
        return Err(conflict(format!(
            "step {step}'s pull request isn't held while main is failing"
        )));
    };
    let released = if kept {
        asker.require_owner("merge a pull request a setting keeps with them")?;
        let Some(ready) = ready else {
            return Err(super::changed_since(format!(
                "{}: pull request #{} has no head ready to merge now",
                crate::approval_bound::CHANGED_SINCE,
                pull.number
            )));
        };
        match crate::approval_bound::check(&ready, head) {
            Ok(()) => {}
            Err(crate::approval_bound::Stale::Missing) => {
                return Err(super::changed_since(format!(
                    "name the head of pull request #{} you merge, as its card shows it: its head \
                     is {ready} now",
                    pull.number
                )));
            }
            Err(crate::approval_bound::Stale::Changed) => {
                return Err(super::changed_since(format!(
                    "{}: pull request #{}'s head is {ready} now, not {}",
                    crate::approval_bound::CHANGED_SINCE,
                    pull.number,
                    head.unwrap_or_default().trim()
                )));
            }
        }
        control.pauses.merge_anyway_of(step, issue, &ready)
    } else {
        control.pauses.merge_anyway(step, issue)
    };
    if !released {
        return Err(conflict(format!(
            "pull request #{} was already released to merge anyway",
            pull.number
        )));
    }
    let repo = pull.repository().map(|(_, slug)| slug).unwrap_or_default();
    AuditLog::new(shared.info.profile.audit_path()).record_fix_main(crate::audit::FixMainRecord {
        ts_ms: 0,
        fix_main: crate::audit::FixMainEvent::MergeAnyway,
        repo: repo.clone(),
        issue,
        plan: Some(plan),
        priority: None,
        pull: Some(pull.number),
    });
    shared.system(
        "info",
        format!(
            "Merge anyway: you released pull request #{} of {repo} from the hold of #{issue}: \
             the boss merges it once it is ready, though main is failing",
            pull.number
        ),
    );
    Ok(format!(
        "Released pull request #{}: the boss merges it once it is ready, though main is failing \
         (#{issue}).",
        pull.number
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MergeFreezeSetting {
    frozen: bool,
    /// Where it came from (#1198): the web UI and `proofkin plans merge` say; other clients
    /// of the API leave it out.
    #[serde(default)]
    from: Option<MergeHoldFrom>,
}

fn merge_freeze_json(profile: &Profile) -> Value {
    json!({ "freeze": profile.config.plan_merge_freeze.as_ref().map(PauseView::from) })
}

/// Whether every merge of the profile's plan runs is held (`proofkin plans merge freeze`,
/// #1125), by whom and since when.
pub(super) async fn merge_freeze_setting(
    State(s): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(bad_request)?;
    Ok(Json(merge_freeze_json(&profile)))
}

/// Holds every merge, or releases that (single holds stay), for `by`: audited and said in
/// the activity; a 409 if it already is so.
pub(super) async fn change_merge_freeze_setting(
    State(s): State<AppState>,
    body: Result<Json<MergeFreezeSetting>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(setting) = body.map_err(|error| bad_request(error.body_text()))?;
    let changed =
        crate::plan::freeze_merges(&s.info.profile, setting.frozen, "you").map_err(bad_request)?;
    let Some(mut record) = changed else {
        let error = if setting.frozen {
            "every merge is already held"
        } else {
            "merges aren't all held"
        };
        return Err((StatusCode::CONFLICT, Json(json!({ "error": error }))));
    };
    record.from = Some(setting.from.unwrap_or(MergeHoldFrom::Api));
    s.agent.report_merge_hold(&s.info.profile, &record);
    s.send(json!({ "type": "plan-settings" }));
    let profile = s.info.profile.reload().map_err(bad_request)?;
    let mut answer = merge_freeze_json(&profile);
    answer["message"] = json!(if setting.frozen {
        "Held every merge: no pull request merges until you release them."
    } else {
        "Released every merge; pull requests held one by one stay held."
    });
    Ok(Json(answer))
}

/// `target`, a plan step card's peer or squad and folder, moved to `to`: same folder.
pub(super) fn moved_target(target: &str, to: &crate::plan::Target) -> String {
    match target.split_once(':') {
        Some((_, folder)) => format!("{to}:{folder}"),
        None => to.to_string(),
    }
}

/// Shows where moved steps that haven't started go on their cards (#1050).
pub(super) fn show_moves(
    shared: &Shared,
    steps: &HashMap<String, u64>,
    moves: &crate::plan::Moves,
) {
    for (step, to) in moves {
        let Some(id) = steps.get(step) else {
            continue;
        };
        let target = shared
            .tasks
            .lock()
            .unwrap()
            .iter()
            .find(|t| t.id == *id && t.status == "waiting" && t.finished_ms.is_none())
            .map(|t| (moved_target(&t.target, to), t.target.clone()));
        if let Some((target, before)) = target
            && target != before
        {
            shared.update_task(*id, |t| {
                t.target = target;
                let who = moved_target(&t.card.who, to);
                t.card.moved(to, who);
            });
        }
    }
}

/// Whether plan step task `t` started on its peer: it runs and its peer said it does more
/// than wait for a free slot (or for the peer to resume, or to reconnect).
fn step_started(t: &TaskView) -> bool {
    use crate::protocol::Phase;
    t.status == "running"
        && t.progress.as_ref().is_some_and(|progress| {
            !matches!(
                progress.phase,
                Phase::Queued | Phase::PeerPaused | Phase::Reconnecting
            )
        })
}

/// Whether plan step task `t`, which hasn't ended, has started: its peer said that it works on
/// it (one that did still has while it reconnects, queues again or is taken up again after a
/// restart), not only this agent that it sent it there; or it is a sign-off that asks for its
/// answer, or a step this agent runs itself, which has no peer to say so.
fn has_started(t: &TaskView) -> bool {
    matches!(t.approval_wait, Some(ApprovalWait::Answer { .. }))
        || (t.status == "running"
            && (t.card.ran || t.workiq || t.availability.is_some() || watched_alone(t)))
}

/// Whether this agent itself watches the pull request of plan step task `t`, for merging only,
/// as its peer is gone: it makes no rounds, which would wait for room.
fn watched_alone(t: &TaskView) -> bool {
    t.pull_request && t.card.peer.as_deref() == Some("you")
}

/// Whether plan step task `t` waits in its peer's queue.
fn queued_at_peer(t: &TaskView) -> bool {
    use crate::protocol::Phase;
    t.status == "running"
        && (t.progress.as_ref())
            .is_some_and(|p| matches!(p.phase, Phase::Queued | Phase::PeerPaused))
}

/// When Move to… moves a running step (#1600): now, stopping it on its peer, or once the
/// attempt its model is on, or a pull request step's round in progress, has ended. A step's
/// last attempt ends the step, so such a step only moves now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum MoveWhen {
    #[default]
    Now,
    AttemptEnd,
}

/// How [`move_step_of`] moves a running step: `when`, and whether moving it now to the peer it
/// runs on starts it again there (`again`, #4360), as its owner's own Move to… does. A lead
/// session's move and one of several steps at once leave such a step alone.
#[derive(Clone, Copy)]
struct MoveHow {
    when: MoveWhen,
    again: bool,
}

/// What running plan step task `t` is in the middle of (#1600): the attempt its model is on,
/// or a pull request step's round in progress, as its peer said; none for a pull request step
/// that waits between rounds.
struct InProgress {
    round: Option<String>,
    attempt: Option<u32>,
    attempts: Option<u32>,
}

impl InProgress {
    fn of(t: &TaskView) -> Option<Self> {
        if t.pull_request && pull_round_running(t).is_none() {
            return None;
        }
        let progress = t.progress.as_ref();
        let so_far = &t.card.so_far;
        Some(Self {
            round: so_far.round.clone(),
            attempt: so_far.attempt.or_else(|| progress?.attempt),
            // Its plan's, until its peer says.
            attempts: so_far
                .attempts
                .or_else(|| progress?.attempts)
                .or(t.card.attempts),
        })
    }

    /// Whether it is the last attempt of a step that isn't a pull request step (`pull`): that
    /// attempt ends the step, done or failed, so the step can't move once it ends, only now.
    /// Most steps make one attempt. A pull request step's round ends with the step waiting
    /// again.
    fn last_attempt(&self, pull: bool) -> bool {
        !pull && self.attempt.unwrap_or(1) >= self.attempts.unwrap_or(1)
    }

    /// "attempt 2 of 3", once its peer said which.
    fn attempt_words(&self) -> Option<String> {
        let n = self.attempt?;
        Some(match self.attempts {
            Some(of) => format!("attempt {n} of {of}"),
            None => format!("attempt {n}"),
        })
    }

    /// What ends first (`pull`: a pull request step): its round ("review round 1 of 3"), or
    /// the attempt its model is on ("attempt 2 of 3").
    fn what(&self, pull: bool) -> String {
        match (&self.round, pull) {
            (Some(round), _) => round.clone(),
            (None, true) => "its round in progress".to_owned(),
            (None, false) => self
                .attempt_words()
                .unwrap_or_else(|| "its attempt in progress".to_owned()),
        }
    }

    /// How far it got, in words: "attempt 2 of 3: 14 tool calls, 3 edits to 2 files; running
    /// check test", its round first for a pull request step; `activity`: what the model did
    /// in it, `check`: the check it runs.
    fn words(
        &self,
        pull: bool,
        activity: Option<&crate::protocol::Activity>,
        check: Option<&str>,
    ) -> String {
        let count = |n: u64, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
        let named: Vec<String> = self
            .round
            .iter()
            .cloned()
            .chain(self.attempt_words())
            .collect();
        let mut parts = Vec::new();
        if let Some(activity) = activity {
            let edits = match activity.edits {
                0 => "no edits".to_owned(),
                edits => format!(
                    "{} to {}",
                    count(edits, "edit"),
                    count(activity.files.len() as u64, "file")
                ),
            };
            parts.push(format!(
                "{}, {edits}",
                count(activity.tool_calls, "tool call")
            ));
        }
        if let Some(check) = check {
            parts.push(format!("running check {check}"));
        }
        let head = if named.is_empty() {
            self.what(pull)
        } else {
            named.join(", ")
        };
        if parts.is_empty() {
            head
        } else {
            format!("{head}: {}", parts.join("; "))
        }
    }
}

/// The check a running plan step's `progress` says runs now (#1600): one of its attempt's
/// checks, or one its model runs as it works.
fn check_running(progress: &crate::protocol::Progress) -> Option<String> {
    use crate::protocol::{ActivityCheckStatus, Phase};
    if progress.phase == Phase::Checking {
        return crate::check_history::running_check(&progress.text)
            .map(|(name, _)| name.to_owned());
    }
    progress
        .activity
        .as_ref()?
        .checks
        .iter()
        .find(|check| check.status == ActivityCheckStatus::Running)
        .map(|check| check.name.clone())
}

/// How far running step `step` of plan `plan` got (#1600), for Move to… to say what moving it
/// now drops: the peer it runs on, the attempt its model is on or a pull request step's round
/// in progress, the model's tool calls and edits in it and the check it runs, in words too;
/// when it may move (`now`, and `attempt_end` while a round runs, or an attempt another may
/// follow: a step's last attempt ends it); and where a move asked for once that ends takes
/// it. A step that hasn't started moves now, as always. A 404 for a plan that isn't running
/// here or an unknown step, and a 409 for one that ended.
fn step_so_far(shared: &Shared, plan: u64, step: &str) -> Result<Value, ApiError> {
    let control = running_plan(shared, plan)?;
    let unknown = || {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("plan {plan} has no step {step}") })),
        )
    };
    let task = *control.steps.get(step).ok_or_else(unknown)?;
    let t = shared
        .tasks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.id == task)
        .cloned()
        .ok_or_else(unknown)?;
    if t.finished_ms.is_some() {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({ "error": format!("step {step} has already ended") })),
        ));
    }
    let moving_to = control
        .moves
        .after_of(step)
        .map(|after| after.to.to_string());
    if !step_started(&t) {
        return Ok(json!({ "running": false, "when": ["now"], "moving_to": moving_to }));
    }
    let peer = t.target.split(':').next().unwrap_or_default();
    let now = InProgress::of(&t);
    let activity = now.as_ref().and(t.card.so_far.activity.as_ref());
    let check = now
        .as_ref()
        .and(t.progress.as_ref())
        .and_then(check_running);
    let when = match &now {
        Some(now) if !now.last_attempt(t.pull_request) => vec!["now", "attempt_end"],
        _ => vec!["now"],
    };
    Ok(json!({
        "running": true,
        "peer": peer,
        "round": now.as_ref().and_then(|now| now.round.clone()),
        "attempt": now.as_ref().and_then(|now| now.attempt),
        "attempts": now.as_ref().and_then(|now| now.attempts),
        "tool_calls": activity.map(|activity| activity.tool_calls),
        "edits": activity.map(|activity| activity.edits),
        "files": activity.map(|activity| activity.files.len()),
        "check": check,
        "progress": now
            .as_ref()
            .map(|now| now.words(t.pull_request, activity, check.as_deref())),
        "when": when,
        "moving_to": moving_to,
    }))
}

/// Where Move to… sends steps, `to`: `@peer` or `#squad`, a peer named by its real name or by
/// the name the owner shows it by, with or without its `@` (#1890); a 400 for anything else.
fn move_target(shared: &Shared, to: &str) -> Result<crate::plan::Target, ApiError> {
    let to = shared.shown_names().real_move_target(to);
    crate::plan::parse_move_target(&to).map_err(|e| bad_request(format!("{e:#}")))
}

/// Moves step `step` of running plan `plan` to `to` (`@peer` or `#squad`, #1050), for `why`
/// if its owner said, `when` they say (#1600): what to tell its owner, or a 404 for a plan
/// that isn't running here or an unknown step, a 409 for a step that ended, can't move or
/// already goes there, and a 400 for a place that can't run it or a reason too long. A step
/// that started stops on its peer first (#1309): its model and checks; a pull request step
/// then takes its pull request over where it goes, a review or CI-fix round in progress going
/// on there with what it changed and hadn't committed (#1600), and a conflict round's work
/// dropped. One whose run says that pull request can't be taken over elsewhere doesn't move (a
/// 409, #1519). Moved once its attempt or round ends, it goes on on its peer until then; a step
/// on its last attempt, which ends it, only moves now (a 409). Moved now to the peer it runs
/// on, it starts again there (#4360): its attempt stops first, as for any move, and what that
/// attempt still answers changes nothing. A peer whose release doesn't say when that attempt
/// has stopped is refused (a 409).
fn move_plan_step(
    shared: &Shared,
    plan: u64,
    step: &str,
    to: &str,
    why: Option<&str>,
    when: MoveWhen,
) -> Result<String, ApiError> {
    let control = running_plan(shared, plan)?;
    let to = move_target(shared, to)?;
    let ask = crate::plan::MoveAsk {
        by: "you".to_owned(),
        why: move_why(why)?,
    };
    let how = MoveHow { when, again: true };
    move_step_of(shared, plan, &control, step, &to, ask, how).map(|done| done.message)
}

/// Why a lead session can't move step `step` of plan `plan` (#1814), if it can't: the plan
/// isn't running here (a 404), it has no such step (a 404), or the step ended or started (a
/// 409). A lead moves only a step that hasn't started, or is queued on its peer, so that no
/// work is stopped.
pub(super) fn unstarted_refusal(shared: &Shared, plan: u64, step: &str) -> Option<ApiError> {
    let refuse = |status: StatusCode, what: String| (status, Json(json!({ "error": what })));
    let control = match running_plan(shared, plan) {
        Ok(control) => control,
        Err(refused) => return Some(refused),
    };
    let Some(task) = control.steps.get(step) else {
        return Some(refuse(
            StatusCode::NOT_FOUND,
            format!("plan {plan} has no step {step}"),
        ));
    };
    let tasks = shared.tasks.lock().unwrap();
    let t = tasks.iter().find(|t| t.id == *task)?;
    if t.finished_ms.is_some() {
        return Some(refuse(
            StatusCode::CONFLICT,
            format!("step {step} has already ended"),
        ));
    }
    step_started(t).then(|| {
        refuse(
            StatusCode::CONFLICT,
            format!(
                "step {step} has started: a lead moves only a step that hasn't, so that no work \
                 is stopped; the owner can move it with Move to…"
            ),
        )
    })
}

/// Moves step `step` of running plan `plan`, which hasn't started, to `to` for lead session
/// `by` (#1814) and `why`, as Move to… does (see [`move_plan_step`]): what to tell its owner,
/// or why it doesn't move (see [`unstarted_refusal`]).
pub(super) fn move_unstarted_step(
    shared: &Shared,
    plan: u64,
    step: &str,
    to: &crate::plan::Target,
    why: Option<&str>,
    by: &str,
) -> Result<String, ApiError> {
    if let Some(refused) = unstarted_refusal(shared, plan, step) {
        return Err(refused);
    }
    let control = running_plan(shared, plan)?;
    let ask = crate::plan::MoveAsk {
        by: by.to_owned(),
        why: move_why(why)?,
    };
    let how = MoveHow {
        when: MoveWhen::Now,
        again: false,
    };
    move_step_of(shared, plan, &control, step, to, ask, how).map(|done| done.message)
}

/// Running plan `plan`'s control, or a 404 for a plan that isn't running here.
fn running_plan(shared: &Shared, plan: u64) -> Result<PlanControl, ApiError> {
    shared
        .plans
        .lock()
        .unwrap()
        .get(&plan)
        .cloned()
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": format!("plan {plan} isn't running here") })),
            )
        })
}

/// The reason its owner gave for a move, on one line (#1309), or a 400 for one too long.
fn move_why(why: Option<&str>) -> Result<Option<String>, ApiError> {
    crate::plan::control_reason(why).map_err(bad_request)
}

/// Moves step `step` of running plan `plan` (its `control`) to `to` for `ask` (who moves it,
/// its owner or a lead session, and why), as `how` says (see [`move_plan_step`]): what to
/// tell its owner, or why it doesn't move.
fn move_step_of(
    shared: &Shared,
    plan: u64,
    control: &PlanControl,
    step: &str,
    to: &crate::plan::Target,
    ask: crate::plan::MoveAsk,
    how: MoveHow,
) -> Result<StepMoveDone, ApiError> {
    let when = how.when;
    let not_found = |what: String| (StatusCode::NOT_FOUND, Json(json!({ "error": what })));
    let conflict = |what: String| (StatusCode::CONFLICT, Json(json!({ "error": what })));
    let task = *control
        .steps
        .get(step)
        .ok_or_else(|| not_found(format!("plan {plan} has no step {step}")))?;
    let defined = control
        .plan
        .steps
        .iter()
        .find(|s| s.id == step)
        .ok_or_else(|| not_found(format!("plan {plan} has no step {step}")))?;
    let (ended, started, pull, now) = shared
        .tasks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.id == task)
        .map_or((false, None, None, None), |t| {
            let peer = t.target.split(':').next().unwrap_or_default().to_owned();
            (
                t.finished_ms.is_some(),
                step_started(t).then_some(peer),
                t.pull.clone(),
                InProgress::of(t),
            )
        });
    if ended {
        return Err(conflict(format!("step {step} has already ended")));
    }
    if started.is_some() && defined.applies_changes().is_some() {
        return Err(conflict(format!(
            "step {step} makes Microsoft 365 changes: once it started, it isn't stopped to \
             move (none is made again)"
        )));
    }
    let runs_there = matches!(
        (&started, to),
        (Some(peer), crate::plan::Target::Peer(name)) if peer == name
    );
    let again = runs_there && how.again && when == MoveWhen::Now;
    if let (Some(peer), true, false) = (&started, runs_there, again) {
        let only_now = if how.again {
            ": it can start again there only now, not once its attempt ends"
        } else {
            ""
        };
        return Err(conflict(format!(
            "step {step} already runs on {peer}{only_now}"
        )));
    }
    // Its last attempt ends it, so it can't wait for that attempt to end (#1600).
    if let (Some(_), MoveWhen::AttemptEnd, Some(now)) = (&started, when, &now)
        && now.last_attempt(defined.pr)
    {
        let which = now
            .attempt_words()
            .map_or_else(String::new, |words| format!(" ({words})"));
        return Err(conflict(format!(
            "step {step} is on its last attempt{which}, which ends the step: it can only move now"
        )));
    }
    // Its run says the open pull request it follows can't be taken over elsewhere (#1519):
    // it keeps running where it is, and nothing stops it.
    if defined.pr
        && pull.is_some()
        && let Some(why) = control.moves.pull_refusal(step)
    {
        return Err(conflict(format!("step {step} can't move: {why}")));
    }
    let squads = shared.squads.lock().unwrap().clone();
    let peers = shared.agent.peers();
    let refusal =
        crate::plan::move_refusal(&control.plan, defined, to, &peers, &squads, pull.as_ref());
    if let Some(refused) = refusal {
        let place = defined.runs_model() || (defined.pr && pull.is_some());
        return Err(if place {
            bad_request(refused)
        } else {
            conflict(refused)
        });
    }
    // Started again on the peer it runs on (#4360): a step that isn't running goes on below, and
    // is refused as already going there.
    if let (Some(peer), true) = (&started, again) {
        // An older release answers the stop while the old attempt may still work in the folder.
        if !shared.agent.confirms_stops(peer) {
            return Err(conflict(format!(
                "step {step} can't start again on {peer}: its Proofkin release doesn't say when \
                 the old attempt has stopped; upgrade {peer}, or move the step to another peer"
            )));
        }
        control.moves.start_again_for(step, to.clone(), ask);
        let goes_on = match pull.filter(|_| defined.pr) {
            Some(pull) => format!(
                "{peer} stops it now, and pull request #{} is taken over there again: a review \
                 or CI-fix round in progress goes on with what it changed and hadn't committed, \
                 its checks running again, and a conflict round's work is dropped.",
                pull.number
            ),
            None => format!(
                "{peer} stops the attempt running there now (its model and checks), and then it \
                 starts over there."
            ),
        };
        return Ok(StepMoveDone {
            message: format!("Starting step {step} of plan {plan} again on {peer}: {goes_on}"),
            stops_on: started,
        });
    }
    let goes = control.moves.now().get(step).cloned();
    if goes.as_ref().unwrap_or(&defined.target) == to {
        return Err(conflict(format!("step {step} already goes to {to}")));
    }
    // Moved once its attempt, or a pull request step's round in progress, ends, a running
    // step goes on where it runs until then (#1600). With none in progress, it moves now.
    if let (Some(peer), MoveWhen::AttemptEnd, Some(now)) = (&started, when, now) {
        let what = now.what(defined.pr);
        let after = crate::plan::MoveAfter {
            to: to.clone(),
            ask,
            from: peer.clone(),
            attempt: now.attempt,
            what: what.clone(),
        };
        if !control.moves.move_after(step, after) {
            return Err(conflict(format!(
                "step {step} already moves to {to} once {what} ends"
            )));
        }
        return Ok(StepMoveDone {
            message: format!(
                "Moving step {step} of plan {plan} from {peer} to {to} once {what} ends: {peer} \
                 goes on with it until then, and it doesn't move if that finishes the step."
            ),
            stops_on: None,
        });
    }
    if !control.moves.move_step_for(step, to.clone(), ask) {
        return Err(conflict(format!("step {step} already goes to {to}")));
    }
    let message = match (&started, pull.filter(|_| defined.pr)) {
        (Some(peer), Some(pull)) => format!(
            "Moving step {step} of plan {plan} from {peer} to {to}: {peer} stops it now, and \
             pull request #{} is taken over there: a review or CI-fix round in progress goes \
             on there with what it changed and hadn't committed, its checks running again, \
             and a conflict round's work is dropped.",
            pull.number
        ),
        (Some(peer), None) => format!(
            "Moving step {step} of plan {plan} from {peer} to {to}: {peer} stops it now (its \
             model and checks), and it runs there."
        ),
        (None, _) => format!("Moved step {step} of plan {plan} to {to}."),
    };
    Ok(StepMoveDone {
        message,
        stops_on: started,
    })
}

/// A step [`move_step_of`] moved: what to tell its owner, and the peer that stops it first
/// if it had started there.
struct StepMoveDone {
    message: String,
    stops_on: Option<String>,
}

/// The peer plan step card target `target` names (`worker:app`, `@worker:app`), or none
/// for a squad (`#devboxes:app`).
pub(super) fn target_peer(target: &str) -> Option<&str> {
    let who = target.split(':').next().unwrap_or_default();
    (!who.starts_with('#') && !who.is_empty()).then(|| who.strip_prefix('@').unwrap_or(who))
}

/// Moves `steps` (plan, its control, step) to `to` for `why`, each as [`move_step_of`] moves
/// one (#1309): a running step stops on its peer first, a waiting one moves, and one that
/// can't move stays. `whose` names them in the answer ("plan 12's", "w1's"), `named` says
/// whether to name each step's plan, and `none` is the 409 when there is no step to move.
/// Answers what moved and what stayed and why, or, when none moved, a 400 if no step could
/// run at `to` and else a 409.
fn move_steps(
    shared: &Shared,
    steps: Vec<(u64, PlanControl, String)>,
    to: &crate::plan::Target,
    why: Option<String>,
    whose: &str,
    named: bool,
    none: String,
) -> Result<Value, ApiError> {
    if steps.is_empty() {
        return Err((StatusCode::CONFLICT, Json(json!({ "error": none }))));
    }
    let label = |plan: u64, step: &str| {
        if named {
            format!("{step} of plan {plan}")
        } else {
            step.to_owned()
        }
    };
    let (mut moved, mut kept) = (Vec::new(), Vec::new());
    let (mut said, mut refused, mut all_places) = (Vec::new(), Vec::new(), true);
    for (plan, control, step) in &steps {
        let ask = crate::plan::MoveAsk {
            by: "you".to_owned(),
            why: why.clone(),
        };
        let how = MoveHow {
            when: MoveWhen::Now,
            again: false,
        };
        match move_step_of(shared, *plan, control, step, to, ask, how) {
            Ok(done) => {
                said.push(match &done.stops_on {
                    Some(peer) => format!("{} (stops on {peer} first)", label(*plan, step)),
                    None => label(*plan, step),
                });
                moved.push(json!({
                    "plan": plan,
                    "step": step,
                    "from": done.stops_on,
                    "message": done.message,
                }));
            }
            Err((status, Json(error))) => {
                let error = error["error"].as_str().unwrap_or_default().to_owned();
                all_places &= status == StatusCode::BAD_REQUEST;
                let named_step = if named {
                    format!("step {step} of plan {plan}")
                } else {
                    format!("step {step}")
                };
                refused.push(match error.strip_prefix(&format!("step {step} ")) {
                    Some(rest) => format!("{named_step} {rest}"),
                    None => format!("{named_step}: {error}"),
                });
                kept.push(json!({ "plan": plan, "step": step, "error": error }));
            }
        }
    }
    if moved.is_empty() {
        let status = if all_places {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::CONFLICT
        };
        let error = format!("none of {whose} steps moved: {}", refused.join("; "));
        return Err((status, Json(json!({ "error": error }))));
    }
    let mut message = format!(
        "Moving {} of {whose} steps to {to}: {}.",
        moved.len(),
        said.join(", ")
    );
    if !refused.is_empty() {
        message.push_str(&format!(" Not moved: {}.", refused.join("; ")));
    }
    Ok(json!({ "message": message, "moved": moved, "kept": kept }))
}

/// Moves every step of running plan `plan` that hasn't ended to `to` for `why` (#1309):
/// see [`move_steps`]; a 404 for a plan that isn't running here, and a 409 for one with a single
/// step left, which moves from its own card (#5226).
fn move_all_plan_steps(
    shared: &Shared,
    plan: u64,
    to: &str,
    why: Option<&str>,
) -> Result<Value, ApiError> {
    let control = running_plan(shared, plan)?;
    let to = move_target(shared, to)?;
    let why = move_why(why)?;
    let steps: Vec<(u64, PlanControl, String)> = {
        let tasks = shared.tasks.lock().unwrap();
        control
            .plan
            .steps
            .iter()
            .filter(|step| {
                control
                    .steps
                    .get(&step.id)
                    .is_some_and(|id| tasks.iter().any(|t| t.id == *id && t.finished_ms.is_none()))
            })
            .map(|step| (plan, control.clone(), step.id.clone()))
            .collect()
    };
    if !steps.is_empty() {
        allows(shared, plan, &control, PlanAction::Move)?;
    }
    move_steps(
        shared,
        steps,
        &to,
        why,
        &format!("plan {plan}'s"),
        false,
        format!("plan {plan} has no step that hasn't ended"),
    )
}

/// Moves every step of the plans running here that is on peer `peer` (it runs there, or
/// waits to go there) to `to` for `why` (#1309), for when its machine must go away or is
/// overloaded: see [`move_steps`]; a 400 for moving them to `peer` itself.
fn move_peer_steps(
    shared: &Shared,
    peer: &str,
    to: &str,
    why: Option<&str>,
) -> Result<Value, ApiError> {
    let to = move_target(shared, to)?;
    if to == crate::plan::Target::Peer(peer.to_owned()) {
        return Err(bad_request(format!(
            "pick a peer or squad other than {peer} for its steps"
        )));
    }
    let why = move_why(why)?;
    let mut plans: Vec<(u64, PlanControl)> = shared
        .plans
        .lock()
        .unwrap()
        .iter()
        .map(|(id, control)| (*id, control.clone()))
        .collect();
    plans.sort_by_key(|(id, _)| *id);
    let steps: Vec<(u64, PlanControl, String)> = {
        let tasks = shared.tasks.lock().unwrap();
        let on_peer = |id: u64| {
            tasks.iter().any(|t| {
                t.id == id
                    && t.finished_ms.is_none()
                    && t.availability.is_none()
                    && !t.workiq
                    && target_peer(&t.target) == Some(peer)
            })
        };
        plans
            .iter()
            .flat_map(|(plan, control)| {
                control
                    .plan
                    .steps
                    .iter()
                    .filter(|step| control.steps.get(&step.id).is_some_and(|id| on_peer(*id)))
                    .map(|step| (*plan, control.clone(), step.id.clone()))
            })
            .collect()
    };
    move_steps(
        shared,
        steps,
        &to,
        why,
        &format!("{peer}'s"),
        true,
        format!("no step of a plan running here is on {peer}"),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MoveStep {
    to: String,
    /// Why its owner moves it (#1309): its card and its run record say so.
    #[serde(default)]
    why: Option<String>,
    /// For a running step: now, or once its attempt or round ends (#1600).
    #[serde(default)]
    when: MoveWhen,
}

/// Where Move to… sends a plan's or a peer's steps, and why (#1309): running ones move now.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MoveSteps {
    to: String,
    #[serde(default)]
    why: Option<String>,
}

pub(super) async fn move_step_route(
    State(s): State<AppState>,
    Path((id, step)): Path<(u64, String)>,
    body: Result<Json<MoveStep>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(ask) = body.map_err(|error| bad_request(error.body_text()))?;
    let message = move_plan_step(&s, id, &step, &ask.to, ask.why.as_deref(), ask.when)?;
    Ok(Json(json!({ "message": message })))
}

/// How far a running step got, for Move to… (#1600): see [`step_so_far`].
pub(super) async fn step_so_far_route(
    State(s): State<AppState>,
    Path((id, step)): Path<(u64, String)>,
) -> Result<Json<Value>, ApiError> {
    step_so_far(&s, id, &step).map(Json)
}

/// Move to… on a plan's card (#1309): every step of it that hasn't ended.
pub(super) async fn move_plan_steps_route(
    State(s): State<AppState>,
    Path(id): Path<u64>,
    body: Result<Json<MoveSteps>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(ask) = body.map_err(|error| bad_request(error.body_text()))?;
    move_all_plan_steps(&s, id, &ask.to, ask.why.as_deref()).map(Json)
}

/// Move its steps to… on a peer's card (#1309): every step of a plan running here that is
/// on the peer with endpoint id `id`.
pub(super) async fn move_peer_steps_route(
    State(s): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<MoveSteps>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(ask) = body.map_err(|error| bad_request(error.body_text()))?;
    let peer = id.parse().map_err(|_| bad_request("invalid peer id"))?;
    let name = s
        .agent
        .trusted()
        .get(&peer)
        .map(|trusted| trusted.name.clone())
        .ok_or_else(|| bad_request("that peer is not on the allowlist"))?;
    move_peer_steps(&s, &name, &ask.to, ask.why.as_deref()).map(Json)
}

/// The wait a request names: `{"wait": "plan 175"}`, a `wait:` line's value.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AddWait {
    wait: String,
}

/// The client can name its surface, never the person who used it. Lead tools have
/// separate authentication and don't use the UI's bearer.
pub(super) struct WaitCaller {
    by: String,
    from: PlanActionFrom,
    start_now: bool,
}

impl axum::extract::FromRequestParts<AppState> for WaitCaller {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        s: &AppState,
    ) -> Result<Self, ApiError> {
        let caller = parts.extensions.get::<sessions::Caller>().cloned();
        let by = asked_by(s, caller).await?;
        let header = |name: &str| parts.headers.get(name).and_then(|v| v.to_str().ok());
        let from = match header("x-proofkin-from") {
            Some("web_ui") => PlanActionFrom::WebUi,
            Some("cli") => PlanActionFrom::CommandLine,
            _ => PlanActionFrom::Api,
        };
        Ok(Self {
            by,
            from,
            start_now: header("x-proofkin-action") == Some("start_now"),
        })
    }
}

impl WaitCaller {
    fn record(self, plan: u64, control: &PlanControl, action: PlanWaitAction) -> PlanWaitRecord {
        PlanWaitRecord {
            ts_ms: now_ms() as u64,
            plan_wait: action,
            plan,
            run: control.run.clone(),
            by: self.by,
            from: self.from,
            waits: Vec::new(),
        }
    }
}

/// Audits a change to a plan's waits. Its callers still hold [`Shared::starting`], under which
/// they made the change, so the log has the changes in the order they were made.
fn report_wait(s: &Shared, control: &PlanControl, record: &PlanWaitRecord) {
    publish_wait(s, record);
    control.pauses.wait_audited(record);
}

fn publish_wait(s: &Shared, record: &PlanWaitRecord) {
    AuditLog::new(s.info.profile.audit_path()).record_plan_wait(record);
    s.send(json!({ "type": "audit" }));
    s.system("info", record.describe());
}

/// Audits, in order, the pauses and resumes of a run that aren't yet, for a caller that holds
/// [`crate::plan::RunPauses::in_turn`]. Those that can't be written stay kept.
fn audit_pauses(s: &Shared, pauses: &crate::plan::RunPauses) {
    let left = pauses.now().unaudited_pauses;
    for record in &left[..append_pauses(s, &left)] {
        pauses.pause_audited(record);
    }
}

/// Tries once more to audit the pauses and resumes of a run that ended, which keeps them no
/// longer.
pub(super) fn audit_pauses_at_end(s: &Shared, pauses: &crate::plan::RunPauses) {
    let _turn = pauses.in_turn();
    audit_pauses(s, pauses);
}

/// Writes `records` to the audit log up to the first that can't be, so they stay in order: how
/// many it wrote.
fn append_pauses(s: &Shared, records: &[PlanPauseRecord]) -> usize {
    let log = AuditLog::new(s.info.profile.audit_path());
    for (written, record) in records.iter().enumerate() {
        if let Err(e) = log.try_append(record) {
            s.system(
                "warn",
                format!(
                    "Could not write a pause or resume of plan {} to the audit log: {e}",
                    record.plan
                ),
            );
            return written;
        }
        s.send(json!({ "type": "audit" }));
    }
    records.len()
}

/// Audits the changes to the waits, and the pauses and resumes, of a run kept for a restart that
/// the agent stopped before auditing, skipping any it had written but not noted as audited. The
/// activity starts empty, so it says each of those pauses and resumes again, and one that can't
/// be written stays kept.
pub(super) fn audit_changes_left(s: &Shared, progress: &mut PlanProgress, dir: &std::path::Path) {
    let waits = std::mem::take(&mut progress.paused.unaudited_waits);
    let mut pauses = std::mem::take(&mut progress.paused.unaudited_pauses);
    if waits.is_empty() && pauses.is_empty() {
        return;
    }
    let audited = AuditLog::read_records(&s.info.profile.audit_path(), usize::MAX)
        .inspect_err(|e| s.system("warn", format!("Could not read the audit log: {e}")))
        .unwrap_or_default();
    for record in &waits {
        let written = audited
            .iter()
            .any(|kept| matches!(kept, AuditRecord::PlanWait(kept) if kept == record));
        if !written {
            publish_wait(s, record);
        }
    }
    for record in &pauses {
        s.system("info", record.text());
    }
    pauses.retain(|record| {
        !audited
            .iter()
            .any(|kept| matches!(kept, AuditRecord::PlanPause(kept) if kept == record))
    });
    pauses.drain(..append_pauses(s, &pauses));
    progress.paused.unaudited_pauses = pauses;
    progress.save(dir);
}

/// Marks which waits of a run kept by a release before #4172 the plan conventions added for an
/// overlap, so they end as those added since do: those that name files, aren't in the plan's
/// `wait:` lines, and that **Run after it** didn't add last, as the audit log says. A **Run
/// after it** wait from before those were audited (#3610) can't be told apart. With the log or
/// the plan unreadable they stay unmarked: they wait for all of the other plan.
pub(super) fn mark_kept_overlaps(s: &Shared, progress: &mut PlanProgress, dir: &std::path::Path) {
    if progress.paused.waits.iter().all(|on| on.overlap.is_some()) {
        return;
    }
    let Ok(plan) = Plan::parse(&progress.text) else {
        return;
    };
    let audited = match AuditLog::read_records(&s.info.profile.audit_path(), usize::MAX) {
        Ok(records) => records,
        Err(e) => {
            s.system("warn", format!("Could not read the audit log: {e}"));
            return;
        }
    };
    let run = &progress.run_id;
    let by_hand = |wait: &crate::plan::Wait| {
        audited
            .iter()
            .filter_map(|record| match record {
                AuditRecord::PlanWait(r) if r.run == *run && r.waits.contains(wait) => Some(r),
                _ => None,
            })
            .next_back()
            .is_some_and(|r| r.plan_wait == PlanWaitAction::RunAfter)
    };
    for on in &mut progress.paused.waits {
        if on.overlap.is_none() {
            let overlap =
                !on.files.is_empty() && !plan.waits.contains(&on.wait) && !by_hand(&on.wait);
            on.overlap = Some(overlap);
        }
    }
    progress.save(dir);
}

/// **Run after it** on a running plan's card (#1094): holds it until what `wait` names is
/// done.
pub(super) async fn add_wait_route(
    State(s): State<AppState>,
    Path(id): Path<u64>,
    caller: WaitCaller,
    Json(ask): Json<AddWait>,
) -> Result<Json<Value>, ApiError> {
    let message = add_wait(&s, id, &ask.wait, caller)?;
    Ok(Json(json!({ "message": message })))
}

/// **Start without waiting** on a waiting plan's card (#1094).
pub(super) async fn stop_waiting_route(
    State(s): State<AppState>,
    Path(id): Path<u64>,
    caller: WaitCaller,
) -> Result<Json<Value>, ApiError> {
    let action = if caller.start_now {
        PlanWaitAction::StartNow
    } else {
        PlanWaitAction::StartWithoutWaiting
    };
    // It has started, under the lock of the checks at plans' starts: one running now doesn't
    // hold it again (#1593).
    {
        let mut starting = s.starting.lock().unwrap();
        let control = running_plan_control(&s, id)?;
        allows(&s, id, &control, PlanAction::StartWithoutWaiting)?;
        let mut record = caller.record(id, &control, action);
        if !control.pauses.release_waits(None, Some(&mut record)) {
            let error = PlanAction::StartWithoutWaiting.refusal(id);
            return Err((StatusCode::CONFLICT, Json(json!({ "error": error }))));
        }
        starting.remove(&id);
        if let Some(control) = s.plans.lock().unwrap().get_mut(&id) {
            control.waits_for.clear();
        }
        report_wait(&s, &control, &record);
    }
    Ok(Json(
        json!({ "message": format!("Plan {id} starts without waiting.") }),
    ))
}

/// **Not a real overlap** on one wait of a waiting plan's card (#2346): clears that wait alone.
/// The plan's watch over its waits drops it, and the check at the plan's start doesn't make it
/// wait for the same again for the files it names. The plan's other waits still hold it; once
/// it waits for nothing else, it reaches its start, where that check may give it other waits
/// first, as when all it waited for is done. A wait that names no files, such as one of the
/// plan's own `wait:` lines, isn't one for an overlap: it is refused, as the card doesn't offer
/// it.
pub(super) async fn not_overlap_route(
    State(s): State<AppState>,
    Path(id): Path<u64>,
    caller: WaitCaller,
    body: Result<Json<AddWait>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(ask) = body.map_err(|error| bad_request(error.body_text()))?;
    let wait = crate::plan::Wait::parse(&ask.wait).map_err(|e| bad_request(format!("{e:#}")))?;
    // Under the lock of the checks at plans' starts: one of this plan running now has made it
    // wait already, or sees it cleared.
    let starting = s.starting.lock().unwrap();
    let control = running_plan_control(&s, id)?;
    let mut record = caller.record(id, &control, PlanWaitAction::NotOverlap);
    if allows(&s, id, &control, PlanAction::NotOverlap).is_err()
        || !control.pauses.release_waits(Some(&wait), Some(&mut record))
    {
        // A wait it still has names no files: one of its own `wait:` lines, not an overlap.
        let paused = control.pauses.now();
        let error = if paused.waits.iter().any(|on| on.wait == wait) && !paused.cleared(&wait) {
            format!("plan {id}'s wait for {wait} isn't an overlap: it names no files both change")
        } else {
            format!("plan {id} doesn't wait for {wait}")
        };
        return Err((StatusCode::CONFLICT, Json(json!({ "error": error }))));
    }
    if let crate::plan::Wait::Plan(n) = wait
        && let Some(control) = s.plans.lock().unwrap().get_mut(&id)
    {
        control.waits_for.retain(|waited| *waited != n);
    }
    report_wait(&s, &control, &record);
    drop(starting);
    let paused = control.pauses.now();
    let left: Vec<String> = paused
        .waits
        .iter()
        .filter(|on| !paused.cleared(&on.wait))
        .map(|on| on.wait.to_string())
        .collect();
    let rest = if left.is_empty() {
        "It waits for nothing else.".to_owned()
    } else {
        format!("It still waits for {}.", left.join(" and "))
    };
    Ok(Json(json!({
        "message": format!("Plan {id} no longer waits for {wait}: not a real overlap. {rest}")
    })))
}

/// The plan running here as `id`, or 404.
fn running_plan_control(shared: &Shared, id: u64) -> Result<PlanControl, ApiError> {
    shared
        .plans
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": format!("plan {id} isn't running here") })),
            )
        })
}

/// Holds running plan `plan` until `text` (a `wait:` line's value) is done, as the plan
/// check would check that line; a wait that would never end is refused, and so is one of a plan
/// with no step left to start, which would hold nothing (#5226).
fn add_wait(
    shared: &Shared,
    plan: u64,
    text: &str,
    caller: WaitCaller,
) -> Result<String, ApiError> {
    use crate::plan::{Wait, WaitOn, waits};
    let wait = Wait::parse(text).map_err(|e| bad_request(format!("{e:#}")))?;
    let control = running_plan_control(shared, plan)?;
    if wait == Wait::Plan(plan) {
        return Err(bad_request(format!("plan {plan} can't wait for itself")));
    }
    // This may read every saved run, so it is done before taking the lock every plan's start
    // needs. A plan known now stays known: it is running, then ending, then saved.
    let running = running_plans(shared);
    let runs_dir = shared.info.profile.runs_dir();
    let mut errors = waits::check(
        std::slice::from_ref(&wait),
        control.wait_repo.as_deref(),
        |n| waits::known_plan(&runs_dir, &running, &shared.ending, n),
    );
    errors.extend(waits::check_superseded(
        std::slice::from_ref(&wait),
        &control.written.supersedes,
        control.wait_repo.as_deref(),
        control.repo.as_deref(),
    ));
    if let Some(error) = errors.into_iter().next() {
        return Err(bad_request(error));
    }
    let starting = shared.starting.lock().unwrap();
    // It may have ended meanwhile.
    let control = running_plan_control(shared, plan)?;
    if let Wait::Plan(n) = wait {
        let waiting: BTreeMap<u64, Vec<u64>> = shared
            .plans
            .lock()
            .unwrap()
            .iter()
            .map(|(id, control)| (*id, control.waits_for.clone()))
            .collect();
        if waits::waits_through(&waiting, n, plan) {
            return Err(bad_request(format!(
                "plan {n} waits for plan {plan}: waiting for it would never end"
            )));
        }
    }
    allows(shared, plan, &control, PlanAction::RunAfter)?;
    let mut record = caller.record(plan, &control, PlanWaitAction::RunAfter);
    record.waits.push(wait.clone());
    let on = WaitOn::new(wait.clone());
    if !control.pauses.wait_for_audited(on, Some(&record)) {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({ "error": format!("plan {plan} already waits for {wait}") })),
        ));
    }
    if let Wait::Plan(n) = wait
        && let Some(control) = shared.plans.lock().unwrap().get_mut(&plan)
    {
        control.waits_for.push(n);
    }
    report_wait(shared, &control, &record);
    drop(starting);
    Ok(format!(
        "Plan {plan} waits for {wait}: no step starts until it is done; steps already running \
         finish."
    ))
}

#[cfg(test)]
mod tests {
    use super::super::plan_priority::tests::{boss, plan_here};
    use super::super::tests::task;
    use super::*;

    /// Issue #5226: what a plan's card offered before the plan went on is refused with why, and
    /// changes nothing; each is taken again in the state the card offers it in.
    #[tokio::test]
    async fn a_stale_plan_action_is_refused_with_why_and_changes_nothing() {
        use crate::plan::{Priority, Wait, WaitOn};
        use crate::protocol::{Phase, Progress};

        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        let (pauses, order, _) = plan_here(&s, 5, "build @worker:app Build it", 1_000);
        plan_here(&s, 6, "other @worker:app Other work", 2_000);
        let waiter = || WaitCaller {
            by: "you".to_owned(),
            from: PlanActionFrom::WebUi,
            start_now: false,
        };
        let pauser = PauseCaller {
            by: "you".to_owned(),
            from: PlanActionFrom::WebUi,
            place: None,
        };
        let error = |(status, Json(error)): ApiError| (status.as_u16(), error["error"].clone());
        let prioritize = || {
            let body = serde_json::from_value(json!({ "priority": "high" })).unwrap();
            plan_priority::change_priority_route(State(s.clone()), Path(5), Ok(Json(body)))
        };
        let clear = || {
            let body = serde_json::from_value(json!({ "wait": "plan 6" })).unwrap();
            not_overlap_route(State(s.clone()), Path(5), waiter(), Ok(Json(body)))
        };
        let actions = || {
            show_actions(&s, 5);
            let tasks = s.tasks.lock().unwrap();
            let task = tasks.iter().find(|t| t.id == 50).unwrap();
            task.plan_run.actions.clone()
        };

        s.update_task(50, |t| {
            t.status = "running";
            t.card.ran = true;
            t.progress = Some(Progress::new(Phase::Running, "the model is working"));
        });
        let before = pauses.now();
        assert_eq!(actions(), [PlanAction::Cancel]);
        for (refused, why) in [
            (
                add_wait(&s, 5, "plan 6", waiter()).map(|_| ()),
                "plan 5 has no step left to start, so it can't wait for anything",
            ),
            (
                pause_plan(&s, 5, None, false, &pauser).map(|_| ()),
                "plan 5 has nothing to pause: it has no step left to start, and no pull request \
                 step runs",
            ),
            (
                move_all_plan_steps(&s, 5, "@other", None).map(|_| ()),
                "plan 5 has fewer than two steps that haven't ended: move the step itself",
            ),
            (
                prioritize().await.map(|_| ()),
                "plan 5 has no step left that waits for room, so its priority changes nothing",
            ),
            (
                stop_waiting_route(State(s.clone()), Path(5), waiter())
                    .await
                    .map(|_| ()),
                "plan 5 doesn't wait",
            ),
            (clear().await.map(|_| ()), "plan 5 doesn't wait for plan 6"),
        ] {
            assert_eq!(error(refused.unwrap_err()), (409, json!(why)));
        }
        assert_eq!(pauses.now(), before);
        assert_eq!(order.priority(), Priority::Normal);
        let log = AuditLog::read_records(&s.info.profile.audit_path(), usize::MAX);
        assert!(log.unwrap_or_default().is_empty());

        // One that worked still has started while it reconnects or queues again.
        for (phase, offered) in [
            (Phase::Reconnecting, vec![PlanAction::Cancel]),
            (
                Phase::Queued,
                vec![PlanAction::Priority, PlanAction::Cancel],
            ),
        ] {
            s.update_task(50, |t| {
                t.progress = Some(Progress::new(phase, "on its way"));
            });
            assert_eq!(actions(), offered);
        }

        // A running pull request step makes rounds, which a pause holds and which wait for room.
        s.update_task(50, |t| t.pull_request = true);
        assert_eq!(
            actions(),
            [PlanAction::Pause, PlanAction::Priority, PlanAction::Cancel]
        );
        assert!(add_wait(&s, 5, "plan 6", waiter()).is_err());
        assert!(pause_plan(&s, 5, None, false, &pauser).is_ok());
        assert!(pause_plan(&s, 5, None, true, &pauser).is_ok());
        assert!(prioritize().await.is_ok());

        // One queued at its peer that never worked hasn't started.
        s.update_task(50, |t| {
            t.pull_request = false;
            t.card.ran = false;
            t.progress = Some(Progress::new(Phase::Queued, "waiting for a free slot"));
        });
        assert!(actions().contains(&PlanAction::RunAfter));
        assert!(add_wait(&s, 5, "plan 6", waiter()).is_ok());
        assert!(actions().contains(&PlanAction::StartWithoutWaiting));
        let left = stop_waiting_route(State(s.clone()), Path(5), waiter()).await;
        assert!(left.is_ok());
        let on = WaitOn {
            files: vec!["src/x.rs".to_owned()],
            ..WaitOn::new(Wait::Plan(6))
        };
        assert!(pauses.wait_for(on));
        assert!(clear().await.is_ok());
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #5226: a plan moves as a whole from two steps that haven't ended on, and a step a
    /// sign-off may run again can wait for room again, though none is left to start.
    #[tokio::test]
    async fn a_plans_steps_left_say_whether_it_moves_and_queues_again() {
        use crate::protocol::{Phase, Progress};

        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        let text = "build @worker:app Build it\nok after build approve @me Fine?";
        plan_here(&s, 5, text, 1_000);
        let control = running_plan_control(&s, 5).unwrap();
        s.update_task(50, |t| {
            t.status = "running";
            t.progress = Some(Progress::new(Phase::Running, "the model is working"));
        });
        assert!(actions_now(&s, &control).contains(&PlanAction::Move));
        s.update_task(50, |t| t.status = "done");
        s.update_task(51, |t| {
            t.status = "running";
            t.approval_wait = Some(ApprovalWait::Answer { owner: true });
        });
        assert_eq!(
            actions_now(&s, &control),
            [PlanAction::Priority, PlanAction::Cancel]
        );
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #5226: a last step that this agent only said it sent, moved or took up again hasn't
    /// started, until its peer says that it works on it; one that worked before a restart has.
    #[tokio::test]
    async fn a_step_only_said_to_be_sent_to_its_peer_can_still_wait() {
        use crate::plan::StepState;
        use crate::protocol::{Phase, Progress};

        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        plan_here(&s, 5, "build @worker:app Build it", 1_000);
        let control = running_plan_control(&s, 5).unwrap();
        let shows = |progress| {
            let peer = "worker".to_owned();
            let state = StepState::Running { peer, progress };
            s.update_task(50, |t| plan_start::apply_state(&s, t, &state));
            actions_now(&s, &control)
        };
        let says = |text| Some(Progress::new(Phase::Running, text));
        let unstarted = [
            PlanAction::RunAfter,
            PlanAction::Pause,
            PlanAction::Priority,
            PlanAction::Cancel,
        ];
        let resumed = "taken up again after this agent restarted";
        for sent in [None, says("moved here: w2 is full"), says(resumed)] {
            assert_eq!(shows(sent.clone()), unstarted, "{sent:?}");
        }
        let works = Progress {
            since_ms: Some(1_000),
            ..Progress::new(Phase::Running, "the model is working")
        };
        for after in [Some(works), says(resumed)] {
            assert_eq!(shows(after.clone()), [PlanAction::Cancel], "{after:?}");
        }
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #5226: a pull request step whose peer makes rounds may wait for room again. One this
    /// agent watches for merging only, as that peer is gone, doesn't, but a pause still holds its
    /// merge.
    #[tokio::test]
    async fn a_pull_request_watched_for_merging_only_has_no_priority_to_change() {
        use crate::plan::StepState;
        use crate::protocol::{Phase, Progress};

        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        let text = "build @worker:app Build it\nship after build pr @worker:app";
        plan_here(&s, 5, text, 1_000);
        s.update_task(50, |t| t.status = "done");
        s.update_task(51, |t| t.pull_request = true);
        let control = running_plan_control(&s, 5).unwrap();
        let rounds = vec![PlanAction::Pause, PlanAction::Priority, PlanAction::Cancel];
        let merging_only = vec![PlanAction::Pause, PlanAction::Cancel];
        for (peer, since_ms, offered) in [
            ("worker", Some(1_000), rounds),
            ("you", None, merging_only.clone()),
            ("you", Some(1_000), merging_only),
        ] {
            let progress = Some(Progress {
                since_ms,
                ..Progress::new(Phase::PullRequest, "waiting for CI")
            });
            let peer = peer.to_owned();
            let state = StepState::Running { peer, progress };
            s.update_task(51, |t| {
                t.card.ran = false;
                plan_start::apply_state(&s, t, &state);
            });
            assert_eq!(actions_now(&s, &control), offered, "{state:?}");
        }
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #1309: through the API, Move to… refuses a pull request step until its pull
    /// request is open, then moves it only to a place that can take it over; it refuses a
    /// running step's own peer and a reason that is too long, and, saying why, a pull request
    /// step whose run says its open pull request can't be taken over elsewhere (#1519). Pause
    /// step on a pull request step whose round runs says its peer stops that round and drops
    /// what it hasn't committed.
    #[tokio::test]
    async fn moving_and_pausing_a_running_pull_request_step_through_the_api() {
        use crate::agent::AgentConfig;
        use crate::protocol::{Phase, Progress};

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
        let plan =
            Plan::parse("build @worker:app Build it\nship after build pr @worker:app").unwrap();
        let pauses = crate::plan::RunPauses::new(Default::default());
        let moves = crate::plan::RunMoves::new(Default::default());
        s.plans.lock().unwrap().insert(
            5,
            PlanControl {
                pauses: pauses.clone(),
                moves: moves.clone(),
                plan: Arc::new(plan.clone()),
                steps: HashMap::from([("build".to_owned(), 76), ("ship".to_owned(), 77)]),
                run: "run-5".to_owned(),
                resumes: None,
                title: "Build it".to_owned(),
                repo: None,
                changed: Default::default(),
                written: Arc::new(plan),
                waits_for: Vec::new(),
                wait_repo: None,
                order: Default::default(),
            },
        );
        let mut build = task(76, "running", Some(5));
        build.step = Some("build".to_owned());
        build.target = "worker:app".to_owned();
        build.progress = Some(Progress::new(Phase::Running, "the model is working"));
        let mut ship = task(77, "running", Some(5));
        ship.step = Some("ship".to_owned());
        ship.target = "worker:app".to_owned();
        ship.pull_request = true;
        ship.progress = Some(Progress::new(
            Phase::PullRequest,
            "opening the pull request",
        ));
        s.tasks.lock().unwrap().extend([build, ship]);
        let move_to = |step: &str, to: &str, why: Option<&str>| {
            let (s, step) = (s.clone(), step.to_owned());
            let ask = MoveStep {
                to: to.to_owned(),
                why: why.map(str::to_owned),
                when: MoveWhen::Now,
            };
            async move {
                match move_step_route(State(s), Path((5, step)), Ok(Json(ask))).await {
                    Ok(Json(answer)) => (200, answer["message"].clone()),
                    Err((status, Json(error))) => (status.as_u16(), error["error"].clone()),
                }
            }
        };

        let (status, error) = move_to("ship", "@other", None).await;
        assert_eq!(status, 409, "{error}");
        assert!(
            error
                .as_str()
                .unwrap()
                .contains("moves once its pull request is open"),
            "{error}"
        );
        for t in s.tasks.lock().unwrap().iter_mut().filter(|t| t.id == 77) {
            t.pull = Some(crate::pulls::retry::PullRef {
                number: 7,
                url: "https://github.com/acme/app/pull/7".to_owned(),
            });
        }
        assert_eq!(
            move_to("ship", "@other", None).await,
            (400, json!("other is not connected"))
        );
        assert_eq!(
            move_to("build", "@worker", None).await,
            (400, json!("worker is not connected")),
            "started again on its own peer (#4360), it is refused as any move"
        );
        let long = "x".repeat(301);
        assert_eq!(
            move_to("build", "@other", Some(&long)).await.0,
            400,
            "a reason too long"
        );
        assert!(moves.now().is_empty(), "nothing moved");

        // Issue #1519: its run says the open pull request it follows can't be taken over
        // elsewhere. Move to… refuses up front, saying why, before anything stops it: it runs
        // on where it was.
        let why = "worker doesn't say which repository its folder 'app' is linked to, so pull \
                   request #7 can't be shown to be in it";
        moves.set_pull_refusal("ship", Some(why.to_owned()));
        assert_eq!(
            move_to("ship", "@other", Some("worker is overloaded")).await,
            (409, json!(format!("step ship can't move: {why}")))
        );
        assert!(moves.now().is_empty(), "nothing moved");
        let ship = s.tasks.lock().unwrap().iter().find(|t| t.id == 77).cloned();
        let ship = ship.unwrap();
        assert_eq!(
            (ship.status, ship.target.as_str()),
            ("running", "worker:app")
        );
        moves.set_pull_refusal("ship", None);
        assert_eq!(
            move_to("ship", "@other", None).await,
            (400, json!("other is not connected"))
        );

        // Its peer works on a round: pausing it says that round stops.
        let round = "conflict update with main at `abc1234` · attempt 1 of 2: the model is \
                     resolving conflicts";
        for t in s.tasks.lock().unwrap().iter_mut().filter(|t| t.id == 77) {
            t.progress = Some(Progress::new(Phase::Running, round));
        }
        let caller = PauseCaller {
            by: "you".to_owned(),
            from: PlanActionFrom::WebUi,
            place: None,
        };
        let paused = pause_step_route(State(s.clone()), Path((5, "ship".to_owned())), caller);
        let Json(paused) = paused.await.unwrap();
        assert_eq!(
            paused["message"],
            format!(
                "Paused step ship of plan 5: its peer stops the round in progress ({round}) and \
                 drops what it changed and hasn't committed; no review, conflict or CI round and \
                 no merge until you resume it."
            )
        );
        assert!(pauses.step_paused("ship"));
        let caller = PauseCaller {
            by: "you".to_owned(),
            from: PlanActionFrom::WebUi,
            place: None,
        };
        let resumed = pause_plan(&s, 5, Some("ship"), true, &caller.idea("idea-3"));
        assert_eq!(resumed.unwrap(), "Resumed step ship of plan 5.");
        // Audited without the round's words, which its peer wrote (#4359).
        let said: Vec<String> = AuditLog::read_records(&profile.audit_path(), usize::MAX)
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                AuditRecord::PlanPause(record) => Some(record.text()),
                _ => None,
            })
            .collect();
        assert_eq!(
            said,
            [
                "Paused step ship of plan 5 (from the web UI): its peer stops the round in \
                 progress; no review, conflict or CI round and no merge until you resume it.",
                "Resumed step ship of plan 5 (from idea-3): its review, conflict and CI rounds \
                 and its merge can go on.",
            ]
        );
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #4359: a card says where its plan's or step's pause came from, in words, but not
    /// for a lead session, which `by` names already, nor for a merge hold, and not for a pause
    /// kept before that was: one still loads.
    #[test]
    fn a_card_says_where_a_pause_came_from_and_one_kept_without_it_still_loads() {
        let kept = json!({
            "plan": {
                "by": "you", "at": 1, "from": "web_ui", "place": { "page": "tasks" },
            },
            "steps": {
                "new": { "by": "lead session \"Fix\"", "at": 2, "from": "lead" },
                "old": { "by": "you", "at": 3 },
            },
            "merge_holds": { "new": { "by": "you", "at": 4, "from": "web_ui" } },
        });
        let paused: crate::plan::Paused = serde_json::from_value(kept.clone()).unwrap();
        let again = serde_json::to_value(&paused).unwrap();
        assert_eq!(again["plan"], kept["plan"]);
        assert_eq!(again["steps"], kept["steps"]);
        let shown = serde_json::to_value(StepPauses::of(&paused, "new")).unwrap();
        assert_eq!(
            shown,
            json!({
                "plan": { "by": "you", "at_ms": 1000, "from": "from the web UI, Tasks page" },
                "step": { "by": "lead session \"Fix\"", "at_ms": 2000 },
                "merge": { "by": "you", "at_ms": 4000 },
            })
        );
        let shown = serde_json::to_value(StepPauses::of(&paused, "old")).unwrap();
        assert_eq!(shown["step"], json!({ "by": "you", "at_ms": 3000 }));
    }

    /// Issue #4359: when pauses and resumes of a plan overlap, the audit log and the activity
    /// have them in the order they were made, and the last says how the plan was left.
    #[tokio::test]
    async fn overlapping_pauses_and_resumes_are_recorded_in_the_order_they_were_made() {
        let (_root, profile, agent, server, pauses) = owner_merge_setup(false).await;
        let s = server.shared.clone();
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|threads| {
            for n in 0..8 {
                let (s, start) = (&s, &start);
                threads.spawn(move || {
                    let caller = PauseCaller {
                        by: "you".to_owned(),
                        from: PlanActionFrom::WebUi,
                        place: None,
                    };
                    start.wait();
                    for _ in 0..40 {
                        // One that finds the plan already so is refused, and not recorded.
                        let _ = pause_plan(s, 5, None, n % 2 == 0, &caller);
                    }
                });
            }
        });
        let audited: Vec<PlanPauseRecord> =
            AuditLog::read_records(&profile.audit_path(), usize::MAX)
                .unwrap()
                .into_iter()
                .filter_map(|record| match record {
                    AuditRecord::PlanPause(record) => Some(record),
                    _ => None,
                })
                .collect();
        assert!(!audited.is_empty());
        for (n, record) in audited.iter().enumerate() {
            let expected = if n % 2 == 0 {
                PlanPauseEvent::Pause
            } else {
                PlanPauseEvent::Resume
            };
            assert_eq!(record.plan_pause, expected, "record {n}");
        }
        assert_eq!(audited.len() % 2 == 1, pauses.now().plan.is_some());
        let said: Vec<String> = s
            .feed
            .lock()
            .unwrap()
            .iter()
            .filter_map(|item| item["text"].as_str())
            .filter(|text| text.starts_with("Paused ") || text.starts_with("Resumed "))
            .map(str::to_owned)
            .collect();
        let texts: Vec<String> = audited.iter().map(PlanPauseRecord::text).collect();
        assert_eq!(said, texts);
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #4359: each pause and resume is kept in one write with its record, which stays until
    /// it is audited. A run that goes on after a restart first audits those left, in order, with
    /// who asked and from where, but not one it had written already; the activity, which starts
    /// empty, says them all. One that couldn't be written is audited when its run ends.
    #[tokio::test]
    async fn pauses_around_a_restart_are_kept_and_audited_once_in_order() {
        let (_root, profile, agent, server, pauses) = owner_merge_setup(false).await;
        let s = server.shared.clone();
        let audited = || -> Vec<PlanPauseRecord> {
            AuditLog::read_records(&profile.audit_path(), usize::MAX)
                .unwrap()
                .into_iter()
                .filter_map(|record| match record {
                    AuditRecord::PlanPause(record) => Some(record),
                    _ => None,
                })
                .collect()
        };
        let writes = Arc::new(Mutex::new(Vec::new()));
        let kept = writes.clone();
        pauses.set_keep(move |paused| kept.lock().unwrap().push(paused.clone()));
        let caller = PauseCaller {
            by: "peer bob".to_owned(),
            from: PlanActionFrom::WebUi,
            place: Some(PausePlace::Page(UiPage::Tasks)),
        };
        for step in [None, Some("ship")] {
            for resume in [false, true] {
                pause_plan(&s, 5, step, resume, &caller).unwrap();
            }
        }
        let log = audited();
        assert_eq!(log.len(), 4);
        let mut expected = vec![(false, vec![])];
        for (n, record) in log.iter().enumerate() {
            let paused = n % 2 == 0;
            expected.extend([(paused, vec![record.clone()]), (paused, vec![])]);
        }
        let writes: Vec<_> = writes
            .lock()
            .unwrap()
            .iter()
            .map(|p| {
                let paused = p.plan.is_some() || !p.steps.is_empty();
                (paused, p.unaudited_pauses.clone())
            })
            .collect();
        assert_eq!(writes, expected);

        let paused = PlanPauseRecord {
            plan: 4,
            run: "run-4".to_owned(),
            ..log[0].clone()
        };
        let resumed = PlanPauseRecord {
            plan: 4,
            run: "run-4".to_owned(),
            from: PlanActionFrom::Idea,
            place: Some(PausePlace::Idea("idea-3".to_owned())),
            ..log[1].clone()
        };
        // It stopped once the first was written, before noting so.
        AuditLog::new(profile.audit_path()).record_plan_pause(&paused);
        let mut check = task(6, "waiting", Some(4));
        check.step = Some("check".to_owned());
        s.tasks.lock().unwrap().push(check);
        let dir = profile.runs_in_progress_dir();
        PlanProgress {
            run_id: "run-4".to_owned(),
            text: "check @worker Report the health of the service".to_owned(),
            started: crate::runs::unix_now(),
            plan: 4,
            steps: HashMap::from([("check".to_owned(), 6)]),
            paused: crate::plan::Paused {
                unaudited_pauses: vec![paused.clone(), resumed.clone()],
                ..Default::default()
            },
            ..PlanProgress::default()
        }
        .keep(&dir)
        .unwrap();

        assert_eq!(resume_plans(&s).tasks, 1);
        assert_eq!(audited()[4..], [paused.clone(), resumed.clone()]);
        for record in [&paused, &resumed] {
            assert_eq!(times_said(&s, record), 1, "{}", record.text());
        }
        let bytes = std::fs::read(PlanProgress::path(&dir, 4)).unwrap();
        let kept: PlanProgress = serde_json::from_slice(&bytes).unwrap();
        assert!(kept.paused.unaudited_pauses.is_empty());

        let unblock = block_audit_log(&profile);
        pause_plan(&s, 4, None, false, &caller).unwrap();
        unblock();
        assert_eq!(audited().len(), 6);
        assert_eq!(cancel_running(&s, 6, "boss", None).await, Ok(true));
        let log = audited();
        assert_eq!(log.len(), 7);
        assert_eq!(log[6].plan, 4);
        assert_eq!(log[6].plan_pause, PlanPauseEvent::Pause);
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// How often the activity says `record`.
    fn times_said(s: &Shared, record: &PlanPauseRecord) -> usize {
        let text = record.text();
        let feed = s.feed.lock().unwrap();
        feed.iter().filter(|item| item["text"] == text).count()
    }

    /// Makes the audit log unwritable, with a folder in its place, until the answer is called.
    fn block_audit_log(profile: &Profile) -> impl FnOnce() + use<> {
        let path = profile.audit_path();
        let aside = path.with_extension("aside");
        let kept = path.exists();
        if kept {
            std::fs::rename(&path, &aside).unwrap();
        }
        std::fs::create_dir_all(&path).unwrap();
        move || {
            std::fs::remove_dir(&path).unwrap();
            if kept {
                std::fs::rename(&aside, &path).unwrap();
            }
        }
    }

    /// Issue #4359: a pause that can't be written to the audit log is still said in the
    /// activity, and stays kept until it is written: before the run's next pause or resume, or
    /// at a restart, which keeps it too while the log still can't be written.
    #[tokio::test]
    async fn a_pause_that_cant_be_audited_is_kept_until_it_is() {
        let (_root, profile, agent, server, pauses) = owner_merge_setup(false).await;
        let s = server.shared.clone();
        let audited = || -> Vec<PlanPauseRecord> {
            AuditLog::read_records(&profile.audit_path(), usize::MAX)
                .unwrap()
                .into_iter()
                .filter_map(|record| match record {
                    AuditRecord::PlanPause(record) => Some(record),
                    _ => None,
                })
                .collect()
        };
        let caller = PauseCaller {
            by: "you".to_owned(),
            from: PlanActionFrom::WebUi,
            place: None,
        };

        let unblock = block_audit_log(&profile);
        pause_plan(&s, 5, None, false, &caller).unwrap();
        let left = pauses.now().unaudited_pauses;
        assert_eq!(left.len(), 1);
        assert_eq!(times_said(&s, &left[0]), 1);

        let dir = profile.runs_in_progress_dir();
        let mut progress = PlanProgress {
            run_id: "run-5".to_owned(),
            plan: 5,
            paused: pauses.now(),
            ..PlanProgress::default()
        };
        progress.keep(&dir).unwrap();
        let kept = || -> Vec<PlanPauseRecord> {
            let bytes = std::fs::read(PlanProgress::path(&dir, 5)).unwrap();
            let kept: PlanProgress = serde_json::from_slice(&bytes).unwrap();
            kept.paused.unaudited_pauses
        };
        audit_changes_left(&s, &mut progress, &dir);
        assert_eq!(progress.paused.unaudited_pauses, left);
        assert_eq!(kept(), left);

        unblock();
        pause_plan(&s, 5, None, true, &caller).unwrap();
        let log = audited();
        assert_eq!(log.len(), 2);
        assert_eq!(log[0], left[0]);
        assert_eq!(log[1].plan_pause, PlanPauseEvent::Resume);
        assert!(pauses.now().unaudited_pauses.is_empty());

        let other = PlanPauseRecord {
            run: "run-6".to_owned(),
            ..left[0].clone()
        };
        progress.paused.unaudited_pauses = vec![other.clone()];
        audit_changes_left(&s, &mut progress, &dir);
        assert_eq!(audited()[2..], [other]);
        assert!(kept().is_empty());
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #4359: a pause of a step that makes Microsoft 365 changes, which goes on with those
    /// it is making, doesn't say that it stops.
    #[tokio::test]
    async fn a_pause_of_a_step_that_applies_changes_says_those_being_made_finish() {
        let (_root, profile, agent, server, _pauses) = owner_merge_setup(false).await;
        let s = server.shared.clone();
        let plan = Plan::parse(
            "draft @worker:app mcp=workiq Draft the replies\n\
             ok after draft approve @me Send these replies?\n\
             send after ok @workiq apply=draft",
        )
        .unwrap();
        {
            let mut plans = s.plans.lock().unwrap();
            let control = plans.get_mut(&5).unwrap();
            control.plan = Arc::new(plan);
            control.steps = ["draft", "ok", "send"]
                .map(str::to_owned)
                .into_iter()
                .zip(80..)
                .collect();
        }
        for (id, step) in [(80, "draft"), (82, "send")] {
            let mut card = task(id, "running", Some(5));
            card.step = Some(step.to_owned());
            s.tasks.lock().unwrap().push(card);
        }
        let caller = PauseCaller {
            by: "you".to_owned(),
            from: PlanActionFrom::WebUi,
            place: None,
        };
        let pause = |step| pause_plan(&s, 5, Some(step), false, &caller).unwrap();
        assert_eq!(
            pause("send"),
            "Paused step send of plan 5: it doesn't start until you resume it; Microsoft 365 \
             changes already being made finish."
        );
        assert_eq!(
            pause("draft"),
            "Paused step draft of plan 5 until you resume it."
        );
        let held: Vec<String> = AuditLog::read_records(&profile.audit_path(), usize::MAX)
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                AuditRecord::PlanPause(record) => Some(record.held),
                _ => None,
            })
            .collect();
        assert_eq!(
            held,
            [
                "it doesn't start until you resume it; Microsoft 365 changes already being made \
                 finish",
                "it doesn't run until you resume it",
            ]
        );
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// A run that goes on after a restart first audits, in order, the changes to its waits the
    /// agent stopped before auditing, but not one it had written already. Start without waiting
    /// right as it is taken up, before its issues are set up, is kept at once for another
    /// restart, and is in its record. Run after it checks the plan it names without the lock of
    /// the checks at plans' starts, which every plan's start needs.
    #[tokio::test]
    async fn wait_changes_around_a_restart_are_kept_and_audited_once_in_order() {
        use crate::agent::AgentConfig;
        use crate::plan::{Wait, WaitOn};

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
        let caller = || WaitCaller {
            by: "you".to_owned(),
            from: PlanActionFrom::WebUi,
            start_now: false,
        };
        let audited = || -> Vec<PlanWaitRecord> {
            AuditLog::read_records(&profile.audit_path(), usize::MAX)
                .unwrap()
                .into_iter()
                .filter_map(|record| match record {
                    AuditRecord::PlanWait(record) => Some(record),
                    _ => None,
                })
                .collect()
        };

        let wait = Wait::parse("#3").unwrap();
        let added = PlanWaitRecord {
            ts_ms: 1,
            plan_wait: PlanWaitAction::RunAfter,
            plan: 4,
            run: "run-4".to_owned(),
            by: "you".to_owned(),
            from: PlanActionFrom::WebUi,
            waits: vec![wait.clone()],
        };
        let released = PlanWaitRecord {
            ts_ms: 2,
            plan_wait: PlanWaitAction::StartWithoutWaiting,
            ..added.clone()
        };
        let again = PlanWaitRecord {
            ts_ms: 3,
            ..added.clone()
        };
        // It stopped once the first was written, before noting so.
        AuditLog::new(profile.audit_path()).record_plan_wait(&added);
        let mut check = task(5, "waiting", Some(4));
        check.step = Some("check".to_owned());
        s.tasks.lock().unwrap().push(check);
        let dir = profile.runs_in_progress_dir();
        PlanProgress {
            run_id: "run-4".to_owned(),
            text: "check @worker Report the health of the service".to_owned(),
            started: crate::runs::unix_now(),
            plan: 4,
            steps: HashMap::from([("check".to_owned(), 5)]),
            paused: crate::plan::Paused {
                waits: vec![WaitOn::new(wait.clone())],
                unaudited_waits: vec![added.clone(), released.clone(), again.clone()],
                ..Default::default()
            },
            ..PlanProgress::default()
        }
        .keep(&dir)
        .unwrap();
        let kept = || -> crate::plan::Paused {
            let bytes = std::fs::read(PlanProgress::path(&dir, 4)).unwrap();
            serde_json::from_slice::<PlanProgress>(&bytes)
                .unwrap()
                .paused
        };

        assert_eq!(resume_plans(&s).tasks, 1);
        assert_eq!(audited(), [added.clone(), released.clone(), again.clone()]);
        assert!(kept().unaudited_waits.is_empty());

        // Its runner hasn't had a turn yet on this test's one thread.
        assert!(!s.run_retries.lock().unwrap().contains_key("run-4"));
        let _ = stop_waiting_route(State(s.clone()), Path(4), caller())
            .await
            .unwrap();
        assert!(!s.run_retries.lock().unwrap().contains_key("run-4"));
        let now = kept();
        assert!(now.waits.is_empty() && now.unaudited_waits.is_empty());
        assert_eq!(now.released_waits.len(), 1);
        let log = audited();
        assert_eq!(log[..3], [added, released, again]);
        assert_eq!(log.len(), 4);
        assert_eq!(log[3].waits, [wait]);
        assert_eq!(log[3].ts_ms, now.released_waits[0].ts_ms);

        let refused = {
            let _starting = s.starting.lock().unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            let (s, caller) = (s.clone(), caller());
            std::thread::spawn(move || tx.send(add_wait(&s, 4, "plan 999999", caller)));
            rx.recv_timeout(Duration::from_secs(20))
                .expect("it waited for the lock")
        };
        let (status, Json(error)) = refused.unwrap_err();
        assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
        assert_eq!(audited().len(), 4);

        assert_eq!(cancel_running(&s, 5, "boss", None).await, Ok(true));
        let run = RunRecord::load(&profile.runs_dir(), "run-4").unwrap();
        assert_eq!(run.released_waits, now.released_waits);
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #4172: a run kept by a release before waits said what added them goes on with its
    /// automatic overlap wait marked as one, so it can end early; its `wait:` line and its
    /// **Run after it** wait, which name files too, still wait for all of the other plan.
    #[tokio::test]
    async fn overlap_waits_kept_by_an_older_release_are_told_from_those_asked_for() {
        use crate::agent::AgentConfig;
        use crate::plan::{Wait, WaitOn};

        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        let mut config = AgentConfig::new("boss", profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, events) = Agent::bind(config).await.unwrap();
        let info = UiInfo {
            profile: profile.clone(),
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
        let s = server.shared.clone();
        AuditLog::new(profile.audit_path()).record_plan_wait(&PlanWaitRecord {
            ts_ms: 1,
            plan_wait: PlanWaitAction::RunAfter,
            plan: 4,
            run: "run-4".to_owned(),
            by: "you".to_owned(),
            from: PlanActionFrom::WebUi,
            waits: vec![Wait::Plan(8)],
        });
        let mut check = task(5, "waiting", Some(4));
        check.step = Some("check".to_owned());
        s.tasks.lock().unwrap().push(check);
        let dir = profile.runs_in_progress_dir();
        let old = |n: u64| WaitOn {
            files: vec!["src/x.rs".to_owned()],
            overlap: None,
            ..WaitOn::new(Wait::Plan(n))
        };
        PlanProgress {
            run_id: "run-4".to_owned(),
            text: "wait: plan 7\ncheck @worker Report the health of the service".to_owned(),
            started: crate::runs::unix_now(),
            plan: 4,
            steps: HashMap::from([("check".to_owned(), 5)]),
            paused: crate::plan::Paused {
                waits: vec![old(7), old(8), old(9)],
                ..Default::default()
            },
            ..PlanProgress::default()
        }
        .keep(&dir)
        .unwrap();
        let path = PlanProgress::path(&dir, 4);
        let kept = || std::fs::read_to_string(&path).unwrap();
        assert!(!kept().contains("overlap\""), "as an older release kept it");

        assert_eq!(resume_plans(&s).tasks, 1);
        let marked: PlanProgress = serde_json::from_str(&kept()).unwrap();
        let marked: Vec<_> = marked
            .paused
            .waits
            .iter()
            .map(|on| (on.wait.clone(), on.overlap))
            .collect();
        assert_eq!(
            marked,
            [
                (Wait::Plan(7), Some(false)),
                (Wait::Plan(8), Some(false)),
                (Wait::Plan(9), Some(true)),
            ]
        );
        assert_eq!(cancel_running(&s, 5, "boss", None).await, Ok(true));
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #1600: Move to… gets how far a running step got (`GET` on its move route), to say
    /// what moving it now drops: the attempt its model is on, its tool calls and edits in it
    /// (still once its checks run, when its progress no longer says them), and the check it
    /// runs; for a pull request step, its review round in progress, and no round while it
    /// waits between rounds. A step in an attempt another may follow, or in a round, may move
    /// now or once that ends; one on its last attempt (as its plan says, until its peer says),
    /// which ends it, one between rounds, or one that hasn't started, moves now.
    #[tokio::test]
    async fn what_move_to_gets_for_a_running_step_names_how_far_its_attempt_or_round_got() {
        use crate::agent::AgentConfig;
        use crate::protocol::{Activity, ActivityCheck, ActivityCheckStatus, Phase, Progress};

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
        let plan = Plan::parse(
            "build @worker:app verify=test,lint attempts=3 Build it\n\
             ship after build pr @worker:app\nlater after ship @worker:app Later\n\
             docs @worker:app Write docs",
        )
        .unwrap();
        let ids = [("build", 91), ("ship", 92), ("later", 93), ("docs", 94)];
        let moves = crate::plan::RunMoves::new(Default::default());
        s.plans.lock().unwrap().insert(
            5,
            PlanControl {
                pauses: crate::plan::RunPauses::new(Default::default()),
                moves: moves.clone(),
                plan: Arc::new(plan.clone()),
                steps: ids.iter().map(|(s, id)| ((*s).to_owned(), *id)).collect(),
                run: "run-5".to_owned(),
                resumes: None,
                title: "Build it".to_owned(),
                repo: None,
                changed: Default::default(),
                written: Arc::new(plan.clone()),
                waits_for: Vec::new(),
                wait_repo: None,
                order: Default::default(),
            },
        );
        let views = ids.map(|(step, id)| {
            let defined = plan.steps.iter().find(|s| s.id == step).unwrap();
            step_view(id, 5, defined, None)
        });
        s.tasks.lock().unwrap().extend(views);
        let runs = |id: u64, progress: Progress| {
            let state = StepState::Running {
                peer: "worker".to_owned(),
                progress: Some(progress),
            };
            s.update_task(id, |t| apply_state(&s, t, &state));
        };
        let attempt = |n: u32, of: u32, phase: Phase, text: &str| Progress {
            attempt: Some(n),
            attempts: Some(of),
            ..Progress::new(phase, text)
        };
        let activity = |tool_calls: u64, edits: u64, files: &[&str], checks| Activity {
            tool_calls,
            edits,
            files: files.iter().map(|f| (*f).to_owned()).collect(),
            checks,
            ..Activity::default()
        };
        let so_far = |step: &str| step_so_far(&s, 5, step).unwrap();

        // Its model works on its second attempt and runs check lint as it does.
        let lint = ActivityCheck {
            name: "lint".to_owned(),
            status: ActivityCheckStatus::Running,
        };
        let working = "attempt 2 of 3: the model is working, told what failed (test)";
        runs(
            91,
            Progress {
                activity: Some(activity(14, 3, &["src/a.rs", "src/b.rs"], vec![lint])),
                ..attempt(2, 3, Phase::Running, working)
            },
        );
        assert_eq!(
            so_far("build"),
            json!({
                "running": true, "peer": "worker", "round": null, "attempt": 2, "attempts": 3,
                "tool_calls": 14, "edits": 3, "files": 2, "check": "lint",
                "progress": "attempt 2 of 3: 14 tool calls, 3 edits to 2 files; running check \
                             lint",
                "when": ["now", "attempt_end"], "moving_to": null,
            })
        );
        // Its attempt's checks run: what the model did in it still shows.
        runs(
            91,
            attempt(
                2,
                3,
                Phase::Checking,
                "attempt 2 of 3: running check test (1 of 2)",
            ),
        );
        let build = so_far("build");
        assert_eq!(
            build["progress"],
            "attempt 2 of 3: 14 tool calls, 3 edits to 2 files; running check test"
        );
        assert_eq!(
            (build["tool_calls"].clone(), build["check"].clone()),
            (json!(14), json!("test"))
        );
        // Its next attempt starts over.
        runs(
            91,
            attempt(3, 3, Phase::Running, "attempt 3 of 3: the model is working"),
        );
        assert_eq!(so_far("build")["progress"], "attempt 3 of 3");
        // Its last attempt ends the step, so it only moves now: asked to wait for that attempt,
        // it refuses and keeps nothing.
        assert_eq!(so_far("build")["when"], json!(["now"]));
        let wait = MoveStep {
            to: "@other".to_owned(),
            why: None,
            when: MoveWhen::AttemptEnd,
        };
        let refused = move_step_route(
            State(s.clone()),
            Path((5, "build".to_owned())),
            Ok(Json(wait)),
        );
        let Err((status, Json(error))) = refused.await else {
            panic!("it waits for its last attempt");
        };
        assert_eq!(
            (status.as_u16(), error["error"].clone()),
            (
                409,
                json!(
                    "step build is on its last attempt (attempt 3 of 3), which ends the step: it \
                     can only move now"
                )
            )
        );
        assert!(moves.after_of("build").is_none() && moves.now().is_empty());
        // So does a step of one attempt, as its plan says, before its peer says which.
        runs(94, Progress::new(Phase::Running, "the model is working"));
        let docs = so_far("docs");
        assert_eq!(
            (docs["attempts"].clone(), docs["when"].clone()),
            (json!(1), json!(["now"]))
        );

        // A pull request step's review round in progress, then its wait for CI after it.
        for t in s.tasks.lock().unwrap().iter_mut().filter(|t| t.id == 92) {
            t.pull = Some(crate::pulls::retry::PullRef {
                number: 7,
                url: "https://github.com/acme/app/pull/7".to_owned(),
            });
        }
        runs(
            92,
            Progress::new(
                Phase::PullRequest,
                "pull request #7: review round 1 of 3: addressing 2 review comments \
                 (https://github.com/acme/app/pull/7)",
            ),
        );
        let round = "review round 1 of 3 · attempt 1 of 2: the model is addressing pull request \
                     review comments";
        runs(
            92,
            Progress {
                activity: Some(activity(5, 0, &[], Vec::new())),
                ..attempt(1, 2, Phase::Running, round)
            },
        );
        let ship = so_far("ship");
        assert_eq!(
            (
                ship["round"].clone(),
                ship["progress"].clone(),
                ship["when"].clone()
            ),
            (
                json!("review round 1 of 3"),
                json!("review round 1 of 3, attempt 1 of 2: 5 tool calls, no edits"),
                json!(["now", "attempt_end"]),
            )
        );
        runs(
            92,
            Progress {
                waiting: Some(crate::protocol::Waiting::Github),
                ..Progress::new(
                    Phase::PullRequest,
                    "pull request #7: waiting for GitHub checks on `abc1234` (review round 1 of \
                     3) (https://github.com/acme/app/pull/7)",
                )
            },
        );
        let ship = so_far("ship");
        assert_eq!(
            (
                ship["running"].clone(),
                ship["round"].clone(),
                ship["progress"].clone()
            ),
            (json!(true), Value::Null, Value::Null)
        );
        assert_eq!(ship["when"], json!(["now"]), "no round to wait for");

        // A step that hasn't started moves now; one that ended, or isn't the plan's, doesn't.
        assert_eq!(
            so_far("later"),
            json!({ "running": false, "when": ["now"], "moving_to": null })
        );
        s.update_task(93, |t| t.finished_ms = Some(1));
        let error = |step: &str| match step_so_far(&s, 5, step) {
            Ok(answer) => panic!("{answer}"),
            Err((status, Json(error))) => (status.as_u16(), error["error"].clone()),
        };
        assert_eq!(error("later"), (409, json!("step later has already ended")));
        assert_eq!(error("nope"), (404, json!("plan 5 has no step nope")));
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #1309: moving a plan's or a peer's steps tries each step that hasn't ended (of
    /// the peer's, those on it) and, when none moves, says why for each, naming the step (and
    /// its plan, for a peer's steps): a 400 when no step could run where they go, else a 409.
    /// It refuses moving a peer's steps to that peer itself and a reason too long, and a peer
    /// with no step on it.
    #[tokio::test]
    async fn moving_a_plans_or_a_peers_steps_says_why_each_step_stays() {
        use crate::agent::AgentConfig;
        use crate::protocol::{Phase, Progress};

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
        let plan = Plan::parse(
            "build @worker:app Build it\nok after build approve @me Fine?\n\
             later after ok @worker:app Later\nlint @worker:app Lint",
        )
        .unwrap();
        let moves = crate::plan::RunMoves::new(Default::default());
        let ids = [("build", 81), ("ok", 82), ("later", 83), ("lint", 84)];
        s.plans.lock().unwrap().insert(
            5,
            PlanControl {
                pauses: crate::plan::RunPauses::new(Default::default()),
                moves: moves.clone(),
                plan: Arc::new(plan.clone()),
                steps: ids.iter().map(|(s, id)| ((*s).to_owned(), *id)).collect(),
                run: "run-5".to_owned(),
                resumes: None,
                title: "Build it".to_owned(),
                repo: None,
                changed: Default::default(),
                written: Arc::new(plan),
                waits_for: Vec::new(),
                wait_repo: None,
                order: Default::default(),
            },
        );
        let tasks = ids.map(|(step, id)| {
            let mut t = task(id, "waiting", Some(5));
            t.step = Some(step.to_owned());
            t.target = "@worker:app".to_owned();
            t
        });
        let [mut build, mut ok, later, mut lint] = tasks;
        build.status = "running";
        build.target = "worker:app".to_owned();
        build.progress = Some(Progress::new(Phase::Running, "the model is working"));
        ok.approval = true;
        ok.target = "@me".to_owned();
        lint.status = "done";
        lint.finished_ms = Some(1);
        s.tasks.lock().unwrap().extend([build, ok, later, lint]);
        let error = |answer: Result<Value, ApiError>| match answer {
            Ok(answer) => panic!("moved: {answer}"),
            Err((status, Json(error))) => (status.as_u16(), error["error"].clone()),
        };

        assert_eq!(
            error(move_all_plan_steps(&s, 5, "@other", None)),
            (
                409,
                json!(
                    "none of plan 5's steps moved: step build: other is not connected; step ok \
                     can't move: a sign-off waits for its person; step later: other is not \
                     connected"
                )
            )
        );
        assert_eq!(
            error(move_peer_steps(&s, "worker", "@other", None)),
            (
                400,
                json!(
                    "none of worker's steps moved: step build of plan 5: other is not \
                     connected; step later of plan 5: other is not connected"
                )
            )
        );
        assert_eq!(
            error(move_peer_steps(&s, "worker", "@worker", None)),
            (
                400,
                json!("pick a peer or squad other than worker for its steps")
            )
        );
        let long = "x".repeat(301);
        assert_eq!(
            error(move_peer_steps(&s, "worker", "@other", Some(&long))).0,
            400
        );
        assert_eq!(
            error(move_peer_steps(&s, "worker3", "@other", None)),
            (409, json!("no step of a plan running here is on worker3"))
        );
        assert_eq!(error(move_all_plan_steps(&s, 6, "@other", None)).0, 404);
        assert!(moves.now().is_empty(), "nothing moved");
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// `POST /api/pr/merge` asks the boss to try again only a merge it left to its owner
    /// (#1132): a 409 while the step's merge isn't left to the owner, a 404 for a pull request
    /// no running plan here has, a 400 for a value that isn't one; else the run's pauses carry
    /// the ask for the step, which the boss takes once.
    #[tokio::test]
    async fn trying_a_merge_again_needs_a_merge_left_to_the_owner() {
        use crate::agent::AgentConfig;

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
        let plan = Plan::parse("ship @worker Ship it").unwrap();
        let pauses = crate::plan::RunPauses::new(Default::default());
        s.plans.lock().unwrap().insert(
            5,
            PlanControl {
                pauses: pauses.clone(),
                moves: crate::plan::RunMoves::new(Default::default()),
                plan: Arc::new(plan.clone()),
                steps: HashMap::from([("ship".to_owned(), 77)]),
                run: "run-5".to_owned(),
                resumes: None,
                title: "Ship it".to_owned(),
                repo: None,
                changed: Default::default(),
                written: Arc::new(plan),
                waits_for: Vec::new(),
                wait_repo: None,
                order: Default::default(),
            },
        );
        let url = "https://github.com/acme/app/pull/1115";
        let mut card = task(77, "running", Some(5));
        card.step = Some("ship".to_owned());
        card.pull_request = true;
        card.pull = Some(crate::pulls::retry::PullRef {
            number: 1115,
            url: url.to_owned(),
        });
        card.progress = Some(crate::protocol::Progress::default());
        s.tasks.lock().unwrap().push(card);
        let shown = "c".repeat(40);
        let ask_at = |pr: &str, head: Option<&str>| {
            let s = s.clone();
            let ask = MergePullRequest {
                pr: pr.to_owned(),
                head: head.map(str::to_owned),
            };
            async move {
                match merge_pull_request(State(s), Ok(Json(ask))).await {
                    Ok(Json(answer)) => (200, answer),
                    Err((status, Json(error))) => (status.as_u16(), error),
                }
            }
        };
        let ask = |pr: &str| ask_at(pr, Some(&shown));

        let (status, answer) = ask(url).await;
        assert_eq!(status, 409, "{answer}");
        assert_eq!(
            answer["error"],
            "the boss hasn't left the merge of step ship to you"
        );
        assert!(pauses.take_merge_retry("ship").is_none());
        assert_eq!(ask("1116").await.0, 404);
        assert_eq!(ask("nope").await.0, 400);

        for t in s.tasks.lock().unwrap().iter_mut().filter(|t| t.id == 77) {
            let progress = t.progress.as_mut().unwrap();
            progress.merge_left = true;
            progress.ready_pull_request = Some(crate::protocol::ReadyPullRequest {
                url: url.to_owned(),
                number: 1115,
                head: shown.clone(),
                base: "main".into(),
                base_commit: "b".repeat(40),
                without_ci: None,
            });
        }
        let (status, answer) = ask("1115").await;
        assert_eq!(status, 200, "{answer}");
        assert_eq!(
            answer["message"],
            "Asked the boss to check pull request #1115 and merge it again."
        );
        let taken = pauses.take_merge_retry("ship");
        assert_eq!(taken, Some(Some(shown.clone())), "the boss takes the ask");
        assert!(pauses.take_merge_retry("ship").is_none(), "once");
        // `proofkin pr merge` asks the running web UI the same.
        let said = merge_pull_in_running_ui(&profile, url, Some(&shown))
            .await
            .unwrap();
        assert_eq!(
            said.as_deref(),
            Some("Asked the boss to check pull request #1115 and merge it again.")
        );
        assert!(pauses.take_merge_retry("ship").is_some());
        for t in s.tasks.lock().unwrap().iter_mut().filter(|t| t.id == 77) {
            t.progress.as_mut().unwrap().merge_left = false;
        }
        let refused = merge_pull_in_running_ui(&profile, "1115", Some(&shown))
            .await
            .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "the boss hasn't left the merge of step ship to you"
        );
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// The `.proofkin/` change of step ship's pull request #1115 of running plan 5 (run-5), as
    /// its card shows it when the boss left its merge to the owner (#3040).
    const OWNER_FILES: [&str; 2] = [".proofkin/plan-conventions.md", ".proofkin/skills/x.md"];

    /// A boss's web UI with plan 5 running, whose step ship's card shows a `.proofkin/` change
    /// left to its owner when `left`, and the run's pauses.
    async fn owner_merge_setup(
        left: bool,
    ) -> (
        tempfile::TempDir,
        Profile,
        Agent,
        UiServer,
        crate::plan::RunPauses,
    ) {
        use crate::agent::AgentConfig;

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
        let plan = Plan::parse("ship @worker Ship it").unwrap();
        let pauses = crate::plan::RunPauses::new(Default::default());
        s.plans.lock().unwrap().insert(
            5,
            PlanControl {
                pauses: pauses.clone(),
                moves: crate::plan::RunMoves::new(Default::default()),
                plan: Arc::new(plan.clone()),
                steps: HashMap::from([("ship".to_owned(), 77)]),
                run: "run-5".to_owned(),
                resumes: None,
                title: "Ship it".to_owned(),
                repo: None,
                changed: Default::default(),
                written: Arc::new(plan),
                waits_for: Vec::new(),
                wait_repo: None,
                order: Default::default(),
            },
        );
        let mut card = task(77, "running", Some(5));
        card.step = Some("ship".to_owned());
        card.pull_request = true;
        card.pull = Some(crate::pulls::retry::PullRef {
            number: 1115,
            url: "https://github.com/acme/app/pull/1115".to_owned(),
        });
        card.progress = Some(crate::protocol::Progress {
            merge_left: left,
            owner_merge: left.then(|| {
                Box::new(crate::protocol::OwnerMerge {
                    head: "abc123".to_owned(),
                    base: "main".into(),
                    base_commit: "b".repeat(40),
                    files: OWNER_FILES.map(str::to_owned).to_vec(),
                    diff: ".proofkin/plan-conventions.md (modified)\n+merge=owner\n".to_owned(),
                    diff_hash: "hash-1".to_owned(),
                    approved: false,
                    approval_dropped_on_base_change: false,
                    by: None,
                })
            }),
            ..Default::default()
        });
        s.tasks.lock().unwrap().push(card);
        (root, profile, agent, server, pauses)
    }

    /// The owner-merge records in `profile`'s audit log.
    fn owner_merge_records(profile: &Profile) -> Vec<crate::audit::OwnerMergeRecord> {
        AuditLog::read_records(&profile.audit_path(), 100)
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                crate::audit::AuditRecord::OwnerMerge(record) => Some(*record),
                _ => None,
            })
            .collect()
    }

    fn owner_ask(files: &[&str], diff_hash: &str) -> MergeAsOwner {
        MergeAsOwner {
            files: files.iter().map(|f| (*f).to_owned()).collect(),
            diff_hash: diff_hash.to_owned(),
        }
    }

    /// Merge anyway on a merge a setting keeps with its owner (#4620) is for the ready head the
    /// step's card shows: a 409 without one or for another, and the click is kept with that
    /// head. Only the owner's click counts: a 403 for someone else signed in, a link's session
    /// or the stand-in. Where the boss merges by itself it only releases the pull request, at any
    /// head and for anyone the web UI lets in.
    #[tokio::test]
    async fn merge_anyway_on_a_kept_merge_is_for_the_head_the_card_shows() {
        let (_root, _profile, agent, server, pauses) = owner_merge_setup(false).await;
        let s = server.shared.clone();
        let ready = "c".repeat(40);
        let show = |who, head: Option<&str>| {
            for t in s.tasks.lock().unwrap().iter_mut().filter(|t| t.id == 77) {
                let progress = t.progress.as_mut().unwrap();
                progress.main_failing = Some(Box::new(3));
                progress.merge_by = Some(Box::new(crate::owner_keeps::Decision {
                    who,
                    from: crate::owner_keeps::SetBy::Project,
                    why: "project shop".to_owned(),
                }));
                progress.ready_pull_request = head.map(|head| crate::protocol::ReadyPullRequest {
                    url: "https://github.com/acme/app/pull/1115".to_owned(),
                    number: 1115,
                    head: head.to_owned(),
                    base: "main".into(),
                    base_commit: "b".repeat(40),
                    without_ci: None,
                });
            }
        };
        let owner = OwnerAsker::Owner { by: "you".into() };
        let asked_by =
            |asker: &OwnerAsker, head: Option<&str>| match merge_anyway(&s, 5, "ship", asker, head)
            {
                Ok(_) => 200,
                Err((status, _)) => status.as_u16(),
            };
        let ask = |head: Option<&str>| asked_by(&owner, head);
        show(Who::Owner, None);
        assert_eq!(ask(None), 409);
        show(Who::Owner, Some(&ready));
        assert_eq!(ask(Some(&"d".repeat(40))), 409);
        for missing in [None, Some(" ")] {
            assert_eq!(
                ask(missing),
                409,
                "{missing:?}: a page from before the upgrade"
            );
        }
        for other in [
            OwnerAsker::Peer("mallory".into()),
            OwnerAsker::LinkSession,
            OwnerAsker::StandIn,
        ] {
            assert_eq!(asked_by(&other, Some(&ready)), 403, "{other:?}");
        }
        assert_eq!(pauses.merged_anyway("ship"), None);
        assert_eq!(ask(Some(&ready)), 200);
        assert_eq!(pauses.merged_anyway("ship"), Some(3));
        assert_eq!(pauses.merged_anyway_head("ship"), Some(ready.clone()));
        assert_eq!(ask(Some(&ready)), 409, "released already");

        show(Who::Boss, Some(&ready));
        assert_eq!(asked_by(&OwnerAsker::Peer("mallory".into()), None), 200);
        assert_eq!(pauses.merged_anyway_head("ship"), None);
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Merge as owner (#3040) approves only the `.proofkin/` change the card showed: a 409
    /// before the boss left one to its owner, and for other files or another hash; the same
    /// files in another order are the same change, and approving it again changes nothing. The
    /// approval is kept in the run's pauses with who, the head, the files and the hash, and
    /// audited once with the run, step and pull request.
    #[tokio::test]
    async fn owner_merge_refuses_changed_diff() {
        let owner = owner_asker(true, None, Some("octo"));
        assert_eq!(owner, OwnerAsker::Owner { by: "you".into() });
        assert_eq!(
            owner_asker(false, Some("Octo"), Some("octo")),
            OwnerAsker::Owner { by: "Octo".into() },
            "the profile's own GitHub account, in any case"
        );

        let (_root, _, agent, server, _) = owner_merge_setup(false).await;
        let s = server.shared.clone();
        let (status, Json(error)) =
            merge_as_owner(&s, 5, "ship", &owner, &owner_ask(&OWNER_FILES, "hash-1")).unwrap_err();
        assert_eq!(status, StatusCode::CONFLICT, "{error}");
        assert_eq!(
            error["error"],
            "the boss hasn't left a .proofkin/ change of step ship to you"
        );
        let missing = merge_as_owner(&s, 6, "ship", &owner, &owner_ask(&OWNER_FILES, "hash-1"));
        assert_eq!(missing.unwrap_err().0, StatusCode::NOT_FOUND);
        agent.shutdown().await;
        server.stopped().await.unwrap();

        let (_root, profile, agent, server, pauses) = owner_merge_setup(true).await;
        let s = server.shared.clone();
        // Progress saved before #3366 can't be confirmed until the boss re-reads the diff.
        let set_base = |base: &str| {
            let mut tasks = s.tasks.lock().unwrap();
            let card = tasks.iter_mut().find(|t| t.id == 77).unwrap();
            let progress = card.progress.as_mut().unwrap();
            progress.owner_merge.as_mut().unwrap().base = base.to_owned();
        };
        set_base("");
        let stale = merge_as_owner(&s, 5, "ship", &owner, &owner_ask(&OWNER_FILES, "hash-1"));
        assert_eq!(stale.unwrap_err().0, StatusCode::CONFLICT);
        set_base("main");
        for ask in [
            owner_ask(&OWNER_FILES, "hash-2"),
            owner_ask(&OWNER_FILES[..1], "hash-1"),
            owner_ask(
                &[".proofkin/plan-conventions.md", ".proofkin/other.md"],
                "hash-1",
            ),
        ] {
            let (status, Json(error)) = merge_as_owner(&s, 5, "ship", &owner, &ask).unwrap_err();
            assert_eq!(status, StatusCode::CONFLICT, "{error}");
            assert!(
                error["error"]
                    .as_str()
                    .unwrap()
                    .starts_with("the .proofkin/ change of step ship differs"),
                "{error}"
            );
        }
        assert!(pauses.owner_merge("ship").is_none(), "nothing approved");
        assert!(owner_merge_records(&profile).is_empty(), "nothing audited");

        let shuffled = [OWNER_FILES[1], OWNER_FILES[0], OWNER_FILES[1]];
        let said = merge_as_owner(&s, 5, "ship", &owner, &owner_ask(&shuffled, "hash-1")).unwrap();
        assert!(
            said.starts_with("Approved the .proofkin/ change of step ship"),
            "{said}"
        );
        let approval = pauses.owner_merge("ship").expect("kept with the run");
        assert_eq!(approval.by, "you");
        assert_eq!(approval.head, "abc123");
        assert_eq!(approval.base, "main");
        assert_eq!(approval.base_commit, "b".repeat(40));
        assert_eq!(approval.files, OWNER_FILES);
        assert_eq!(approval.diff_hash, "hash-1");
        let records = owner_merge_records(&profile);
        assert_eq!(records.len(), 1, "audited once");
        assert_eq!(
            records[0].owner_merge,
            crate::audit::OwnerMergeEvent::Approved
        );
        assert_eq!(records[0].by, "you");
        assert_eq!(records[0].run, "run-5");
        assert_eq!(records[0].step, "ship");
        assert_eq!(
            records[0].pull.as_deref(),
            Some("https://github.com/acme/app/pull/1115")
        );
        assert_eq!(records[0].diff_hash, "hash-1");
        assert_eq!(records[0].base, approval.base);
        assert_eq!(records[0].base_commit, approval.base_commit);

        let again = merge_as_owner(&s, 5, "ship", &owner, &owner_ask(&OWNER_FILES, "hash-1"));
        let said = again.expect("the same change again is no refusal");
        assert!(said.contains("is approved already"), "{said}");
        assert_eq!(owner_merge_records(&profile).len(), 1, "audited once");
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Asks `asker` to merge the card's own `.proofkin/` change as owner, and checks that it
    /// gets a 403 that says why, with nothing approved or audited.
    async fn refused_as_owner(asker: OwnerAsker, why: &str) {
        let (_root, profile, agent, server, pauses) = owner_merge_setup(true).await;
        let ask = owner_ask(&OWNER_FILES, "hash-1");
        let (status, Json(error)) =
            merge_as_owner(&server.shared, 5, "ship", &asker, &ask).unwrap_err();
        assert_eq!(status, StatusCode::FORBIDDEN, "{error}");
        let error = error["error"].as_str().unwrap();
        assert!(
            error.starts_with("only the plan's owner may merge a .proofkin/ change as owner"),
            "{error}"
        );
        assert!(error.ends_with(why), "{error}");
        assert!(pauses.owner_merge("ship").is_none(), "nothing approved");
        assert!(owner_merge_records(&profile).is_empty(), "nothing audited");
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// A merge left to its owner is approved for the head its card showed (#2623): once the
    /// pull request's ready head changed, that ask is refused as changed since the owner looked,
    /// and so is one naming no head, both with `"reason": "changed"`, asking nothing of the
    /// boss. The head it shows now is accepted.
    #[tokio::test]
    async fn a_changed_head_refuses_the_merge_approval() {
        let (_root, profile, agent, server, pauses) = owner_merge_setup(false).await;
        let s = server.shared.clone();
        let url = "https://github.com/acme/app/pull/1115";
        let (shown, now) = ("c".repeat(40), "d".repeat(40));
        for t in s.tasks.lock().unwrap().iter_mut().filter(|t| t.id == 77) {
            let progress = t.progress.as_mut().unwrap();
            progress.merge_left = true;
            progress.ready_pull_request = Some(crate::protocol::ReadyPullRequest {
                url: url.to_owned(),
                number: 1115,
                head: now.clone(),
                base: "main".into(),
                base_commit: "b".repeat(40),
                without_ci: None,
            });
        }
        let ask = |head: Option<&str>| {
            let s = s.clone();
            let ask = MergePullRequest {
                pr: "1115".to_owned(),
                head: head.map(str::to_owned),
            };
            async move {
                match merge_pull_request(State(s), Ok(Json(ask))).await {
                    Ok(Json(answer)) => (200, answer),
                    Err((status, Json(error))) => (status.as_u16(), error),
                }
            }
        };

        let (status, stale) = ask(Some(&shown)).await;
        assert_eq!(
            (status, &stale["reason"]),
            (409, &json!("changed")),
            "{stale}"
        );
        let error = stale["error"].as_str().unwrap_or_default();
        assert!(
            error.starts_with(crate::approval_bound::CHANGED_SINCE) && error.contains(&now),
            "{error}"
        );
        let (status, unnamed) = ask(None).await;
        assert_eq!(
            (status, &unnamed["reason"]),
            (409, &json!("changed")),
            "{unnamed}"
        );
        assert!(
            pauses.take_merge_retry("ship").is_none(),
            "nothing was asked"
        );
        let refused = merge_pull_in_running_ui(&profile, url, None)
            .await
            .unwrap_err();
        assert!(refused.to_string().contains(&now), "{refused}");

        let (status, answer) = ask(Some(&now.to_uppercase())).await;
        assert_eq!(status, 200, "{answer}");
        assert_eq!(pauses.take_merge_retry("ship"), Some(Some(now.clone())));
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Someone signed in with another GitHub account the owner allowed in the web UI can't
    /// merge a `.proofkin/` change as owner (#3040), nor can anyone signed in to a profile that
    /// doesn't know its own account.
    #[tokio::test]
    async fn owner_merge_refuses_peer_request() {
        let peer = owner_asker(false, Some("mallory"), Some("octo"));
        assert_eq!(peer, OwnerAsker::Peer("mallory".into()));
        assert_eq!(
            owner_asker(false, Some("octo"), None),
            OwnerAsker::Peer("octo".into()),
            "not the owner when the profile doesn't know its account"
        );
        refused_as_owner(peer, "mallory isn't its owner").await;
    }

    /// The agent's link, or a session it made, at an allowed host doesn't say who opened it,
    /// so it can't merge a `.proofkin/` change as owner (#3040).
    #[tokio::test]
    async fn owner_merge_refuses_link_session() {
        let link = owner_asker(false, None, Some("octo"));
        assert_eq!(link, OwnerAsker::LinkSession);
        refused_as_owner(link, "a link's session doesn't say who opened it").await;
    }

    /// The owner's stand-in, which answers some questions for them, never merges a
    /// `.proofkin/` change as owner (#3040).
    #[tokio::test]
    async fn owner_merge_refuses_stand_in() {
        refused_as_owner(OwnerAsker::StandIn, "the stand-in can't make this decision").await;
    }

    /// `POST /api/pr/approvals` and `proofkin pr approvals` say what a running pull request
    /// step still needs approved, and by whom, as its card does (#1126): a 409 before the
    /// step has read its approvals; notes between its polls keep what it last read.
    #[tokio::test]
    async fn the_approvals_a_pull_request_needs_are_shown_by_number_or_url() {
        use crate::agent::AgentConfig;
        use crate::pulls::approvals::{Approvals, PathApproval};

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
        let plan = Plan::parse("ship @worker Ship it").unwrap();
        s.plans.lock().unwrap().insert(
            5,
            PlanControl {
                pauses: crate::plan::RunPauses::new(Default::default()),
                moves: crate::plan::RunMoves::new(Default::default()),
                plan: Arc::new(plan.clone()),
                steps: HashMap::from([("ship".to_owned(), 77)]),
                run: "run-5".to_owned(),
                resumes: None,
                title: "Ship it".to_owned(),
                repo: None,
                changed: Default::default(),
                written: Arc::new(plan),
                waits_for: Vec::new(),
                wait_repo: None,
                order: Default::default(),
            },
        );
        let url = "https://github.com/acme/app/pull/1126";
        let mut card = task(77, "running", Some(5));
        card.step = Some("ship".to_owned());
        card.pull_request = true;
        card.pull = Some(crate::pulls::retry::PullRef {
            number: 1126,
            url: url.to_owned(),
        });
        s.tasks.lock().unwrap().push(card);
        let ask = |pr: &str| {
            let s = s.clone();
            let pr = pr.to_owned();
            async move {
                match pull_request_approvals(State(s), Ok(Json(HoldPullRequest { pr }))).await {
                    Ok(Json(answer)) => (200, answer),
                    Err((status, Json(error))) => (status.as_u16(), error),
                }
            }
        };

        let (status, answer) = ask("1126").await;
        assert_eq!(status, 409, "{answer}");
        assert_eq!(
            answer["error"],
            "pull request 1126: its step hasn't read its approvals yet"
        );
        assert_eq!(ask("1127").await.0, 404);
        assert_eq!(ask("nope").await.0, 400);

        let approvals = Approvals {
            required: 2,
            approved: vec!["carol".to_owned()],
            decision: Some("REVIEW_REQUIRED".to_owned()),
            paths: vec![
                PathApproval {
                    pattern: "src/".to_owned(),
                    owners: vec!["alice".to_owned(), "bob".to_owned()],
                    approved_by: None,
                    asked_ms: None,
                },
                PathApproval {
                    pattern: "docs/".to_owned(),
                    owners: vec!["carol".to_owned()],
                    approved_by: Some("carol".to_owned()),
                    asked_ms: None,
                },
            ],
            ..Approvals::default()
        };
        let running = |progress: crate::protocol::Progress| StepState::Running {
            peer: "worker".to_owned(),
            progress: Some(progress),
        };
        let read = crate::protocol::Progress {
            approvals: Some(Box::new(approvals.clone())),
            ..crate::protocol::Progress::default()
        };
        let note = crate::protocol::Progress {
            text: "waiting for GitHub to confirm the pull request is ready".to_owned(),
            ..crate::protocol::Progress::default()
        };
        for state in [running(read), running(note)] {
            for t in s.tasks.lock().unwrap().iter_mut().filter(|t| t.id == 77) {
                apply_state(&s, t, &state);
            }
        }
        let line = "Pull request #1126: Approvals: 1 of 2 · src/: needs @alice or @bob · \
                    docs/: ✓ @carol";
        let (status, answer) = ask(url).await;
        assert_eq!(status, 200, "{answer}");
        assert_eq!(answer["message"], line);
        assert_eq!(
            answer["approvals"]["paths"][0]["owners"],
            json!(["alice", "bob"])
        );
        // `proofkin pr approvals` asks the running web UI the same.
        let said = approvals_in_running_ui(&profile, "#1126").await.unwrap();
        assert_eq!(said.as_deref(), Some(line));
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }
}
