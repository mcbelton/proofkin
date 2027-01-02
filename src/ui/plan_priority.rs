//! A plan's priority and the order its owner sets by hand (#1839), as the web UI's API changes
//! them, and where a plan's steps are in the boss's line, as their cards show it.
//!
//! `POST /api/plans/{id}/priority {priority}` changes a running or waiting plan's priority, which
//! the feed says and the audit log keeps. `POST /api/plans/{id}/order {to}` moves a plan waiting
//! to start `up`, `down` or to the `top` among the plans waiting at its priority, and `POST
//! /api/plans/{id}/steps/{step}/order {to}` a step waiting in line among those that wait for the
//! same squad or peer at its priority, or a step queued at its peer among this agent's steps
//! queued there at its priority. `GET`/`PUT /api/plans/raise-after {minutes}` is how long a
//! step waits for room before it moves up one priority. Nothing here stops a step that runs.

use super::*;
use crate::plan::{Move, Place, PlanAction, Priority, RunOrder};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PriorityBody {
    priority: Priority,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OrderBody {
    to: Move,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RaiseAfterSetting {
    minutes: u32,
}

fn conflict(what: String) -> ApiError {
    (StatusCode::CONFLICT, Json(json!({ "error": what })))
}

/// The plan running or waiting here as `id`, or a 404.
fn plan_control(shared: &Shared, id: u64) -> Result<PlanControl, ApiError> {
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

/// **Priority** on a plan's card: sets the priority of plan `id`, which runs or waits here.
pub(super) async fn change_priority_route(
    State(s): State<AppState>,
    Path(id): Path<u64>,
    body: Result<Json<PriorityBody>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(ask) = body.map_err(|error| bad_request(error.body_text()))?;
    let message = change_priority(&s, id, ask.priority, "you")?;
    Ok(Json(
        json!({ "message": message, "priority": ask.priority }),
    ))
}

/// Sets plan `plan`'s priority to `to` for `by` (#1839), said in the feed and kept in the audit
/// log: what to tell its owner, or a 404 for a plan that isn't running here and a 409 for one
/// whose priority it already is or that has no step left to wait for room (#5226). Its steps
/// that wait for room take their places in line at it; none that runs stops.
fn change_priority(shared: &Shared, plan: u64, to: Priority, by: &str) -> Result<String, ApiError> {
    let control = plan_control(shared, plan)?;
    if control.order.priority() != to {
        plan_controls::allows(shared, plan, &control, PlanAction::Priority)?;
    }
    let (was, record) = set_priority(shared, plan, to, by)?;
    shared.system("info", record.describe());
    Ok(format!(
        "Plan {plan}'s priority is now {to} (was {was}): its work that waits for room starts in \
         that order; its steps that run go on."
    ))
}

/// Sets plan `plan`'s priority to `to` for `by`, kept in the audit log, as
/// [`change_priority`] does without saying it in the feed: what it was, and the audit's
/// record. Also how an issue's relabeling changes its plan's priority (#1879).
pub(super) fn set_priority(
    shared: &Shared,
    plan: u64,
    to: Priority,
    by: &str,
) -> Result<(Priority, crate::audit::PlanPriorityRecord), ApiError> {
    let control = plan_control(shared, plan)?;
    let was = control
        .order
        .set_priority(to)
        .ok_or_else(|| conflict(format!("plan {plan}'s priority is {to} already")))?;
    shared.line.touch();
    show_priority(shared, &control.steps, to);
    let record = crate::audit::PlanPriorityRecord {
        ts_ms: 0,
        plan_priority: to,
        was,
        plan,
        run: Some(control.run.clone()),
        by: by.to_owned(),
    };
    AuditLog::new(shared.info.profile.audit_path()).record_plan_priority(record.clone());
    shared.send(json!({ "type": "audit" }));
    Ok((was, record))
}

/// Shows priority `priority` on the cards of a plan's steps (`steps`: their task ids, by step).
pub(super) fn show_priority(shared: &Shared, steps: &HashMap<String, u64>, priority: Priority) {
    for id in steps.values() {
        let unchanged = shared
            .tasks
            .lock()
            .unwrap()
            .iter()
            .find(|t| t.id == *id)
            .is_none_or(|t| t.plan_run.priority == priority);
        if !unchanged {
            shared.update_task(*id, |t| t.plan_run.priority = priority);
        }
    }
}

/// Moves plan `id`, which waits to start, among the plans waiting at its priority.
pub(super) async fn move_plan_route(
    State(s): State<AppState>,
    Path(id): Path<u64>,
    body: Result<Json<OrderBody>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(ask) = body.map_err(|error| bad_request(error.body_text()))?;
    let message = move_plan(&s, id, ask.to)?;
    Ok(Json(json!({ "message": message })))
}

/// Moves plan `plan`, which waits to start, `to` among the plans waiting to start at its
/// priority (#1839): of those that reach their start at once, the one ahead starts first. What
/// to tell its owner, or a 404 for a plan that isn't running here, and a 409 for one that has
/// started or can't move so.
fn move_plan(shared: &Shared, plan: u64, to: Move) -> Result<String, ApiError> {
    let control = plan_control(shared, plan)?;
    let place = {
        // Under the lock of the checks at plans' starts, which read the order.
        let starting = shared.starting.lock().unwrap();
        if !starting.contains(&plan) {
            return Err(conflict(format!(
                "plan {plan} has started: move its steps that wait in line instead"
            )));
        }
        let waiting: Vec<RunOrder> = shared
            .plans
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, _)| starting.contains(id))
            .map(|(_, control)| control.order.clone())
            .collect();
        crate::plan::move_waiting_plan(&control.order, &waiting, to)
            .map_err(|e| conflict(format!("plan {plan} doesn't move: {e:#}")))?
    };
    let message = format!(
        "Plan {plan} is {} of the {} plans waiting to start.",
        crate::plan::merge_queue::ordinal(place),
        control.order.priority()
    );
    shared.system("info", message.clone());
    Ok(message)
}

/// Moves step `step` of plan `id`, which waits in line or in its peer's queue, among the steps
/// waiting for the same squad or peer at its priority.
pub(super) async fn move_step_route(
    State(s): State<AppState>,
    Path((id, step)): Path<(u64, String)>,
    body: Result<Json<OrderBody>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(ask) = body.map_err(|error| bad_request(error.body_text()))?;
    let (message, place) = move_step(&s, id, &step, ask.to)?;
    Ok(Json(json!({ "message": message, "line": place })))
}

/// Moves step `step` of plan `plan` `to` among the steps waiting in line for the same squad or
/// peer at its priority (#1839), or, queued at its peer and not in line, among this agent's
/// steps queued there at its priority, which that peer is told: what to tell its owner and its
/// place then, or a 404 for a plan that isn't running here or an unknown step, and a 409 for a
/// step that doesn't wait in line or can't move so.
fn move_step(
    shared: &Shared,
    plan: u64,
    step: &str,
    to: Move,
) -> Result<(String, Place), ApiError> {
    let control = plan_control(shared, plan)?;
    if !control.steps.contains_key(step) {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("plan {plan} has no step {step}") })),
        ));
    }
    if !shared.line.waits(&control.order, step)
        && let Some(moved) = move_queued(shared, plan, &control, step, to)
    {
        return moved;
    }
    let place = shared
        .line
        .move_step(&control.order, step, to)
        .map_err(|e| conflict(format!("step {step} of plan {plan} doesn't move: {e:#}")))?;
    let message = format!(
        "Step {step} of plan {plan} is {} in line for {}.",
        crate::plan::merge_queue::ordinal(place.place),
        place.of
    );
    shared.system("info", message.clone());
    Ok((message, place))
}

