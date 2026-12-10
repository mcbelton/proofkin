//! The read tools on this agent: `state`, `get_plan`, `get_run` and `lessons` (with the
//! owner's decisions pinned first, for a turn on this agent).

use super::*;
use crate::plan::{Wait, WaitOn};
use crate::resume::automatic::PendingResume;
use crate::runs::RunRecord;
use crate::tracker::IssueRef;

/// How much of a run's report the model reads, in characters.
const MAX_REPORT_CHARS: usize = 20_000;
/// How many of the latest ended plans, and of the latest tasks on their own, `state` shows.
const RECENT_PLANS: usize = 10;
const RECENT_TASKS: usize = 20;
/// How much of a step's progress, of why a run stopped and of why GitHub couldn't be asked,
/// `state` shows, in characters.
const MAX_PROGRESS_CHARS: usize = 120;
/// How a wait's text goes on after "Waiting for #N to merge (" when GitHub couldn't say how
/// its issue is (see [`crate::plan::waits::issue_status`]).
const UNASKED: &str = "GitHub couldn't be asked";

/// The `state` tool: the agents online, a line each (see [`peer_line`]); the plans, a line
/// each (see [`PlanLine`]) with their steps running and their steps that wait for their peer,
/// a free folder or a person (see [`waiting_line`]): every plan running, then every plan
/// waiting with what holds it (see [`Holds`]), a run that stopped and resumes on its own
/// among them, and the plans kept to start later (see [`after::lines`]), then the latest
/// ended; and the latest tasks on their own with their status and live progress. It leaves
/// the plans' other steps to `get_plan`.
pub(super) fn state(s: &Shared) -> Value {
    let resumes = pending_resumes(s);
    let peers: Vec<String> = s.agent.peers().iter().map(peer_line).collect();
    // Read while the tasks are held; the plans' titles are read once they aren't.
    let (plans, alone) = {
        let tasks = s.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let mut plans: BTreeMap<u64, Vec<&TaskView>> = BTreeMap::new();
        let mut alone = Vec::new();
        for task in tasks.iter() {
            match task.plan {
                Some(plan) => plans.entry(plan).or_default().push(task),
                None => alone.push(task),
            }
        }
        // Newest first; the sort keeps that order among the running, the waiting and the
        // ended. Every plan running or waiting stays, and the latest ended.
        let mut listed: Vec<PlanLine> = plans
            .iter()
            .rev()
            .map(|(plan, steps)| PlanLine::of(*plan, steps, &resumes))
            .collect();
        listed.sort_by_key(|plan| plan.state);
        if let Some(first) = listed.iter().position(|p| p.state == PlanState::Ended) {
            listed.truncate(first + RECENT_PLANS);
        }
        let alone: Vec<Value> = alone
            .iter()
            .rev()
            .take(RECENT_TASKS)
            .map(|t| task_json(t))
            .collect();
        (listed, alone)
    };
    let mut lines: Vec<Value> = plans.iter().map(|plan| plan.listed(s)).collect();
    // The plans waiting end with the runs that stopped whose steps aren't kept any more, then
    // the plans kept to start later.
    let first_ended = plans
        .iter()
        .position(|p| p.state == PlanState::Ended)
        .unwrap_or(plans.len());
    let ended = lines.split_off(first_ended);
    let stopped = resumes
        .iter()
        .filter(|r| !plans.iter().any(|p| p.resumes(r)))
        .map(|r| json!(format!("Stopped run: waiting, {}", resume_text(r))));
    lines.extend(stopped);
    lines.extend(after::lines(s).into_iter().map(Value::String));
    lines.extend(ended);
    json!({
        "this_agent": s.info.profile.name,
        "peers": peers,
        "plans": lines,
        "tasks": alone,
    })
}

/// The automatic resumes the boss still means to make, as the owner's setting leaves them
/// (none while it is off), soonest first.
fn pending_resumes(s: &Shared) -> Vec<PendingResume> {
    let profile = s.profile_now();
    if profile.config.auto_resume_off {
        return Vec::new();
    }
    s.run_lists.now(&profile).auto_resumes.clone()
}

fn task_json(task: &TaskView) -> Value {
    json!({
        "id": task.id,
        "step": task.step,
        "title": crate::llm::title_of(&task.prompt),
        "status": task.status,
        "on": task.target,
        "provider": task.provider,
        "progress": task.progress,
        "run": task.run,
        "started_ms": task.started_ms,
        "finished_ms": task.finished_ms,
    })
}

/// Peer `peer` in a line: its name and providers, how many of its slots are free as its load
/// says (older peers don't send one), and why it is paused, if it is.
fn peer_line(peer: &PeerInfo) -> String {
    let mut line = peer.name.clone();
    if !peer.capabilities.is_empty() {
        let providers: Vec<String> = peer.capabilities.iter().map(ToString::to_string).collect();
        line += &format!(" ({})", providers.join(", "));
    }
    match peer.load {
        Some(load) => {
            line += &format!(
                ": {} of {} slot{} free, {} running, {} queued",
                load.slots.saturating_sub(load.running),
                load.slots,
                if load.slots == 1 { "" } else { "s" },
                load.running,
                load.queued
            );
        }
        None => line += ": its load isn't known",
    }
    if let Some(paused) = peer.pause() {
        line += &format!("; {}", paused.summary());
    }
    line
}

