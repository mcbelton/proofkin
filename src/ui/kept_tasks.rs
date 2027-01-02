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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
    status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output: Option<String>,
    started_ms: u128,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    finished_ms: Option<u128>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stopped_ms: Option<u128>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    carried_from: Option<crate::resume::CarriedFrom>,
    #[serde(default, skip_serializing_if = "StepShape::is_empty")]
    shape: StepShape,
    #[serde(default, skip_serializing_if = "StepCard::is_empty")]
    card: StepCard,
    #[serde(default, skip_serializing_if = "PlanRunView::is_empty")]
    plan_run: PlanRunView,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    images: Vec<crate::images::ShownImage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<crate::attachments::Told>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chat: Option<chat::ChatAsk>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asked_again: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restart: Option<crate::plan::StepRestart>,
    /// How a finished task ended, in the closed set of statuses (#2620): it tells Timed out
    /// and Lost contact apart from Failed. None in files saved before it was kept, and a
    /// status this release doesn't know reads as its `status` says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state: Option<String>,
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
            folder: t.folder.clone(),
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
            stopped_ms: t.stopped_ms,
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
            carried_from: t.carried_from.clone(),
            shape: t.shape.clone(),
            card: t.card.clone(),
            plan_run: t.plan_run.clone(),
            images: t.images.clone(),
            attachments: t.attachments.clone(),
            chat: t.chat.clone(),
            asked_again: t.asked_again,
            restart: t.restart.clone(),
            state: t.finished().then(|| t.state().key().to_owned()),
        }
    }
}

impl StoredTask {
    /// The task as the page shows it. One that was running or waiting when the agent
    /// stopped is cancelled: its work stopped with the agent.
    fn into_view(self, now: u128) -> TaskView {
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
            card.stopped(now);
        }
        TaskView {
            id: self.id,
            provider: self.provider,
            model: self.model,
            usage: self.usage,
            prompt: self.prompt,
            target: self.target,
            folder: self.folder,
            status: finished.unwrap_or("cancelled"),
            output: if finished.is_some() {
                self.output
            } else {
                Some(STOPPED.to_owned())
            },
            started_ms: self.started_ms,
            finished_ms: self.finished_ms,
            stopped_ms: if finished.is_some() {
                self.stopped_ms
            } else {
                Some(now)
            },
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
            via: known(
                self.via.as_deref(),
                &[
                    "MCP",
                    "A2A",
                    develop::VIA,
                    inbox::VIA,
                    plan_runs::SCHEDULE_VIA,
                ],
            ),
            run: self.run,
            progress: None,
            waiting_since_ms: None,
            last_round: None,
            rerun: None,
            redo: None,
            approval_wait: None,
            team: self.team,
            for_peer: self.for_peer,
            issue: self.issue,
            plan_issue: self.plan_issue,
            squad: self.squad,
            note: self.note,
            resumes: self.resumes,
            carried_from: self.carried_from,
            shape: self.shape,
            paused: StepPauses::default(),
            card,
            // A run that goes on after the restart works them out again.
            plan_run: PlanRunView {
                actions: Vec::new(),
                ..self.plan_run
            },
            images: self.images,
            attachments: self.attachments,
            chat: self.chat,
            asked_again: self.asked_again,
            restart: self.restart,
            retry: None,
            outcome: self.state.as_deref().and_then(Status::from_key),
            cancelling: false,
        }
    }
}

/// The kept tasks the agent stopped in the middle, by kind: their note in the feed says how
/// each goes on (see [`stopped_note`]).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Stopped {
    /// Questions sent through Chat: **Ask again** on their card.
    pub(super) questions: usize,
    /// Protected questions must be asked from Chat with their quote's source.
    quoted: usize,
    /// Plan steps: their plan goes on, or resumes with **Resume…**.
    pub(super) steps: usize,
    /// Other tasks.
    pub(super) others: usize,
}