/// Moves step `step` of plan `plan`, whose task waits in a peer's queue for a slot, `to` among
/// this agent's steps queued there at its priority (#1839): the peer is told their new places
/// and starts them in that order. None for a step whose task isn't queued at a peer; a 409 for
/// an older peer, which starts its queue first in, first out, or a step that can't move so.
fn move_queued(
    shared: &Shared,
    plan: u64,
    control: &PlanControl,
    step: &str,
    to: Move,
) -> Option<Result<(String, Place), ApiError>> {
    let is_step = |task: &crate::agent::QueuePlace| {
        task.origin
            .as_ref()
            .is_some_and(|o| o.plan == Some(plan) && o.step.as_deref() == Some(step))
    };
    let queue = shared
        .agent
        .peers()
        .iter()
        .filter_map(|peer| shared.agent.queue_at(&peer.id))
        .find(|queue| queue.tasks.iter().any(is_step))?;
    let refused = |why: String| conflict(format!("step {step} of plan {plan} doesn't move: {why}"));
    if !queue.ranked {
        return Some(Err(refused(format!(
            "{} runs an older release, which starts its queue first in, first out",
            queue.peer
        ))));
    }
    let queued: Vec<(RunOrder, String)> = {
        let plans = shared.plans.lock().unwrap();
        queue
            .tasks
            .iter()
            .filter_map(|task| {
                let origin = task.origin.as_ref()?;
                let order = plans.get(&origin.plan?)?.order.clone();
                Some((order, origin.step.clone()?))
            })
            .collect()
    };
    let place = match crate::plan::move_queued_step(&control.order, step, &queued, to) {
        Ok(place) => place,
        Err(e) => return Some(Err(refused(format!("{e:#}")))),
    };
    let priority = control.order.step_rank(step).priority;
    let message = format!(
        "Step {step} of plan {plan} is {} of your {priority} steps in {}'s queue, which starts \
         them in that order.",
        crate::plan::merge_queue::ordinal(place),
        queue.peer
    );
    shared.system("info", message.clone());
    let place = Place {
        place,
        of: queue.peer,
        priority,
        raised: priority > control.order.priority(),
    };
    Some(Ok((message, place)))
}

