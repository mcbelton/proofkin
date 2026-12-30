//! A run tracked in Azure Boards: its work item and a Task per step, made when it starts or
//! taken up when it goes on, then following its steps and its end (see [`super`]).

use super::text::{Done, Ending, Failed};
use super::*;
use crate::tracker::mapping::boards_repo;
use crate::tracker::run::{Merged, merged_pulls, pulls_with};

/// A work item the run made, its web page, and its state as the run last set or read it.
#[derive(Debug, Clone)]
struct WorkItem {
    id: u64,
    url: String,
    state: Option<String>,
}

impl WorkItem {
    fn reference(&self) -> IssueRef {
        IssueRef {
            number: self.id,
            url: self.url.clone(),
        }
    }

    fn is(&self, state: &str) -> bool {
        self.state.as_deref() == Some(state)
    }
}

/// A run tracked in Azure Boards.
struct BoardsRun {
    boards: Boards,
    plan: Plan,
    run_id: String,
    /// The agent that runs the plan.
    agent: String,
    info: PlanInfo,
    /// Whether the steps' instructions stay off Azure Boards.
    hide: bool,
    /// The states of the run's work item's type; none for a work item the plan names
    /// (`track: ado:…#N`), whose state the run never changes: it may hold other work.
    run_states: Option<States>,
    task_states: States,
    /// The run's work item.
    item: WorkItem,
    /// Each step's Task, by step.
    tasks: BTreeMap<String, WorkItem>,
    /// The work items this run, or one it resumes, made (see [`TrackedRun::made`]).
    made: Vec<IssueRef>,
    /// The Tasks it closed as done, by URL (see [`TrackedRun::done_tasks`]).
    done_tasks: Vec<String>,
    problems: Vec<String>,
    /// The steps whose Task was told who works on them, with who.
    announced: HashSet<(String, String)>,
}

impl BoardsRun {
    /// Makes the run's work item, of the link's type or the process's backlog type, then a
    /// Task for each step under it. The account must read work items to learn their types'
    /// states, and write them to make the run's: without either, it fails saying so, and
    /// nothing is made. A Task it can't make is a problem of the run's, which goes on. A plan
    /// that names a work item (`track: ado:…#N`) gets no work item of its own: its Tasks go
    /// under that one, which first says which run works on it.
    async fn begin(
        boards: Boards,
        link: &BoardsLink,
        plan: &Plan,
        run_id: &str,
        agent: &str,
        info: &PlanInfo,
    ) -> Result<Self> {
        let hide = link.hide_plan_details;
        let (item, run_states, task_states) = match plan.run_work_item() {
            Some(named) => {
                let (_, state) = boards.show(named.id).await?;
                let task_states = boards.states(TASK).await?;
                // Its comment comes before any Task: an account that can't write work items
                // there changes nothing.
                let comment = text::works_on(plan, run_id, agent, info.plan, hide);
                boards.update(named.id, None, Some(&comment)).await?;
                let item = WorkItem {
                    id: named.id,
                    url: boards.project.item_url(named.id),
                    state,
                };
                (item, None, task_states)
            }
            None => {
                let run_type = match &link.work_item_type {
                    Some(kind) => kind.clone(),
                    None => boards.backlog_type().await?,
                };
                let run_states = boards.states(&run_type).await?;
                let task_states = boards.states(TASK).await?;
                let title = match &plan.track {
                    Some(Track::New(title)) => title.clone(),
                    _ => default_title(plan, hide),
                };
                let made = boards
                    .create(
                        &run_type,
                        &clip(&title, MAX_TITLE),
                        &text::run_description(plan, run_id, agent, info.plan, hide),
                    )
                    .await?;
                let item = WorkItem {
                    id: made.id,
                    url: boards.project.item_url(made.id),
                    state: made.state,
                };
                (item, Some(run_states), task_states)
            }
        };
        let mut run = Self {
            boards,
            plan: plan.clone(),
            run_id: run_id.to_owned(),
            agent: agent.to_owned(),
            info: info.clone(),
            hide,
            run_states,
            task_states,
            item,
            tasks: BTreeMap::new(),
            made: Vec::new(),
            done_tasks: Vec::new(),
            problems: Vec::new(),
            announced: HashSet::new(),
        };
        if run.run_states.is_some() {
            run.made.push(run.item.reference());
        }
        let mut children = Vec::new();
        for step in &plan.steps {
            let description = text::task_description(step, run_id, agent, info.plan, run.hide);
            let title = clip(&step_title(step, run.hide), MAX_TITLE);
            match run.boards.create(TASK, &title, &description).await {
                Ok(task) => {
                    children.push(task.id);
                    let url = run.boards.project.item_url(task.id);
                    let task = WorkItem {
                        id: task.id,
                        url,
                        state: task.state,
                    };
                    run.made.push(task.reference());
                    run.tasks.insert(step.id.clone(), task);
                }
                Err(e) => run.problem(format!("step {} has no Task: {e:#}", step.id)),
            }
        }
        if !children.is_empty()
            && let Err(e) = run.boards.add_children(run.item.id, &children).await
        {
            run.problem(format!(
                "putting the steps' Tasks under work item {}: {e:#}",
                run.item.id
            ));
        }
        Ok(run)
    }

