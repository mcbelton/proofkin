use super::*;

/// A task as `tasks.json` keeps it (its preview isn't kept: it lives in memory).
#[derive(Serialize, Deserialize)]
struct StoredTask {
    id: u64,
    provider: Provider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    usage: Option<Usage>,
    prompt: String,
    target: String,
    status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output: Option<String>,
    started_ms: u128,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    finished_ms: Option<u128>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plan: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    step: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    after: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    approval: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    team_step: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    availability: Option<AvailabilityStep>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pull_request: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pull: Option<crate::pulls::retry::PullRef>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    workiq: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workiq_ask: Option<chat::WorkIqAnswer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    evidence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    via: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    team: Option<TeamView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    for_peer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    issue: Option<crate::tracker::IssueRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plan_issue: Option<crate::tracker::IssueRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    squad: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resumes: Option<String>,
    #[serde(default, skip_serializing_if = "StepShape::is_empty")]
    shape: StepShape,
    #[serde(default, skip_serializing_if = "StepCard::is_empty")]
    card: StepCard,
    #[serde(default, skip_serializing_if = "PlanRunView::is_empty")]
    plan_run: PlanRunView,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    images: Vec<crate::images::ShownImage>,
}

#[derive(Default, Serialize, Deserialize)]
struct TaskFile {
    #[serde(default)]
    tasks: Vec<StoredTask>,
    /// The next task and plan ID, so none is used again once its tasks are cleared.
    #[serde(default)]
    next_id: u64,
}

impl From<&TaskView> for StoredTask {
    fn from(t: &TaskView) -> Self {
        Self {
            id: t.id,
            provider: t.provider,
            model: t.model.clone(),
            usage: t.usage.clone(),
            prompt: t.prompt.clone(),
            target: t.target.clone(),
            status: t.status.to_owned(),
            output: t.output.as_deref().map(|out| match out.char_indices().nth(KEPT_OUTPUT) {
                None => out.to_owned(),
                Some((at, _)) => format!(
                    "{}\n\n… (cut: only the first {KEPT_OUTPUT} characters are kept after a restart)",
                    &out[..at]
                ),
            }),
            started_ms: t.started_ms,
            finished_ms: t.finished_ms,
            plan: t.plan,
            step: t.step.clone(),
            after: t.after.clone(),
            approval: t.approval,
            team_step: t.team_step,
            availability: t.availability,
            pull_request: t.pull_request,
            pull: t.pull.clone(),
            workiq: t.workiq,
            workiq_ask: t.workiq_ask.clone(),
            evidence: t.evidence.filter(|_| t.redo.is_none()).map(str::to_owned),
            via: t.via.map(str::to_owned),
            run: t.run.clone(),
            team: t.team.clone(),
            for_peer: t.for_peer.clone(),
            issue: t.issue.clone(),
            plan_issue: t.plan_issue.clone(),
            squad: t.squad.clone(),
            note: t.note.clone(),
            resumes: t.resumes.clone(),
            shape: t.shape.clone(),
            card: t.card.clone(),
            plan_run: t.plan_run.clone(),
            images: t.images.clone(),
        }
    }
}