/// How many minutes a plan step waits for room before it moves up one priority.
pub(super) async fn raise_after_setting(
    State(s): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(bad_request)?;
    let minutes = profile.config.plan_raise_after().as_secs() / 60;
    Ok(Json(json!({ "minutes": minutes })))
}

pub(super) async fn change_raise_after_setting(
    State(s): State<AppState>,
    body: Result<Json<RaiseAfterSetting>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(setting) = body.map_err(|error| bad_request(error.body_text()))?;
    s.info
        .profile
        .set_plan_raise_after(setting.minutes)
        .map_err(bad_request)?;
    s.line
        .set_raise_after(Duration::from_secs(u64::from(setting.minutes) * 60));
    s.send(json!({ "type": "plan-settings" }));
    Ok(Json(json!({ "minutes": setting.minutes })))
}

/// Shows where each plan step is in the boss's line on its card as the line changes (#1839),
/// steps waiting longer than the profile says moving up one priority.
pub(super) fn watch_line(shared: &AppState) {
    if let Ok(profile) = shared.info.profile.reload() {
        shared
            .line
            .set_raise_after(profile.config.plan_raise_after());
    }
    let weak = Arc::downgrade(shared);
    let mut changes = shared.line.subscribe();
    tokio::spawn(async move {
        loop {
            {
                let Some(shared) = weak.upgrade() else {
                    return;
                };
                show_places(&shared);
            }
            if changes.changed().await.is_err() {
                return;
            }
            // A burst of changes shows once.
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
}

/// Shows each plan step's place in the boss's line on its card, where it changed; none on a
/// step that doesn't wait in line.
fn show_places(shared: &Shared) {
    let places: HashMap<(u64, String), Place> = shared
        .line
        .places(std::time::Instant::now())
        .into_iter()
        .filter_map(|(plan, step, place)| Some(((plan?, step), place)))
        .collect();
    let changed: Vec<(u64, Option<Place>)> = shared
        .tasks
        .lock()
        .unwrap()
        .iter()
        .filter_map(|t| {
            let shown = places.get(&(t.plan?, t.step.clone()?)).cloned();
            (t.card.line != shown).then_some((t.id, shown))
        })
        .collect();
    for (id, shown) in changed {
        shared.update_task(id, |t| t.card.line = shown);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::tests::task;
    use super::*;
    use crate::agent::AgentConfig;
    use crate::plan::priority::{Clock, Look};
    use crate::plan::{Order, Plan, RunMoves, RunPauses, Wait};

    /// The boss's web UI, its profile in `root`.
    pub(in crate::ui) async fn boss(root: &std::path::Path) -> (Agent, UiServer) {
        let profile = Profile::open_in(root, "boss").unwrap();
        let mut config = AgentConfig::new("boss", profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, events) = Agent::bind(config).await.unwrap();
        let info = UiInfo {
            profile,
            network: Network::Local,
            serving: false,
            access: Access::Full,
            workspace: root.to_path_buf(),
            providers: Vec::new(),
            accounts: Vec::new(),
            workers: None,
        };
        let bind = "127.0.0.1:0".parse().unwrap();
        let server = start(agent.clone(), events, info, None, bind)
            .await
            .unwrap();
        (agent, server)
    }

    /// Plan `id`, written as `text` and started at `started_ms` (Unix milliseconds), waits here
    /// to start, its steps tasks numbered from `id * 10`: its pauses, its order and the plan.
    pub(in crate::ui) fn plan_here(
        s: &Shared,
        id: u64,
        text: &str,
        started_ms: u64,
    ) -> (RunPauses, RunOrder, Plan) {
        let plan = Plan::parse(text).unwrap();
        let pauses = RunPauses::new(Default::default());
        let order = RunOrder::new(Some(id), plan.priority(), started_ms, Order::default());
        let mut steps = HashMap::new();
        for (n, step) in (0..).zip(&plan.steps) {
            steps.insert(step.id.clone(), id * 10 + n);
            let mut card = task(id * 10 + n, "waiting", Some(id));
            card.step = Some(step.id.clone());
            s.tasks.lock().unwrap().push(card);
        }
        s.plans.lock().unwrap().insert(
            id,
            PlanControl {
                pauses: pauses.clone(),
                moves: RunMoves::new(Default::default()),
                plan: Arc::new(plan.clone()),
                steps,
                run: format!("run-{id}"),
                resumes: None,
                title: crate::plan::waits::plan_title(&plan),
                repo: None,
                changed: Default::default(),
                written: Arc::new(plan.clone()),
                waits_for: Vec::new(),
                wait_repo: None,
                order: order.clone(),
            },
        );
        s.starting.lock().unwrap().insert(id);
        (pauses, order, plan)
    }

    fn waits(pauses: &RunPauses) -> Vec<Wait> {
        pauses.waits().into_iter().map(|on| on.wait).collect()
    }

    /// Waits until `done` holds, or fails the test after half a minute.
    pub(in crate::ui) async fn until(what: &str, done: impl Fn() -> bool) {
        for _ in 0..600 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never: {what}");
    }

    /// Issue #1839: in folder data, whose plan conventions say `wait: overlapping`, plans that
    /// change the same file reach their start at once. Plans 3 and 4 change src/y.rs: plan 3,
    /// which started first, starts first, though plan 4's check comes first. Plans 1 and 2
    /// change src/x.rs, and plan 2, which started after plan 1, moves to the top: it starts
    /// first, and the check at plan 1's start makes plan 1 wait for it.
    #[tokio::test]
    async fn moving_a_plan_to_the_top_changes_which_starts_first() {
        use crate::github::{Repo, RepoStore};

        let root = tempfile::tempdir().unwrap();
        let clone = root.path().join("clone");
        std::fs::create_dir_all(clone.join(".proofkin")).unwrap();
        std::fs::write(
            clone.join(".proofkin").join("plan-conventions.md"),
            "---\nwait: overlapping\n---\n",
        )
        .unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        RepoStore {
            repos: vec![Repo {
                name: "data".into(),
                slug: "acme/data".into(),
                host: "github.com".into(),
                path: clone,
                branch: "main".into(),
            }],
        }
        .save(&s.info.profile.repos_path())
        .unwrap();
        let check = |id: u64, plan: &Plan, pauses: &RunPauses| {
            let (s, plan, pauses) = (s.clone(), plan.clone(), pauses.clone());
            async move { super::super::plan_runs::check_start(&s, id, &plan, &pauses, None).await }
        };
        let started = |id: u64| !s.starting.lock().unwrap().contains(&id);
        let (one, first, plan_one) = plan_here(&s, 1, "fix @worker:data fix src/x.rs", 1_000);
        let (two, second, plan_two) = plan_here(&s, 2, "edit @worker:data edit src/x.rs", 2_000);
        let (three, _, plan_three) = plan_here(&s, 3, "fix @worker:data fix src/y.rs", 1_000);
        let (four, _, plan_four) = plan_here(&s, 4, "edit @worker:data edit src/y.rs", 2_000);

        check(4, &plan_four, &four).await;
        assert_eq!(waits(&four), [Wait::Plan(3)]);
        assert!(!started(4), "plan 4 waits for plan 3");
        check(3, &plan_three, &three).await;
        assert!(started(3) && waits(&three).is_empty());

        assert!(first.starts_before(&second));
        let body = serde_json::from_value(json!({ "to": "top" })).unwrap();
        let Json(moved) = move_plan_route(State(s.clone()), Path(2), Ok(Json(body)))
            .await
            .unwrap();
        assert_eq!(
            moved["message"],
            "Plan 2 is 1st of the normal plans waiting to start."
        );
        assert!(second.starts_before(&first));
        check(1, &plan_one, &one).await;
        assert_eq!(waits(&one), [Wait::Plan(2)]);
        assert!(!started(1), "plan 1 waits for plan 2");
        check(2, &plan_two, &two).await;
        assert!(started(2) && waits(&two).is_empty());
        assert_eq!(second.now().place, Some(1_000), "its plan keeps its place");

        let body = serde_json::from_value(json!({ "to": "up" })).unwrap();
        let Err((status, Json(error))) =
            move_plan_route(State(s.clone()), Path(2), Ok(Json(body))).await
        else {
            panic!("a plan that started doesn't move");
        };
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            error["error"],
            "plan 2 has started: move its steps that wait in line instead"
        );
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #1839: plan 5's step build runs while its step check and plan 6's step fix wait in
    /// line for #devs, check ahead. Raising plan 6 to urgent puts fix ahead, and lowering plan
    /// 5 to low keeps it so: the feed and the audit log say each change, and the steps' cards
    /// show their plan's priority and their place in line. The running step goes on: it still
    /// runs, nothing of its plan is paused, and it has no place in line to move.
    #[tokio::test]
    async fn a_running_step_is_never_stopped_by_a_change_of_priority() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server) = boss(root.path()).await;
        let s = server.shared.clone();
        let text = "build #devs Build it\ncheck #devs Check it";
        let (pauses, five, _) = plan_here(&s, 5, text, 1_000);
        let (_, six, _) = plan_here(&s, 6, "fix #devs Fix it", 2_000);
        s.starting.lock().unwrap().clear();
        s.update_task(50, |t| t.status = "running");
        let look = || Look {
            of: "#devs",
            members: BTreeSet::from(["w1".to_owned()]),
            wants: None,
        };
        let now = Clock::now();
        let mut check = s.line.join(&five, "check", now);
        let mut fix = s.line.join(&six, "fix", now.later(Duration::from_secs(1)));
        check.look(look(), now);
        fix.look(look(), now);
        let shown = |id: u64| {
            let tasks = s.tasks.lock().unwrap();
            let t = tasks.iter().find(|t| t.id == id).unwrap();
            let line = t.card.line.as_ref().map(|line| (line.place, line.priority));
            (t.status, t.plan_run.priority, line)
        };
        until("the waiting steps' cards show their places in line", || {
            shown(51).2 == Some((1, Priority::Normal)) && shown(60).2 == Some((2, Priority::Normal))
        })
        .await;
        let set = |id: u64, to: &str| {
            let s = s.clone();
            let body = serde_json::from_value(json!({ "priority": to })).unwrap();
            async move {
                match change_priority_route(State(s), Path(id), Ok(Json(body))).await {
                    Ok(Json(answer)) => (200, answer),
                    Err((status, Json(error))) => (status.as_u16(), error),
                }
            }
        };

        let (status, answer) = set(6, "urgent").await;
        assert_eq!(status, 200, "{answer}");
        assert_eq!(
            answer["message"],
            "Plan 6's priority is now urgent (was normal): its work that waits for room starts \
             in that order; its steps that run go on."
        );
        assert_eq!(set(5, "low").await.0, 200);
        let (status, error) = set(5, "low").await;
        assert_eq!(
            (status, &error["error"]),
            (409, &json!("plan 5's priority is low already"))
        );
        assert_eq!(set(7, "high").await.0, 404);
        assert!(serde_json::from_value::<PriorityBody>(json!({ "priority": "asap" })).is_err());
        until("the cards show the new order", || {
            shown(60).2 == Some((1, Priority::Urgent)) && shown(51).2 == Some((2, Priority::Low))
        })
        .await;
        assert_eq!(shown(60).1, Priority::Urgent);

        // The running step goes on, at its plan's new priority, with no place in line.
        assert_eq!(shown(50), ("running", Priority::Low, None));
        let paused = pauses.now();
        assert!(
            paused.plan.is_none() && paused.steps.is_empty(),
            "{paused:?}"
        );
        let Err((status, Json(error))) = move_step(&s, 5, "build", Move::Top) else {
            panic!("a running step doesn't move in line");
        };
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            error["error"],
            "step build of plan 5 doesn't move: it doesn't wait in line"
        );

        let feed: Vec<String> = s
            .feed
            .lock()
            .unwrap()
            .iter()
            .filter_map(|item| item["text"].as_str().map(str::to_owned))
            .collect();
        let said = "Plan 6's priority set to urgent (was normal) by you".to_owned();
        assert!(feed.contains(&said), "{feed:#?}");
        let records = AuditLog::read_records(&s.info.profile.audit_path(), 10).unwrap();
        let kept: Vec<String> = records
            .iter()
            .filter_map(|record| match record {
                crate::audit::AuditRecord::PlanPriority(change) => Some(change.describe()),
                _ => None,
            })
            .collect();
        assert_eq!(
            kept,
            [
                said,
                "Plan 5's priority set to low (was normal) by you".to_owned()
            ]
        );
        drop((check, fix));
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }
}