    /// The run of `plan` on the work item and Tasks `tracked` names, which a run made, as they
    /// are now: nothing is made again. A work item the plan names keeps its state.
    async fn taken_up(
        boards: Boards,
        link: &BoardsLink,
        plan: &Plan,
        run_id: &str,
        agent: &str,
        tracked: &TrackedRun,
        info: &PlanInfo,
    ) -> Result<Self> {
        let issue = tracked.issue.as_ref().context("the run wasn't tracked")?;
        let (run_type, state) = boards.show(issue.number).await?;
        let run_states = if names_work_item_of(plan, tracked) {
            None
        } else {
            Some(boards.states(&run_type).await?)
        };
        let task_states = boards.states(TASK).await?;
        let mut problems = tracked.problems.clone();
        let mut tasks = BTreeMap::new();
        for (step, task) in &tracked.steps {
            // A Task that can't be read now is set as its step goes on.
            let state = match boards.show(task.number).await {
                Ok((_, state)) => state,
                Err(e) => {
                    problems.push(format!("reading step {step}'s Task {}: {e:#}", task.number));
                    None
                }
            };
            let task = WorkItem {
                id: task.number,
                url: task.url.clone(),
                state,
            };
            tasks.insert(step.clone(), task);
        }
        problems.truncate(MAX_PROBLEMS);
        Ok(Self {
            boards,
            plan: plan.clone(),
            run_id: run_id.to_owned(),
            agent: agent.to_owned(),
            info: info.clone(),
            hide: link.hide_plan_details,
            run_states,
            task_states,
            item: WorkItem {
                id: issue.number,
                url: issue.url.clone(),
                state,
            },
            tasks,
            made: tracked.made.clone(),
            done_tasks: tracked.done_tasks.clone(),
            problems,
            announced: HashSet::new(),
        })
    }

    fn problem(&mut self, what: impl Into<String>) {
        if self.problems.len() < MAX_PROBLEMS {
            self.problems.push(what.into());
        }
    }

    fn tracked(&self) -> TrackedRun {
        TrackedRun {
            repo: Some(self.boards.project.to_string()),
            issue: Some(self.item.reference()),
            steps: self
                .tasks
                .iter()
                .map(|(step, task)| (step.clone(), task.reference()))
                .collect(),
            made: self.made.clone(),
            done_tasks: self.done_tasks.clone(),
            problems: self.problems.clone(),
            ..TrackedRun::default()
        }
    }

    /// Who `peer` is on the project's work items: the plan's owner (`you`, `me`) is named by
    /// the account.
    fn person(&self, peer: &str) -> String {
        if peer == "you" || peer == "me" {
            self.boards.owner()
        } else {
            peer.to_owned()
        }
    }