/// Where a plan is: running once one of its steps has started (see [`started`]), until it
/// ends; waiting while none has, as when its `wait:` lines hold it, and once it stopped while
/// its run has an automatic resume coming (see [`PlanLine::of`]); ended once none of its
/// steps runs or waits. `state` lists the plans in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PlanState {
    Running,
    Waiting,
    Ended,
}

impl PlanState {
    fn of(steps: &[&TaskView]) -> Self {
        if steps.iter().all(|t| t.finished()) {
            Self::Ended
        } else if steps.iter().any(|t| started(t)) {
            Self::Running
        } else {
            Self::Waiting
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Ended => "ended",
        }
    }
}

/// Whether plan step `t` has started: it runs or has ended (a plan's steps end without
/// running only once another failed, or with the plan), or it waits for a person to approve
/// it or to redo the steps it sent back.
fn started(t: &TaskView) -> bool {
    t.status != "waiting" || t.approval_wait.is_some()
}

/// The `get_plan` tool: plan `id` in the line `state` gives it (see [`PlanLine`]), with what
/// holds it, then each of its steps in full, and none of another plan's.
pub(super) fn get_plan(s: &Shared, args: &Value) -> Result<Value> {
    let plan = args
        .get("id")
        .and_then(number_value)
        .context("give the plan's id, as in {\"id\": 12}")?;
    let resumes = pending_resumes(s);
    // Read while the tasks are held; the plan's title is read once they aren't.
    let (line, steps) = {
        let tasks = s.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let steps: Vec<&TaskView> = tasks.iter().filter(|t| t.plan == Some(plan)).collect();
        if steps.is_empty() {
            bail!("plan {plan} isn't found");
        }
        let full: Vec<Value> = steps.iter().map(|t| task_json(t)).collect();
        (PlanLine::of(plan, &steps, &resumes), full)
    };
    Ok(json!({ "plan": line.text(s), "steps": steps }))
}

/// A plan as its line says it (see [`PlanLine::text`]), read from its steps while the tasks
/// are held.
struct PlanLine {
    plan: u64,
    state: PlanState,
    /// How its steps stand: "2 of 7 steps done, 1 running, 4 waiting".
    counts: String,
    /// The issue its card shows: the one a step works on (`issue=`), else its record's.
    issue: Option<IssueRef>,
    /// Its evidence run, which has its title once it has ended.
    run: Option<String>,
    /// What its first step says, for a plan whose title isn't known otherwise.
    first: String,
    /// Each of its steps running, in a short line (see [`step_line`]).
    running: Vec<String>,
    /// Each of its steps that waits for more than the steps before it, in a short line with
    /// what it waits for (see [`waiting_line`]).
    waiting: Vec<String>,
    /// What holds it: while it hasn't ended, or once it stopped, until its run resumes.
    holds: Holds,
}

impl PlanLine {
    /// Plan `plan`, of steps `steps`; `resumes` are the automatic resumes coming, of which one
    /// may be its run's, once it stopped.
    fn of(plan: u64, steps: &[&TaskView], resumes: &[PendingResume]) -> Self {
        let count = |status: &str| steps.iter().filter(|t| t.status == status).count();
        let total = steps.len();
        let mut counts = format!(
            "{} of {total} step{} done",
            count("done"),
            if total == 1 { "" } else { "s" }
        );
        for status in ["running", "waiting", "failed", "skipped", "cancelled"] {
            let n = count(status);
            if n > 0 {
                counts += &format!(", {n} {status}");
            }
        }
        let run = steps.iter().find_map(|t| t.run.clone());
        let mut state = PlanState::of(steps);
        let holds = if state == PlanState::Ended {
            // It stopped, and the boss resumes its run by itself: it waits for that.
            let resume = resumes
                .iter()
                .find(|r| run.as_deref() == Some(r.run.as_str()))
                .cloned();
            if resume.is_some() {
                state = PlanState::Waiting;
            }
            Holds {
                resume,
                ..Holds::default()
            }
        } else {
            Holds::of(steps)
        };
        Self {
            plan,
            state,
            counts,
            issue: steps
                .iter()
                .find(|t| t.shape.named_issue && t.issue.is_some())
                .and_then(|t| t.issue.clone())
                .or_else(|| steps.iter().find_map(|t| t.plan_issue.clone())),
            run,
            first: steps
                .first()
                .map(|t| crate::llm::title_of(&t.prompt))
                .unwrap_or_default(),
            running: steps
                .iter()
                .filter(|t| t.status == "running")
                .map(|t| step_line(t))
                .collect(),
            waiting: steps.iter().filter_map(|t| waiting_line(t)).collect(),
            holds,
        }
    }

    /// Whether its line says when automatic resume `r` resumes its run.
    fn resumes(&self, r: &PendingResume) -> bool {
        self.holds
            .resume
            .as_ref()
            .is_some_and(|mine| mine.run == r.run)
    }

    /// Its id, what it is about and its issue, then whether it runs, waits or has ended with
    /// what holds it (see [`Holds::text`]), and how its steps stand.
    fn text(&self, s: &Shared) -> String {
        let mut line = format!("Plan {}", self.plan);
        let title = self.title(s);
        if !title.is_empty() {
            line += &format!(" \"{title}\"");
        }
        if let Some(issue) = &self.issue {
            line += &format!(" (issue #{}, {})", issue.number, issue.url);
        }
        line += &format!(": {}, {}", self.holds.text(self.state), self.counts);
        line
    }