impl StoredTask {
    /// The task as the page shows it. One that was running or waiting when the agent
    /// stopped is cancelled: its work stopped with the agent.
    fn into_view(self) -> TaskView {
        fn known(value: Option<&str>, all: &[&'static str]) -> Option<&'static str> {
            value.and_then(|v| all.iter().copied().find(|known| *known == v))
        }
        let finished = known(
            Some(self.status.as_str()),
            &["done", "failed", "cancelled", "skipped"],
        );
        // What it waited for when its work stopped with the agent ends now.
        let mut card = self.card;
        if finished.is_none() {
            card.stopped(now_ms());
        }
        TaskView {
            id: self.id,
            provider: self.provider,
            model: self.model,
            usage: self.usage,
            prompt: self.prompt,
            target: self.target,
            status: finished.unwrap_or("cancelled"),
            output: if finished.is_some() {
                self.output
            } else {
                Some(STOPPED.to_owned())
            },
            started_ms: self.started_ms,
            finished_ms: self.finished_ms,
            plan: self.plan,
            step: self.step,
            after: self.after,
            approval: self.approval,
            owner_approval: false,
            team_step: self.team_step,
            availability: self.availability,
            pull_request: self.pull_request,
            pull: self.pull,
            workiq: self.workiq,
            workiq_ask: self.workiq_ask,
            evidence: known(self.evidence.as_deref(), &["verified", "unverified"]),
            preview: None,
            preview_label: None,
            via: known(self.via.as_deref(), &["MCP", "A2A", develop::VIA]),
            run: self.run,
            progress: None,
            waiting_since_ms: None,
            last_round: None,
            redo: None,
            approval_wait: None,
            team: self.team,
            for_peer: self.for_peer,
            issue: self.issue,
            plan_issue: self.plan_issue,
            squad: self.squad,
            note: self.note,
            resumes: self.resumes,
            shape: self.shape,
            paused: StepPauses::default(),
            card,
            plan_run: self.plan_run,
            images: self.images,
        }
    }
}

/// The tasks kept from before the agent last stopped (none if there are none or the
/// file can't be read), how many of them it stopped, and the next ID it kept.
pub(super) fn load_tasks(path: &std::path::Path) -> (Vec<TaskView>, usize, u64) {
    let file = match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<TaskFile>(&bytes)
            .with_context(|| format!("parsing {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(TaskFile::default()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    };
    match file {
        Ok(file) => {
            let stopped = file
                .tasks
                .iter()
                .filter(|t| matches!(t.status.as_str(), "running" | "waiting"))
                .count();
            let tasks = file.tasks.into_iter().map(StoredTask::into_view).collect();
            (tasks, stopped, file.next_id)
        }
        Err(e) => {
            eprintln!("the tasks from before are not shown: {e:#}");
            (Vec::new(), 0, 0)
        }
    }
}

/// The first task and plan ID the web UI of `profile` gives: after every one it gave before,
/// as `tasks` (the kept tasks) and `kept` (the next ID kept with them) say, and the plan runs
/// in progress and saved, so no plan ID is used again, even after its tasks were cleared.
pub(super) fn first_task_id(profile: &Profile, tasks: &[TaskView], kept: u64) -> u64 {
    let in_progress = std::fs::read_dir(profile.runs_in_progress_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let kept: PlanProgress =
                serde_json::from_slice(&std::fs::read(entry.path()).ok()?).ok()?;
            kept.steps.values().copied().chain([kept.plan]).max()
        })
        .max();
    tasks
        .iter()
        .flat_map(|t| [Some(t.id), t.plan])
        .chain([
            in_progress,
            RunRecord::highest_plan(&profile.runs_dir()),
            kept.checked_sub(1),
        ])
        .flatten()
        .max()
        .unwrap_or(0)
        + 1
}

/// Saves the latest tasks whenever they change (at most once a second), so the list
/// is still there after the agent restarts.
pub(super) fn keep_tasks(shared: &AppState) {
    let s = shared.clone();
    let path = s.info.profile.tasks_path();
    tokio::spawn(async move {
        loop {
            s.unsaved.notified().await;
            let file = {
                let mut kept = s.tasks.lock().unwrap().clone();
                prune_tasks(&mut kept, KEPT_TASKS);
                TaskFile {
                    tasks: kept.iter().map(StoredTask::from).collect(),
                    next_id: s.next_task_id.load(Ordering::Relaxed),
                }
            };
            let path = path.clone();
            let saved = tokio::task::spawn_blocking(move || {
                crate::store::write_atomic(&path, &serde_json::to_vec(&file)?)
            })
            .await;
            if let Ok(Err(e)) = saved {
                eprintln!("could not keep the tasks for after a restart: {e:#}");
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::super::plan_start::step_target;
    use super::*;

    #[test]
    fn a_plan_steps_card_carries_what_its_graph_node_shows_and_keeps_it_saved() {
        let plan = Plan::parse(
            "model: gpt-5.1\n\
             impl @worker:app verify=test,lint Fix it\n\
             review after impl #qa:app apply=impl model=claude-sonnet-5.5 Check it\n\
             ok after review approve @me Sign it off",
        )
        .unwrap();
        let cards: Vec<TaskView> = plan
            .steps
            .iter()
            .map(|step| {
                let mut card = step_view(1, 1, step, None);
                card.shape = StepShape::of(step, plan.model.as_deref());
                card.status = "done";
                card
            })
            .collect();
        for card in &cards {
            let saved = serde_json::to_value(StoredTask::from(card)).unwrap();
            let restored = serde_json::from_value::<StoredTask>(saved)
                .unwrap()
                .into_view();
            assert_eq!(restored.shape, card.shape);
        }
        let views: Vec<Value> = cards
            .iter()
            .map(|c| serde_json::to_value(c).unwrap())
            .collect();
        assert_eq!(
            views[0]["shape"],
            json!({ "checks": ["test", "lint"], "model": "gpt-5.1" })
        );
        assert_eq!(
            views[1]["shape"],
            json!({ "apply": "impl", "model": "claude-sonnet-5.5" })
        );
        // A sign-off runs no model: its card has nothing more for the graph.
        assert!(views[2].get("shape").is_none(), "{}", views[2]);
    }

    #[test]
    fn availability_step_cards_keep_the_controlled_peer_as_the_target() {
        let plan = Plan::parse("night offline @belton-devbox now").unwrap();
        let mut card = step_view(1, 1, &plan.steps[0], None);
        card.target = step_target(&card, "you");
        card.status = "done";
        let saved = serde_json::to_value(StoredTask::from(&card)).unwrap();
        let restored = serde_json::from_value::<StoredTask>(saved)
            .unwrap()
            .into_view();
        for card in [card, restored] {
            let view = serde_json::to_value(card).unwrap();
            assert_eq!(view["target"], "belton-devbox");
            assert_eq!(
                view["availability"],
                json!({ "state": "offline", "now": true })
            );
        }
    }

    /// What the plan view shows of a plan step and of its plan is kept after a restart
    /// (#1399), what the plan is about too (#1499): what the step waited for when its work
    /// stopped with the agent ends then.
    #[test]
    fn a_plan_steps_card_and_its_plans_run_are_kept_after_a_restart() {
        use crate::protocol::{Phase, Progress};
        let plan =
            Plan::parse("wait: #1393\nbuild #qa:app verify=test attempts=2 Build it").unwrap();
        let mut task = step_view(1, 1, &plan.steps[0], None);
        task.plan_run = PlanRunView::of(&plan, 1_000);
        let queued = StepState::Running {
            peer: "w1".into(),
            progress: Some(Progress::new(Phase::Queued, "waiting for a free slot")),
        };
        plan_view::show_state(&mut task, &queued, 2_000, |_| None);
        task.status = "running";
        let saved = serde_json::to_value(StoredTask::from(&task)).unwrap();
        let restored = serde_json::from_value::<StoredTask>(saved)
            .unwrap()
            .into_view();
        assert_eq!(restored.plan_run, task.plan_run);
        assert_eq!(restored.plan_run.title, "Build it");
        assert_eq!(restored.plan_run.waits.len(), 1);
        let [wait] = &restored.card.waits[..] else {
            panic!("one wait: {:?}", restored.card.waits);
        };
        assert_eq!((wait.kind.as_str(), wait.since_ms), ("slot", 2_000));
        assert!(
            wait.until_ms.is_some_and(|until| until > 2_000),
            "it ends with the agent: {wait:?}"
        );
        let mut kept = task.card.clone();
        kept.waits[0].until_ms = wait.until_ms;
        assert_eq!(restored.card, kept);
        assert_eq!(
            (kept.who.as_str(), kept.peer.as_deref(), kept.started_ms),
            ("#qa:app", Some("w1"), Some(2_000))
        );
    }
}