    /// Sets work item `item` (the run's, or step `step`'s Task) to `state`, if it has one, with
    /// `comment`; nothing when it is in that state already and there is nothing to say.
    async fn set(
        &mut self,
        step: Option<&str>,
        item: &WorkItem,
        state: Option<&str>,
        comment: &str,
    ) {
        let moves = state.filter(|state| !item.is(state));
        if moves.is_none() && comment.is_empty() {
            return;
        }
        let comment = (!comment.is_empty()).then_some(comment);
        match self.boards.update(item.id, moves, comment).await {
            Ok(()) => {
                let changed = match step {
                    Some(step) => self.tasks.get_mut(step),
                    None => Some(&mut self.item),
                };
                if let (Some(changed), Some(state)) = (changed, moves) {
                    changed.state = Some(state.to_owned());
                    self.done_tasks.retain(|url| *url != item.url);
                    if step.is_some() && state == self.task_states.completed {
                        self.done_tasks.push(item.url.clone());
                    }
                }
            }
            Err(e) => {
                let what = match step {
                    Some(step) => format!("step {step}'s Task {}", item.id),
                    None => format!("the run's work item {}", item.id),
                };
                self.problem(format!("updating {what}: {e:#}"));
            }
        }
    }

    /// Follows `step` to `state` on its Task (see the module docs of [`super`]). What it ended
    /// with stays off Azure Boards when it may hold Microsoft 365 content (`m365`), but for a
    /// sign-off's note, its approver's own words, and a pull request step's result. The run's
    /// work item goes in progress once a step runs.
    async fn step(&mut self, step: &Step, state: &StepState, m365: bool) {
        let Some(task) = self.tasks.get(&step.id).cloned() else {
            return;
        };
        let kept_by = (m365 && !step.approve && !step.pr).then(|| self.agent.clone());
        let run = run_name(self.info.plan, &self.run_id);
        let (active, closed, back) = (
            self.task_states.in_progress.clone(),
            self.task_states.completed.clone(),
            self.task_states.proposed.clone(),
        );
        // A pull request step's merged pull request closes its sources' Tasks too.
        let mut merged = None;
        let (target, comment) = match state {
            StepState::Waiting | StepState::WaitingForPeer { .. } => return,
            StepState::Running { peer, .. } => {
                let who = self.person(peer);
                let comment = if self.announced.insert((step.id.clone(), who.clone())) {
                    text::started(step, &who, &run)
                } else {
                    String::new()
                };
                // The run's own work item goes in progress: one the plan names keeps its state.
                let started = self.run_states.as_ref().map(|s| s.in_progress.clone());
                if let Some(state) = started.filter(|state| !self.item.is(state)) {
                    let item = self.item.clone();
                    self.set(None, &item, Some(&state), "").await;
                }
                (active, comment)
            }
            StepState::Done {
                peer,
                output,
                evidence,
                verified,
                model,
                note,
                ..
            } => {
                let pull = step.pr.then(|| pull_result(output)).flatten();
                let waits = match &pull {
                    Some((_, _, merged)) => !merged,
                    None => {
                        !step.approve
                            && evidence
                                .as_ref()
                                .and_then(|e| e.git.as_ref())
                                .is_some_and(|git| git.commit.is_some())
                    }
                };
                if let Some((number, url, true)) = pull {
                    merged = Some((number, url));
                }
                let who = self.person(peer);
                let comment = Done {
                    step,
                    who: &who,
                    output,
                    evidence: evidence.as_ref(),
                    verified: *verified,
                    run: &run,
                    run_id: &self.run_id,
                    model: model.as_deref(),
                    note: note.as_deref(),
                    kept_by: kept_by.as_deref(),
                    waits,
                    closed: &closed,
                }
                .html();
                (if waits { active } else { closed }, comment)
            }
            StepState::Failed {
                peer,
                error,
                evidence,
                verified,
                model,
                ..
            } => {
                let who = peer.as_deref().map(|peer| self.person(peer));
                let comment = Failed {
                    step,
                    who: who.as_deref(),
                    error,
                    evidence: evidence.as_ref(),
                    verified: *verified,
                    run: &run,
                    run_id: &self.run_id,
                    model: model.as_deref(),
                    kept_by: kept_by.as_deref(),
                    back: &back,
                }
                .html();
                (back, comment)
            }
            StepState::Skipped { reason } => {
                let comment = text::skipped(step, &run, reason, &back);
                (back, comment)
            }
            StepState::Cancelled { by, .. } => {
                let comment = text::cancelled(step, &run, by, &back);
                (back, comment)
            }
        };
        self.set(Some(&step.id), &task, Some(&target), &comment)
            .await;
        if let Some((number, url)) = merged {
            self.close_carried(step, number, &url).await;
        }
    }