    /// What it is about, in a line (see [`crate::plan::waits::plan_title`]): as it runs here,
    /// else as its saved run has it, else as its first step says.
    fn title(&self, s: &Shared) -> String {
        let here = s
            .plans
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&self.plan)
            .map(|control| control.title.clone());
        // A run that isn't saved yet, or can't be read, leaves the title to the first step.
        let saved = || {
            let run = self.run.as_deref()?;
            let record = RunRecord::load(&s.info.profile.runs_dir(), run).ok()?;
            Some(match Plan::parse(&record.plan_text) {
                Ok(written) => crate::plan::waits::plan_title(&written),
                Err(_) => record.title(),
            })
        };
        here.or_else(saved).unwrap_or_else(|| self.first.clone())
    }

    /// The plan as `state` lists it: its line, with its steps running and its steps that wait
    /// for more than the steps before them, when it has some.
    fn listed(&self, s: &Shared) -> Value {
        let line = self.text(s);
        if self.running.is_empty() && self.waiting.is_empty() {
            return json!(line);
        }
        let mut listed = json!({ "plan": line });
        for (key, steps) in [("running", &self.running), ("waiting", &self.waiting)] {
            if !steps.is_empty() {
                listed[key] = json!(steps);
            }
        }
        listed
    }
}

/// Step `t` in a short line: its step and task, where it runs and what its progress says.
fn step_line(t: &TaskView) -> String {
    let mut line = format!(
        "{} (task {}) on {}",
        t.step.as_deref().unwrap_or("a step"),
        t.id,
        t.target
    );
    if let Some(progress) = &t.progress {
        let text = crate::team::one_line(&progress.text);
        if !text.is_empty() {
            line += &format!(": {}", crate::team::clip(&text, MAX_PROGRESS_CHARS));
        }
    }
    line
}

/// Step `t` in a short line with what it waits for, if it waits for more than the steps
/// before it or its plan's holds: for a person to approve it, or to redo the steps it sent
/// back; or, as its progress says (see [`step_line`]), for its peer (paused, gone, upgrading
/// or with its queue full) or a free folder.
fn waiting_line(t: &TaskView) -> Option<String> {
    if t.status != "waiting" {
        return None;
    }
    let step = format!("{} (task {})", t.step.as_deref().unwrap_or("a step"), t.id);
    match &t.approval_wait {
        Some(crate::ui::ApprovalWait::Answer { owner: true }) => {
            Some(format!("{step}: waits for the owner to approve it"))
        }
        Some(crate::ui::ApprovalWait::Answer { owner: false }) => {
            Some(format!("{step}: waits for {} to approve it", t.target))
        }
        Some(crate::ui::ApprovalWait::Redo { text }) => Some(format!("{step}: {text}")),
        None => t.progress.is_some().then(|| step_line(t)),
    }
}

/// What holds a plan, as its line says it after its state: while it hasn't ended, its `wait:`
/// lines not met yet (see [`wait_text`]) and its owner's pauses of it and of its steps; once
/// it stopped, the automatic resume of its run.
#[derive(Default)]
struct Holds {
    waits: Vec<String>,
    /// Who paused the plan, and since when.
    paused: Option<String>,
    /// Its steps paused on their own that haven't ended.
    steps: Vec<String>,
    resume: Option<PendingResume>,
}

impl Holds {
    /// What holds the plan of `steps`, which hasn't ended, as its steps' cards show it.
    fn of(steps: &[&TaskView]) -> Self {
        let waits = steps
            .iter()
            .map(|t| &t.paused.waits)
            .find(|waits| !waits.is_empty())
            .map(|waits| waits.iter().map(wait_text).collect())
            .unwrap_or_default();
        let paused = steps
            .iter()
            .find_map(|t| t.paused.plan.as_ref())
            .map(|pause| {
                let at = u64::try_from(pause.at_ms / 1000).unwrap_or(u64::MAX);
                format!(
                    "paused by {} since {} UTC",
                    who(&pause.by),
                    crate::runs::utc(at)
                )
            });
        Self {
            waits,
            paused,
            steps: steps
                .iter()
                .filter(|t| t.paused.step.is_some() && !t.finished())
                .filter_map(|t| t.step.clone())
                .collect(),
            resume: None,
        }
    }

    /// State `state` with what holds the plan: "waiting for #15 (open)", "running, paused by
    /// the owner since 2026-12-01 09:00:00 UTC", "waiting, resumes automatically at …".
    fn text(&self, state: PlanState) -> String {
        let waits =
            (!self.waits.is_empty()).then(|| format!("waiting for {}", after::names(&self.waits)));
        let mut parts: Vec<String> = match (state, waits) {
            // What it waits for says it waits.
            (PlanState::Waiting, Some(waits)) => vec![waits],
            (other, waits) => std::iter::once(other.word().to_owned())
                .chain(waits)
                .collect(),
        };
        parts.extend(self.paused.clone());
        match self.steps.as_slice() {
            [] => {}
            [step] => parts.push(format!("step {step} paused")),
            steps => parts.push(format!("steps {} paused", after::names(steps))),
        }
        if let Some(resume) = &self.resume {
            parts.push(resume_text(resume));
        }
        parts.join(", ")
    }
}