/// What the feed says of the tasks a restart cancelled, by kind; None when there are none.
impl Stopped {
    pub(super) fn note(self) -> Option<String> {
        let Self {
            questions,
            quoted,
            steps,
            others,
        } = self;
        let all = questions + quoted + steps + others;
        let (were, they, them) = if all == 1 {
            ("task was", "it", "it")
        } else {
            ("tasks were", "they", "them")
        };
        let one =
            |n: usize, single: &'static str, many: &'static str| if n == 1 { single } else { many };
        let mut ways = Vec::new();
        if questions > 0 {
            ways.push(format!(
                "ask {} again with Ask again on {} in Tasks",
                one(questions, "the chat question", "the chat questions"),
                one(questions, "its card", "their cards"),
            ));
        }
        if quoted > 0 {
            ways.push("quote the answer again in Chat for Microsoft 365 questions".to_owned());
        }
        if steps > 0 {
            ways.push(format!(
                "resume {} with Resume… on {}",
                one(steps, "the plan step's plan", "the plan steps' plans"),
                one(steps, "the plan's card", "their plans' cards"),
            ));
        }
        if others > 0 {
            ways.push(if all == others {
                format!("run {them} again")
            } else {
                format!(
                    "run {} again",
                    one(others, "the other task", "the other tasks")
                )
            });
        }
        let ways = match &ways[..] {
            [] => return None,
            [only] => only.clone(),
            [first @ .., last] => format!("{} and {last}", first.join(", ")),
        };
        Some(format!(
            "{all} {were} cancelled because the agent stopped before {they} finished; \
         if you still need {them}, {ways}"
        ))
    }
}