    /// Closes the Tasks of the steps whose work pull request step `pr`'s pull request `number`
    /// (at `url`) carried, now that it merged.
    async fn close_carried(&mut self, pr: &Step, number: u64, url: &str) {
        let closed = self.task_states.completed.clone();
        let carried: Vec<String> = crate::plan::pr_sources(&self.plan, pr)
            .iter()
            .map(|step| step.id.clone())
            .collect();
        for step in carried {
            let Some(task) = self.tasks.get(&step).filter(|t| !t.is(&closed)).cloned() else {
                continue;
            };
            let comment = text::merged(&step, number, url, &closed);
            self.set(Some(&step), &task, Some(&closed), &comment).await;
        }
    }

    /// Closes the Tasks the run's merged pull requests (`pulls`, see [`merged_pulls`]) left
    /// open once it passed, as the GitHub tracker closes their sub-issues (see
    /// [`Run::close_merged`]): those of steps that ended done, whose work one of them carried,
    /// or which had none to merge. A step's Task whose work waits for a pull request that isn't
    /// the run's stays open.
    async fn close_left_open(&mut self, run: &RunRecord, pulls: &[Merged]) {
        let closed = self.task_states.completed.clone();
        for ended in &run.steps {
            let step = &ended.step;
            let Some(task) = self.tasks.get(&step.id).filter(|t| !t.is(&closed)).cloned() else {
                continue;
            };
            let StepState::Done { evidence, .. } = &ended.state else {
                continue;
            };
            let with = pulls_with(&self.plan, &step.id, pulls);
            let commit = evidence.as_ref().and_then(|e| e.git.as_ref());
            let pull = match with.first() {
                Some(pull) => pull,
                None if !step.approve && commit.is_some_and(|git| git.commit.is_some()) => {
                    continue;
                }
                None => &pulls[0],
            };
            let comment = text::merged(&step.id, pull.number, &pull.url, &closed);
            self.set(Some(&step.id), &task, Some(&closed), &comment)
                .await;
        }
    }

    /// Ends the run on its work item: a comment with its summary and links, and resolved once
    /// it passed and every Task is closed, in progress while some wait for pull requests, or
    /// back to its Proposed state once it failed. A work item the plan names keeps its state.
    async fn finish(&mut self, run: &RunRecord) {
        let succeeded = run.passed()
            || (run.claims.is_empty()
                && run
                    .steps
                    .iter()
                    .all(|s| matches!(s.state, StepState::Done { .. })));
        if succeeded && let Some(pulls) = merged_pulls(run) {
            self.close_left_open(run, &pulls).await;
        }
        let closed = &self.task_states.completed;
        let open: Vec<(String, u64)> = self
            .tasks
            .iter()
            .filter(|(_, task)| !task.is(closed))
            .map(|(step, task)| (step.clone(), task.id))
            .collect();
        let ending = match &self.run_states {
            None => Ending::Kept(format!("{}#{}", self.boards.project, self.item.id)),
            Some(states) if !succeeded => Ending::Back(states.proposed.clone()),
            Some(states) if open.is_empty() => Ending::Resolved(states.resolved().to_owned()),
            Some(states) => Ending::Waiting(states.in_progress.clone(), open),
        };
        let tasks = self.tracked().steps;
        let comment = text::summary(run, &tasks, &self.boards.owner(), &ending);
        let state = match &ending {
            Ending::Resolved(state) | Ending::Waiting(state, _) | Ending::Back(state) => {
                Some(state.clone())
            }
            Ending::Kept(_) => None,
        };
        let item = self.item.clone();
        self.set(None, &item, state.as_deref(), &comment).await;
    }
}