/// Wait `on` of a plan's `wait:` lines, with whether what it waits for is still open as the
/// boss last found it (see [`crate::plan::waits::Status`]): an issue open or a pull request
/// not merged ("#15 (open)"), a plan not finished with its pull requests merged ("plan 4 (not
/// finished)"). One GitHub couldn't be asked about says so, and why, not that it is open. One
/// that closed otherwise or failed holds the plan until its owner decides, and says why ("#16
/// (needs the owner: #16 (Old idea) was closed as not planned)").
fn wait_text(on: &WaitOn) -> String {
    if on.blocked {
        let why = on
            .text
            .strip_prefix("Waiting for you: ")
            .unwrap_or(&on.text);
        return format!("{} (needs the owner: {why})", on.wait);
    }
    match on.wait {
        Wait::Issue(_) => {
            // GitHub said how it is when its title follows it: "Waiting for #15 (Title) to merge".
            let unasked = format!("Waiting for {} to merge (", on.wait);
            match on
                .text
                .strip_prefix(&unasked)
                .filter(|why| why.starts_with(UNASKED))
            {
                Some(why) => {
                    let why = crate::team::one_line(why.strip_suffix(')').unwrap_or(why));
                    format!(
                        "{} ({})",
                        on.wait,
                        crate::team::clip(&why, MAX_PROGRESS_CHARS)
                    )
                }
                None => format!("{} (open)", on.wait),
            }
        }
        Wait::Plan(_) => format!("{} (not finished)", on.wait),
    }
}

/// Who paused a plan, as the lead reads it: its owner pauses it as "you".
fn who(by: &str) -> &str {
    if by == "you" { "the owner" } else { by }
}

/// Automatic resume `r` of a run that stopped: when it is due, which try it is, and the run
/// with why it stopped.
fn resume_text(r: &PendingResume) -> String {
    format!(
        "resumes automatically at {} UTC, try {} of {} (run {}: {})",
        crate::runs::utc(r.due_unix),
        r.try_number,
        r.tries,
        r.run,
        crate::team::clip(&r.reason, MAX_PROGRESS_CHARS)
    )
}

/// The `get_run` tool: a saved run's summary, verdict and report.
pub(super) fn get_run(s: &Shared, args: &Value) -> Result<Value> {
    let id = args
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .context("give the run's id, as in {\"id\": \"...\"}")?;
    crate::profile::validate_name(id).with_context(|| format!("there is no run {id:?}"))?;
    let details = super::run_details(s, id)?;
    Ok(json!({
        "summary": details["summary"],
        "verdict": details["verdict"],
        "report": develop::cut(details["report"].as_str().unwrap_or_default(), MAX_REPORT_CHARS),
        "pull_requests": details["pull_requests"],
    }))
}