/// The tasks kept from before the agent last stopped (none if there are none or the
/// file can't be read), those of them it stopped, and the next ID it kept.
pub(super) fn load_tasks(
    path: &std::path::Path,
    clock: clock::Clock,
) -> (Vec<TaskView>, Stopped, u64) {
    let file = match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<TaskFile>(&bytes)
            .with_context(|| format!("parsing {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(TaskFile::default()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    };
    match file {
        Ok(file) => {
            let mut stopped = Stopped::default();
            for t in &file.tasks {
                if !matches!(t.status.as_str(), "running" | "waiting") {
                    continue;
                }
                if t.plan.is_some() {
                    stopped.steps += 1;
                } else if t.chat.as_ref().is_some_and(|q| !q.quote_labels.is_empty()) {
                    stopped.quoted += 1;
                } else if t.chat.is_some() {
                    stopped.questions += 1;
                } else {
                    stopped.others += 1;
                }
            }
            let now = clock.ms();
            let tasks = file.tasks.into_iter().map(|t| t.into_view(now)).collect();
            (tasks, stopped, file.next_id)
        }
        Err(e) => {
            eprintln!("the tasks from before are not shown: {e:#}");
            (Vec::new(), Stopped::default(), 0)
        }
    }
}

/// Before #4010, a resume seeded Done with a peer but no dispatch time. Steps that
/// actually ran in the resume have a card start; `resumes` alone isn't enough.
pub(super) fn legacy_carry(task: &TaskView) -> bool {
    task.status == "done"
        && task.resumes.is_some()
        && task.carried_from.is_none()
        && task.card.peer.is_some()
        && task.card.started_ms.is_none()
}

/// Kept tasks are in creation order. Follow old copies back to the original step,
/// without inventing times from the copies' creation dates.
pub(super) fn restore_origins(tasks: &mut [TaskView], runs: &[crate::runs::RunSummary]) {
    use crate::resume::CarriedFrom;

    let mut origins: HashMap<(&str, &str), Option<CarriedFrom>> = HashMap::new();
    for task in tasks {
        let (Some(plan), Some(step)) = (task.plan, task.step.as_deref()) else {
            continue;
        };
        if legacy_carry(task)
            && let Some(run) = task.resumes.as_deref()
        {
            task.carried_from = match origins.get(&(run, step)) {
                Some(origin) => origin.clone(),
                None => runs.iter().find(|r| r.id == run).and_then(|r| {
                    Some(CarriedFrom {
                        plan: r.plan?,
                        run: run.to_owned(),
                        task: None,
                    })
                }),
            };
        }
        if let Some(run) = task.run.as_deref() {
            let origin = (task.status == "done").then(|| {
                task.carried_from.clone().unwrap_or_else(|| CarriedFrom {
                    plan,
                    run: run.to_owned(),
                    task: Some(task.id),
                })
            });
            origins.insert((run, step), origin);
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

    /// Issue #2620: a finished task keeps how it ended across a restart, Lost contact apart
    /// from Failed; one saved before that was kept still loads, a timeout's failure reading as
    /// Timed out by its words, and a status this release doesn't know reads as its `status`.
    #[test]
    fn a_tasks_state_is_kept_across_a_restart_and_older_files_still_read() {
        let restored = |task: &TaskView, state: Option<&str>| {
            let mut saved = serde_json::to_value(StoredTask::from(task)).unwrap();
            match state {
                Some(state) => saved["state"] = json!(state),
                None => {
                    saved.as_object_mut().unwrap().remove("state");
                }
            }
            let view = serde_json::from_value::<StoredTask>(saved)
                .unwrap()
                .into_view(now_ms());
            serde_json::to_value(&view).unwrap()["state"].clone()
        };
        let mut gone = super::super::tasks::standalone_task(
            7,
            Provider::Copilot,
            "Build it".into(),
            "w1".into(),
            None,
            now_ms(),
        );
        gone.status = "failed";
        gone.output = Some("w1 is not connected".into());
        gone.outcome = Some(Status::LostContact);
        assert_eq!(
            serde_json::to_value(StoredTask::from(&gone)).unwrap()["state"],
            "lost_contact"
        );
        assert_eq!(restored(&gone, Some("lost_contact")), "lost_contact");
        assert_eq!(restored(&gone, None), "failed", "saved before it was kept");
        assert_eq!(restored(&gone, Some("blocked")), "failed", "a newer status");

        let mut timed_out = gone.clone();
        timed_out.outcome = None;
        timed_out.output = Some("cancelled: it took longer than its timeout=10m".into());
        assert_eq!(restored(&timed_out, None), "timed_out");

        let mut skipped = gone.clone();
        skipped.status = "skipped";
        assert_eq!(restored(&skipped, Some("lost_contact")), "skipped");
    }

    /// A chat question the agent stopped in the middle comes back cancelled with what it
    /// asked, so Tasks still offers Ask again after a restart, and the links between a
    /// question and the one that asked it again are kept (#1808).
    #[test]
    fn a_chat_questions_choices_and_links_are_kept_after_a_restart() {
        let asked = chat::ChatAsk {
            target: "local".into(),
            provider: Some(Provider::Copilot),
            model: Some("echo-other".into()),
            effort: Some("high".into()),
            repeats: Some(3),
            quote_labels: Vec::new(),
            context_labels: Vec::new(),
        };
        let mut task = super::super::tasks::standalone_task(
            7,
            Provider::Copilot,
            "When does Osprey launch?".into(),
            "this agent".into(),
            None,
            now_ms(),
        );
        task.chat = Some(asked.clone());
        task.asked_again = Some(9);
        let file = TaskFile {
            tasks: vec![StoredTask::from(&task)],
            next_id: 10,
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.json");
        std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
        let (tasks, stopped, _) = load_tasks(&path, clock::Clock::default());
        assert_eq!(
            stopped,
            Stopped {
                questions: 1,
                ..Stopped::default()
            }
        );
        let [restored] = &tasks[..] else {
            panic!("one task: {}", tasks.len());
        };
        assert_eq!(restored.status, "cancelled");
        assert_eq!(restored.chat.as_ref(), Some(&asked));
        assert_eq!(restored.asked_again, Some(9));

        task.chat.as_mut().unwrap().quote_labels = vec!["Confidential".into()];
        let quoted = TaskFile {
            tasks: vec![StoredTask::from(&task)],
            next_id: 10,
        };
        std::fs::write(&path, serde_json::to_vec(&quoted).unwrap()).unwrap();
        let (tasks, stopped, _) = load_tasks(&path, clock::Clock::default());
        assert_eq!(
            tasks[0].chat.as_ref().unwrap().quote_labels,
            ["Confidential"]
        );
        let note = stopped.note().unwrap();
        assert!(note.contains("quote the answer again in Chat"));
        assert!(!note.contains("Ask again"));
    }

    /// Work the agent stopped in the middle ended when it was restored, not when it started, so
    /// Tasks groups it by that day (#4602): kept over later restarts, apart from `finished_ms`,
    /// which would make its card say how long it took. A task that ended itself has none.
    #[test]
    fn work_a_restart_cut_off_keeps_when_it_was_restored_as_its_end() {
        let restart = |task: &TaskView, now| {
            let saved = serde_json::to_value(StoredTask::from(task)).unwrap();
            serde_json::from_value::<StoredTask>(saved)
                .unwrap()
                .into_view(now)
        };
        for status in ["running", "waiting"] {
            let task = super::super::tests::task(7, status, None);
            let once = restart(&task, 5_000);
            let again = restart(&once, 9_000);
            for restored in [once, again] {
                let view = serde_json::to_value(&restored).unwrap();
                assert_eq!(view["status"], "cancelled", "{status}");
                assert_eq!(view["stopped_ms"], 5_000, "{status}");
                assert!(view["finished_ms"].is_null(), "{status}: {view}");
            }
        }
        let mut done = super::super::tests::task(8, "done", None);
        done.finished_ms = Some(3_000);
        let restored = restart(&done, 5_000);
        assert_eq!(
            (restored.finished_ms, restored.stopped_ms),
            (Some(3_000), None)
        );
    }

    /// The feed's note on the tasks a restart cancelled says where each goes on: a chat
    /// question with Ask again in Tasks, a plan step with its plan's Resume… (#1808).
    #[test]
    fn the_note_on_cancelled_tasks_says_where_each_kind_goes_on() {
        let note = |questions, steps, others| {
            Stopped {
                questions,
                quoted: 0,
                steps,
                others,
            }
            .note()
        };
        assert_eq!(note(0, 0, 0), None);
        let start = "1 task was cancelled because the agent stopped before it finished; \
                     if you still need it, ";
        assert_eq!(
            note(1, 0, 0).unwrap(),
            format!("{start}ask the chat question again with Ask again on its card in Tasks")
        );
        assert_eq!(
            note(0, 1, 0).unwrap(),
            format!("{start}resume the plan step's plan with Resume… on the plan's card")
        );
        assert_eq!(note(0, 0, 1).unwrap(), format!("{start}run it again"));
        assert_eq!(
            note(2, 1, 1).unwrap(),
            "4 tasks were cancelled because the agent stopped before they finished; if you \
             still need them, ask the chat questions again with Ask again on their cards in \
             Tasks, resume the plan step's plan with Resume… on the plan's card and run the \
             other task again"
        );
    }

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
                .into_view(now_ms());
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

    /// Issue #2309: a fan-in step's card gives the plan's graph every step whose work it
    /// applies, in order, as a list (one step's stays its name, above), and keeps them saved.
    #[test]
    fn a_fan_in_steps_card_carries_every_step_it_applies_and_keeps_them_saved() {
        let plan = Plan::parse(
            "core @worker:app Write it\n\
             docs @worker:app Document it\n\
             join after core,docs @worker:app apply=docs,core Join them",
        )
        .unwrap();
        let step = &plan.steps[2];
        let mut card = step_view(1, 1, step, None);
        card.shape = StepShape::of(step, None);
        card.status = "done";
        let view = serde_json::to_value(&card).unwrap();
        assert_eq!(view["shape"], json!({ "apply": ["docs", "core"] }));
        let saved = serde_json::to_value(StoredTask::from(&card)).unwrap();
        let restored = serde_json::from_value::<StoredTask>(saved)
            .unwrap()
            .into_view(now_ms());
        assert_eq!(restored.shape.apply, ["docs", "core"]);
    }

    /// Issue #2534: a step that starts from an earlier run's work, typed as base= or written
    /// by Build on it…, names that work on its card, so Tasks links the run's card and its
    /// plan's, and keeps it saved.
    #[test]
    fn a_step_built_on_a_runs_work_names_that_work_on_its_card_and_keeps_it_saved() {
        let typed = "next @worker:app base=20261213-183012-106f3:docs Fix the review";
        // As planFromWork (ui/app/40-schedules.js) writes it.
        let build_on_it = "next @worker:app base=run-7:impl What to do";
        for (text, base) in [
            (typed, "20261213-183012-106f3:docs"),
            (build_on_it, "run-7:impl"),
        ] {
            let plan = Plan::parse(text).unwrap();
            let mut card = step_view(1, 1, &plan.steps[0], None);
            card.shape = StepShape::of(&plan.steps[0], None);
            card.status = "running";
            let view = serde_json::to_value(&card).unwrap();
            assert_eq!(view["shape"]["base"], base, "{text}");
            let saved = serde_json::to_value(StoredTask::from(&card)).unwrap();
            let restored = serde_json::from_value::<StoredTask>(saved)
                .unwrap()
                .into_view(now_ms());
            assert_eq!(restored.shape.base.as_deref(), Some(base), "{text}");
        }
    }

    /// A review told to change nothing that applies a step's work says so in its card's shape,
    /// which Tasks reads to offer Fix with these findings (#2531), and keeps it saved.
    #[test]
    fn a_review_that_changes_nothing_says_so_on_its_card_and_keeps_it_saved() {
        let plan = Plan::parse(
            "impl @worker:app Make it\n\
             review after impl @worker:app apply=impl verify=clippy Change nothing.\n\
             fix after impl @worker:app apply=impl verify=clippy Fix what you find.",
        )
        .unwrap();
        for (step, says) in [(0, false), (1, true), (2, false)] {
            let mut card = step_view(1, 1, &plan.steps[step], None);
            card.shape = StepShape::of(&plan.steps[step], None);
            card.status = "failed";
            let view = serde_json::to_value(&card).unwrap();
            assert_eq!(
                view["shape"].get("changes_nothing").is_some(),
                says,
                "{step}"
            );
            let saved = serde_json::to_value(StoredTask::from(&card)).unwrap();
            let restored = serde_json::from_value::<StoredTask>(saved)
                .unwrap()
                .into_view(now_ms());
            assert_eq!(restored.shape.changes_nothing, says, "{step}");
        }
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
            .into_view(now_ms());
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
            .into_view(now_ms());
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

    /// Tasks' kind filter tells plans the Inbox or a schedule started from the rest (#2498):
    /// their steps keep who started them after a restart, as a lead's do; a `via` this agent
    /// never sets is dropped.
    #[test]
    fn a_plan_step_keeps_whether_the_inbox_or_a_schedule_started_it_after_a_restart() {
        let plan = Plan::parse("build #qa:app Build it").unwrap();
        let restored = |via: &str| {
            let mut task = step_view(1, 1, &plan.steps[0], None);
            task.status = "done";
            let mut saved = serde_json::to_value(StoredTask::from(&task)).unwrap();
            saved["via"] = json!(via);
            serde_json::from_value::<StoredTask>(saved)
                .unwrap()
                .into_view(now_ms())
                .via
        };
        assert_eq!(restored("Inbox"), Some(inbox::VIA));
        assert_eq!(restored("Schedule"), Some(plan_runs::SCHEDULE_VIA));
        assert_eq!(restored("Develop"), Some(develop::VIA));
        assert_eq!(restored("Somewhere"), None);
    }
}