/// Starts tracking `plan`'s run `run_id` (by agent `agent`) in the Azure Boards `link` names,
/// with `profile`'s account for its project (see the module docs of [`super`]): that of the
/// repository whose own tracker it is, if it is one's (see [`boards_repo`]).
pub(in crate::tracker) async fn start(
    profile: &Profile,
    link: &BoardsLink,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    info: &PlanInfo,
) -> Result<Tracking> {
    let repo = boards_repo(profile, plan, &info.repos, &link.project);
    let boards = Boards::connect(profile, &link.project, repo.as_ref()).await?;
    start_with(boards, link, plan, run_id, agent, info).await
}

/// [`start`] with `boards`.
pub(super) async fn start_with(
    boards: Boards,
    link: &BoardsLink,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    info: &PlanInfo,
) -> Result<Tracking> {
    let run = BoardsRun::begin(boards, link, plan, run_id, agent, info).await?;
    Ok(follow(run, plan))
}

/// Takes the tracking of `plan`'s run up again on the work item and Tasks `tracked` names:
/// after its agent restarted, or for run `run_id`, which resumes the stopped run that made them
/// (`resumes`), saying so on the work item, which goes in progress again (but for one the plan
/// names, which keeps its state). Nothing is made again.
pub(in crate::tracker) async fn resume(
    profile: &Profile,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    tracked: &TrackedRun,
    info: &PlanInfo,
    resumes: bool,
) -> Result<Tracking> {
    let project = BoardsProject::parse(tracked.repo.as_deref().unwrap_or_default())?;
    // With the settings of the profile's link to the project, as when the run started.
    let link = named_link(profile, project, plan.kind)?;
    let repo = boards_repo(profile, plan, &info.repos, &link.project);
    let boards = Boards::connect(profile, &link.project, repo.as_ref()).await?;
    resume_with(boards, &link, plan, run_id, agent, tracked, info, resumes).await
}

/// [`resume`] with `boards`.
#[allow(clippy::too_many_arguments)]
pub(super) async fn resume_with(
    boards: Boards,
    link: &BoardsLink,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    tracked: &TrackedRun,
    info: &PlanInfo,
    resumes: bool,
) -> Result<Tracking> {
    let mut run = BoardsRun::taken_up(boards, link, plan, run_id, agent, tracked, info).await?;
    if resumes {
        // The problems the stopped run had tracking it were its own.
        run.problems.clear();
        let earlier = info.resumes.clone().unwrap_or_default();
        let comment = text::resumed(
            &run_name_first(info.plan, run_id),
            agent,
            &run_name(earlier.plan, &earlier.run),
        );
        let item = run.item.clone();
        let state = run.run_states.as_ref().map(|s| s.in_progress.clone());
        run.set(None, &item, state.as_deref(), &comment).await;
    }
    Ok(follow(run, plan))
}

/// The [`Tracking`] that follows `run` of `plan`: its steps' states, then its end.
fn follow(mut run: BoardsRun, plan: &Plan) -> Tracking {
    let tracked = run.tracked();
    let kept = Kept::default();
    kept.changed(tracked.clone());
    let keeping = kept.clone();
    let plan = plan.clone();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        // The steps whose results held Microsoft 365 content, as they ended.
        let mut held = HashSet::new();
        while let Some(msg) = rx.recv().await {
            // The run's section it came with, held until it is on Azure Boards and kept for
            // a restart (#1800).
            let _section = match msg {
                Msg::Step(id, state, section) => {
                    let Some(step) = plan.steps.iter().find(|s| s.id == id) else {
                        continue;
                    };
                    let m365 = holds_m365(&plan, step, &state, &held);
                    if m365 && state.finished() {
                        held.insert(id);
                    }
                    run.step(step, &state, m365).await;
                    section
                }
                // Azure Boards keep no plan record to say what was paused.
                Msg::Paused(_) => continue,
                Msg::Finish(record, section) => {
                    run.finish(&record).await;
                    section
                }
            };
            keeping.changed(run.tracked());
        }
        run.tracked()
    });
    Tracking::following(tx, task, tracked, kept)
}