/// The `lessons` tool: the owner's decisions pinned first, then the lessons earlier runs
/// taught, as the plan drafter reads them both. A turn that runs on a peer (`here` false) gets
/// the lessons only: the owner's decisions are private (see [`decisions`]).
pub(super) fn lessons(profile: &Profile, here: bool) -> Value {
    let kb = profile.knowledge();
    let lines = crate::retro::drafter_lines(&kb);
    let lessons = if lines.is_empty() {
        "There are no lessons from earlier runs yet.".to_owned()
    } else {
        lines.join("\n")
    };
    let decided = if here {
        decisions::lines(&kb)
    } else {
        Vec::new()
    };
    if decided.is_empty() {
        return Value::String(lessons);
    }
    Value::String(format!(
        "The owner's decisions, pinned first. {}\n{}\n\nLessons from earlier runs, as the plan \
         drafter reads them:\n{lessons}",
        develop::DECISIONS,
        decided.join("\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;
    use crate::plan::waits::{Ending, IssueSeen, Running, Status, issue_status, plan_status};
    use crate::plan::{NamedIssue, Paused, RunPauses, StepState};
    use crate::protocol::{Phase, Progress};
    use crate::ui::tests::task;

    /// What `state` answers for 11 plans of 7 steps each, two of them held by `wait:` lines,
    /// stays under, in characters, with a line a plan and no steps (with every step in full,
    /// it was over 20,000).
    const STATE_CHARS: usize = 2_500;
    /// What the `wait:` lines of [`holding`] hold a plan for, as its line says it.
    const HELD: &str = "waiting for #15 (open) and plan 1 (not finished)";
    /// 2026-12-01 09:00:00 UTC, in seconds since the Unix epoch.
    const NINE: u64 = 1_796_115_600;

    fn issue(number: u64) -> IssueRef {
        IssueRef {
            number,
            url: format!("https://github.com/acme/app/issues/{number}"),
        }
    }

    /// The `wait:` lines of `found` as the boss keeps them on a plan's steps once it has looked
    /// at what each waits for, with what it found (see [`RunPauses::saw`]).
    fn seen(found: Vec<(Wait, Status)>) -> Vec<WaitOn> {
        let pauses = RunPauses::new(Paused {
            waits: found
                .iter()
                .map(|(wait, _)| WaitOn::new(wait.clone()))
                .collect(),
            ..Paused::default()
        });
        pauses.saw(found);
        pauses.waits()
    }

    /// `wait: #number`, once GitHub says the issue, titled `title`, is open, or was closed
    /// for `reason`.
    fn issue_wait(number: u64, title: &str, reason: Option<&str>) -> (Wait, Status) {
        let issue = NamedIssue::Local(number);
        let found = IssueSeen {
            title: title.to_owned(),
            pull_request: false,
            open: reason.is_none(),
            merged: false,
            reason: reason.map(str::to_owned),
        };
        let status = issue_status(&issue, "acme/app", Ok(Some(found)));
        (Wait::Issue(issue), status)
    }

    /// `wait: plan N` while plan `plan`, titled `title`, runs here.
    fn plan_wait(plan: u64, title: &str) -> (Wait, Status) {
        let running = Running {
            plan,
            title: title.to_owned(),
            ..Running::default()
        };
        let status = plan_status(
            std::path::Path::new("runs"),
            &[running],
            &Ending::default(),
            plan,
            None,
        );
        (Wait::Plan(plan), status)
    }

    /// `wait: #15` and `wait: plan 1` (see [`eleven_plans`]): GitHub says #15 is open, and
    /// plan 1 runs.
    fn holding() -> Vec<WaitOn> {
        seen(vec![
            issue_wait(15, "Add the settings page", None),
            plan_wait(1, "Add the settings page"),
        ])
    }

    /// 11 plans of 7 steps each: with none held, more than `state` lists of the ended ones.
    /// The oldest, plan 1 ("Add the settings page" as it runs here, for issue #15), still
    /// runs: steps 1 and 2 done, 3 running, the others waiting. None of the steps of the plans
    /// in `held` has started: their `wait:` lines hold them (see [`holding`]). The others have
    /// ended, plan 2 with a saved run.
    fn eleven_plans(s: &Shared, held: &[u64]) {
        {
            let mut tasks = s.tasks.lock().unwrap();
            let waits = holding();
            for plan in 1..=11 {
                let waiting = held.contains(&plan);
                for n in 1..=7 {
                    let status = match (plan, n) {
                        (1, 3) => "running",
                        (1, 4..=7) => "waiting",
                        _ if waiting => "waiting",
                        _ => "done",
                    };
                    let mut step = task(plan * 100 + n, status, Some(plan));
                    step.step = Some(format!("step{n}"));
                    step.prompt = format!("Step {n} of plan {plan}.");
                    step.target = format!("peer-{plan}:app");
                    step.plan_issue = Some(issue(40 + plan));
                    if waiting {
                        step.paused.waits = waits.clone();
                    }
                    if plan == 2 {
                        step.run = Some("run-2".to_owned());
                    }
                    tasks.push(step);
                }
            }
            let running = tasks.iter_mut().find(|t| t.id == 103).unwrap();
            running.progress = Some(Progress::new(Phase::Checking, "running check claims"));
            // Plan 1's last step works on the issue the plan is for.
            let last = tasks.iter_mut().find(|t| t.id == 107).unwrap();
            last.shape.named_issue = true;
            last.issue = Some(issue(15));
        }
        let plan = Plan::parse("build @worker:app Build it").unwrap();
        s.plans.lock().unwrap().insert(
            1,
            crate::ui::PlanControl {
                pauses: crate::plan::RunPauses::new(Default::default()),
                moves: crate::plan::RunMoves::new(Default::default()),
                plan: Arc::new(plan.clone()),
                steps: HashMap::new(),
                run: "run-1".to_owned(),
                resumes: None,
                title: "Add the settings page".to_owned(),
                repo: None,
                changed: Default::default(),
                written: Arc::new(plan),
                waits_for: Vec::new(),
                wait_repo: None,
                order: Default::default(),
            },
        );
        let written = "about: Fix the login page\nbuild @worker:app Build it";
        let parsed = Plan::parse(written).unwrap();
        let mut run = RunRecord::new("boss", "id", written, &parsed, &BTreeMap::new(), 1);
        run.id = "run-2".to_owned();
        run.save(&s.info.profile.runs_dir()).unwrap();
    }

    /// Plan `plan` of [`eleven_plans`], which has ended, as `state` lists it.
    fn ended_line(plan: u64) -> Value {
        let title = match plan {
            2 => "Fix the login page".to_owned(),
            _ => format!("Step 1 of plan {plan}."),
        };
        let n = 40 + plan;
        let issue = format!("issue #{n}, https://github.com/acme/app/issues/{n}");
        json!(format!(
            "Plan {plan} \"{title}\" ({issue}): ended, 7 of 7 steps done"
        ))
    }

    /// Plan `plan` of [`eleven_plans`], which its `wait:` lines hold, as `state` lists it.
    fn held_line(plan: u64) -> Value {
        let n = 40 + plan;
        let issue = format!("issue #{n}, https://github.com/acme/app/issues/{n}");
        json!(format!(
            "Plan {plan} \"Step 1 of plan {plan}.\" ({issue}): {HELD}, 0 of 7 steps done, 7 \
             waiting"
        ))
    }

    #[tokio::test]
    async fn get_plan_gives_one_plans_line_and_steps_only_while_state_stays_short() {
        let f = fixture(false).await;
        let s = f.shared();
        eleven_plans(&s, &[10, 11]);

        let answer = get_plan(&s, &json!({ "id": 1 })).unwrap();
        assert_eq!(
            answer["plan"],
            "Plan 1 \"Add the settings page\" (issue #15, \
             https://github.com/acme/app/issues/15): running, 2 of 7 steps done, 1 running, \
             4 waiting"
        );
        let steps = answer["steps"].as_array().unwrap();
        let ids: Vec<u64> = steps.iter().map(|t| t["id"].as_u64().unwrap()).collect();
        assert_eq!(ids, [101, 102, 103, 104, 105, 106, 107]);
        assert_eq!(steps[2]["step"], "step3");
        assert_eq!(steps[2]["status"], "running");
        assert_eq!(steps[2]["on"], "peer-1:app");
        assert_eq!(steps[2]["progress"]["text"], "running check claims");
        let text = answer.to_string();
        for other in 2..=11 {
            assert!(!text.contains(&format!("of plan {other}.")), "{text}");
        }
        // Its answer starts with the line state gives the plan.
        let listed = state(&s);
        assert_eq!(answer["plan"], listed["plans"][0]["plan"]);
        let shown = serde_json::to_string_pretty(&answer).unwrap();
        let start = format!("{{\n  \"plan\": {},", answer["plan"]);
        assert!(shown.starts_with(&start), "{shown}");

        // An ended plan's title is its saved run's; an id no plan has isn't found.
        let ended = get_plan(&s, &json!({ "id": 2 })).unwrap();
        assert_eq!(
            ended["plan"],
            "Plan 2 \"Fix the login page\" (issue #42, https://github.com/acme/app/issues/42): \
             ended, 7 of 7 steps done"
        );
        let missing = get_plan(&s, &json!({ "id": 12 })).unwrap_err();
        assert_eq!(missing.to_string(), "plan 12 isn't found");

        // state leaves the 77 steps to get_plan, and says what holds plans 10 and 11: its
        // answer, as the lead reads it, stays short.
        assert_eq!(listed["plans"][1], held_line(11), "{listed}");
        assert_eq!(listed["plans"][2], held_line(10), "{listed}");
        let read = serde_json::to_string_pretty(&listed).unwrap();
        assert!(read.chars().count() < STATE_CHARS, "{read}");
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn state_lists_every_plan_running_then_waiting_then_the_latest_ended_a_line_each() {
        let f = fixture(false).await;
        let s = f.shared();
        eleven_plans(&s, &[]);
        let running = json!({
            "plan": "Plan 1 \"Add the settings page\" (issue #15, \
                     https://github.com/acme/app/issues/15): running, 2 of 7 steps done, \
                     1 running, 4 waiting",
            "running": ["step3 (task 103) on peer-1:app: running check claims"],
        });

        // The oldest of the 11 plans runs: it comes first, as running, with its running step,
        // then the 10 that ended, newest first.
        let listed = state(&s);
        let mut plans = vec![running.clone()];
        plans.extend((2..=11).rev().map(ended_line));
        assert_eq!(listed["plans"], json!(plans), "{listed}");

        // Plan 12's wait: line holds it, so none of its steps has started: it waits for plan 1,
        // after the plans running. Plan 14's one step asks its owner to approve it: it has
        // started, and says what it waits for. Plan 13 ended last: of the 11 plans ended now,
        // the oldest is left out.
        {
            let mut tasks = s.tasks.lock().unwrap();
            for n in 1..=2 {
                let mut step = task(1200 + n, "waiting", Some(12));
                step.step = Some(format!("step{n}"));
                step.prompt = "Ship the settings page.".to_owned();
                step.paused.waits = vec![WaitOn::new(Wait::Plan(1))];
                tasks.push(step);
            }
            let mut done = task(1301, "done", Some(13));
            done.prompt = "Tidy the docs.".to_owned();
            tasks.push(done);
            let mut signoff = task(1401, "waiting", Some(14));
            signoff.step = Some("approve".to_owned());
            signoff.prompt = "Approve the release.".to_owned();
            signoff.approval = true;
            signoff.approval_wait = Some(crate::ui::ApprovalWait::Answer { owner: true });
            tasks.push(signoff);
        }
        let listed = state(&s);
        let mut plans = json!([
            {
                "plan": "Plan 14 \"Approve the release.\": running, 0 of 1 step done, 1 waiting",
                "waiting": ["approve (task 1401): waits for the owner to approve it"],
            },
            running,
            "Plan 12 \"Ship the settings page.\": waiting for plan 1 (not finished), 0 of 2 \
             steps done, 2 waiting",
            "Plan 13 \"Tidy the docs.\": ended, 1 of 1 step done",
        ]);
        let older: Vec<Value> = (3..=11).rev().map(ended_line).collect();
        plans.as_array_mut().unwrap().extend(older);
        assert_eq!(listed["plans"], plans, "{listed}");
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_plan_held_by_wait_lines_is_waiting_for_each_and_a_paused_plan_says_paused() {
        let f = fixture(false).await;
        let s = f.shared();
        {
            let mut tasks = s.tasks.lock().unwrap();
            // Plan 21's wait: #15 holds it: GitHub says #15 is open.
            let waits = seen(vec![issue_wait(15, "Add the settings page", None)]);
            for n in 1..=2 {
                let mut step = task(2100 + n, "waiting", Some(21));
                step.prompt = "Ship the settings page.".to_owned();
                step.paused.waits = waits.clone();
                tasks.push(step);
            }
            // Plan 22 waits for plan 21, which hasn't finished, and for #16, which was closed as
            // not planned: that wait holds it until its owner decides.
            let mut step = task(2201, "waiting", Some(22));
            step.prompt = "Tidy the docs.".to_owned();
            step.paused.waits = seen(vec![
                plan_wait(21, "Ship the settings page."),
                issue_wait(16, "Old idea", Some("NOT_PLANNED")),
            ]);
            tasks.push(step);
            // Plan 25 waits for #17, which GitHub couldn't be asked about: it isn't called open.
            // #18, which GitHub says is open, is, though its title has the same words.
            let unasked = NamedIssue::Local(17);
            let status = issue_status(&unasked, "acme/app", Err(anyhow!("offline")));
            let mut step = task(2501, "waiting", Some(25));
            step.prompt = "Plan the launch.".to_owned();
            step.paused.waits = seen(vec![
                (Wait::Issue(unasked), status),
                issue_wait(18, "Say when GitHub couldn't be asked", None),
            ]);
            tasks.push(step);
            // Its owner paused plan 23 before it started, and plan 24 once its first step had
            // ended, and its last step on its own too.
            let by_owner = crate::plan::Pause {
                by: "you".to_owned(),
                at: NINE - 30 * 60,
            };
            let paused = Paused {
                plan: Some(by_owner.clone()),
                ..Paused::default()
            };
            let mut step = task(2301, "waiting", Some(23));
            step.prompt = "Write the notes.".to_owned();
            step.paused = crate::ui::StepPauses::of(&paused, "notes");
            tasks.push(step);
            let paused = Paused {
                steps: BTreeMap::from([("ship".to_owned(), by_owner)]),
                ..paused
            };
            let release = [
                (2401, "build", "done"),
                (2402, "check", "waiting"),
                (2403, "ship", "waiting"),
            ];
            for (id, name, status) in release {
                let mut step = task(id, status, Some(24));
                step.step = Some(name.to_owned());
                step.prompt = "Release it.".to_owned();
                step.paused = crate::ui::StepPauses::of(&paused, name);
                tasks.push(step);
            }
        }

        let listed = state(&s);
        assert_eq!(
            listed["plans"],
            json!([
                "Plan 24 \"Release it.\": running, paused by the owner since 2026-12-01 08:30:00 \
                 UTC, step ship paused, 1 of 3 steps done, 2 waiting",
                "Plan 25 \"Plan the launch.\": waiting for #17 (GitHub couldn't be asked: \
                 offline; it is asked again in a minute) and #18 (open), 0 of 1 step done, 1 \
                 waiting",
                "Plan 23 \"Write the notes.\": waiting, paused by the owner since 2026-12-01 \
                 08:30:00 UTC, 0 of 1 step done, 1 waiting",
                "Plan 22 \"Tidy the docs.\": waiting for plan 21 (not finished) and #16 (needs the \
                 owner: #16 (Old idea) was closed as not planned), 0 of 1 step done, 1 waiting",
                "Plan 21 \"Ship the settings page.\": waiting for #15 (open), 0 of 2 steps done, 2 \
                 waiting",
            ]),
            "{listed}"
        );
        // get_plan gives each plan the line state gives it.
        for (at, plan) in [24, 25, 23, 22, 21].into_iter().enumerate() {
            let answer = get_plan(&s, &json!({ "id": plan })).unwrap();
            assert_eq!(answer["plan"], listed["plans"][at], "{answer}");
        }
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn state_lists_kept_plans_and_runs_resuming_on_their_own_among_the_waiting_once_each() {
        let f = fixture(false).await;
        let s = f.shared();
        // Plan 31 stopped at 09:00, as the peer of its step did: the boss resumes its run 5
        // minutes later. Run 32 stopped a minute later, and its plan's steps aren't kept.
        let runs = s.info.profile.runs_dir();
        let written = "build @worker:app Build it";
        for (run, plan, stopped) in [("run-31", 31, NINE), ("run-32", 32, NINE + 60)] {
            let failed = StepState::Failed {
                peer: Some("worker".to_owned()),
                error: "the agent stopped".to_owned(),
                evidence: None,
                verified: false,
                model: None,
                note: None,
                machine_stop: Some("the agent stopped".to_owned()),
            };
            let states = BTreeMap::from([("build".to_owned(), failed)]);
            let parsed = Plan::parse(written).unwrap();
            let mut record = RunRecord::new("boss", "id", written, &parsed, &states, NINE);
            record.id = run.to_owned();
            record.plan = Some(plan);
            record.finished_unix = stopped;
            record.save(&runs).unwrap();
            std::fs::write(runs.join(run).join("auto-resume.pending"), b"").unwrap();
        }
        s.run_lists.changed();
        {
            let mut tasks = s.tasks.lock().unwrap();
            let mut step = task(3101, "failed", Some(31));
            step.step = Some("build".to_owned());
            step.prompt = "Build it".to_owned();
            step.run = Some("run-31".to_owned());
            tasks.push(step);
            let mut done = task(3001, "done", Some(30));
            done.prompt = "Tidy the docs.".to_owned();
            tasks.push(done);
        }
        // The lead kept a plan until #5 closes as completed, then live checks until worker runs
        // v1.3.0, at the latest at the start of 2100.
        let origin = Origin {
            session: "s-1".to_owned(),
            title: "Release".to_owned(),
            folder: "app".to_owned(),
            provider: Provider::Copilot,
            model: None,
            project: None,
        };
        let trigger = after::Trigger {
            kind: after::ItemKind::Issue,
            repo: None,
            number: 5,
        };
        let notes = "about: Write the release notes\nbuild @worker:app Write them";
        after::keep(&s, &origin, notes, &trigger).await.unwrap();
        let upgrade = after::Upgrade {
            peers: vec!["worker".to_owned()],
            version: "1.3.0".to_owned(),
            until_ms: 4_102_444_800_000,
        };
        let checks = "about: Check the release\nbuild @worker:app Check it";
        after::keep_live_checks(&s, &origin, checks, upgrade).unwrap();
        after::check(&s).await;
        let Json(kept) = after::list(State(s.clone())).await.unwrap();
        let kept_at = |at: usize| {
            let ms = kept["waiting"][at]["created_ms"].as_u64().unwrap();
            crate::runs::utc(ms / 1000)
        };

        // Plan 31 waits for its resume, and run 32 after it; then the plans kept, the latest
        // first, before the plans ended.
        let listed = state(&s);
        let resumes = "Plan 31 \"Build it\": waiting, resumes automatically at 2026-12-01 \
                       09:05:00 UTC, try 1 of 2 (run run-31: build stopped on worker: the agent \
                       stopped), 0 of 1 step done, 1 failed";
        assert_eq!(
            listed["plans"],
            json!([
                resumes,
                "Stopped run: waiting, resumes automatically at 2026-12-01 09:06:00 UTC, try 1 \
                 of 2 (run run-32: build stopped on worker: the agent stopped)",
                format!(
                    "Live checks \"Check the release\": waiting until worker runs v1.3.0 (at the \
                     latest 2100-01-01 00:00:00 UTC), kept by session \"Release\" at {} UTC; \
                     waiting for worker to run v1.3.0",
                    kept_at(1)
                ),
                format!(
                    "Kept plan \"Write the release notes\": waiting until issue acme/app#5 \
                     closes as completed, kept by session \"Release\" at {} UTC",
                    kept_at(0)
                ),
                "Plan 30 \"Tidy the docs.\": ended, 1 of 1 step done",
            ]),
            "{listed}"
        );
        // Each once: state lists them nowhere else.
        let text = listed.to_string();
        for once in [
            "run-31",
            "run-32",
            "Write the release notes",
            "Check the release",
        ] {
            assert_eq!(text.matches(once).count(), 1, "{once}: {text}");
        }
        assert_eq!(get_plan(&s, &json!({ "id": 31 })).unwrap()["plan"], resumes);
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn state_lists_under_each_plan_its_steps_waiting_for_their_peer_or_a_free_folder() {
        let f = fixture(false).await;
        let s = f.shared();
        {
            let mut tasks = s.tasks.lock().unwrap();
            // Plan 41's first step waits for its peer, which its owner paused, and its second
            // for the first: none of its steps has started.
            let paused = Progress::new(
                Phase::PeerPaused,
                "waiting for worker to resume: paused by its owner",
            );
            let steps = [
                (4101, "build", "Build the page.", Some(paused)),
                (4102, "ship", "Ship the page.", None),
            ];
            for (id, name, prompt, progress) in steps {
                let mut step = task(id, "waiting", Some(41));
                step.step = Some(name.to_owned());
                step.prompt = prompt.to_owned();
                step.target = "worker:app".to_owned();
                step.progress = progress;
                tasks.push(step);
            }
            // Plan 42 runs its api step, while its ui step waits for a free folder on its squad.
            let mut api = task(4201, "running", Some(42));
            api.step = Some("api".to_owned());
            api.prompt = "Write the API.".to_owned();
            api.target = "dev-1:app".to_owned();
            api.progress = Some(Progress::new(Phase::Running, "writing the handlers"));
            tasks.push(api);
            let mut ui = task(4202, "waiting", Some(42));
            ui.step = Some("ui".to_owned());
            ui.prompt = "Write the page.".to_owned();
            ui.target = "web".to_owned();
            ui.progress = Some(Progress::new(
                Phase::Queued,
                "waiting for a free app folder on #web (2 busy)",
            ));
            tasks.push(ui);
        }

        let listed = state(&s);
        assert_eq!(
            listed["plans"],
            json!([
                {
                    "plan": "Plan 42 \"Write the API.\": running, 0 of 2 steps done, 1 running, \
                             1 waiting",
                    "running": ["api (task 4201) on dev-1:app: writing the handlers"],
                    "waiting": [
                        "ui (task 4202) on web: waiting for a free app folder on #web (2 busy)",
                    ],
                },
                {
                    "plan": "Plan 41 \"Build the page.\": waiting, 0 of 2 steps done, 2 waiting",
                    "waiting": [
                        "build (task 4101) on worker:app: waiting for worker to resume: paused \
                         by its owner",
                    ],
                },
            ]),
            "{listed}"
        );
        f.agent.shutdown().await;
    }

    #[test]
    fn a_peer_is_a_line_with_its_providers_free_slots_and_pause() {
        let mut peer = PeerInfo {
            name: "worker".to_owned(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: vec![Provider::Copilot, Provider::Codex],
            shares: Vec::new(),
            owner: None,
            role: None,
            agent: None,
            load: None,
            paused: false,
            can_control: false,
            control_scope: Default::default(),
            availability: Default::default(),
            machine: None,
            models: Default::default(),
            offers: Default::default(),
            refusals: Vec::new(),
        };
        // An older peer sends no load.
        assert_eq!(
            peer_line(&peer),
            "worker (copilot, codex): its load isn't known"
        );
        peer.load = Some(crate::agent::PeerLoad {
            running: 3,
            queued: 1,
            slots: 4,
            ..Default::default()
        });
        peer.paused = true;
        assert_eq!(
            peer_line(&peer),
            "worker (copilot, codex): 1 of 4 slots free, 3 running, 1 queued; worker is paused \
             by you"
        );
    }
}
