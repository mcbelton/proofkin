//! The read tools on this agent: `state`, `get_run` and `lessons`.

use super::*;

/// How much of a run's report the model reads, in characters.
const MAX_REPORT_CHARS: usize = 20_000;
/// How many of the latest plans and tasks on their own `state` shows.
const RECENT_PLANS: usize = 10;
const RECENT_TASKS: usize = 20;

/// The `state` tool: the agents online with their free slots, the latest plans and tasks
/// with their status and live progress, the automatic resumes coming and the plans waiting
/// to start.
pub(super) fn state(s: &Shared) -> Value {
    let (_, automatic_resumes) = s.run_lists(&s.profile_now());
    let waiting_plans = after::summaries(s);
    let peers: Vec<Value> = s
        .agent
        .peers()
        .iter()
        .map(|peer| {
            let load = peer.load;
            json!({
                "name": peer.name,
                "providers": peer.capabilities,
                "free_slots": load.map(|l| l.slots.saturating_sub(l.running)),
                "running": load.map(|l| l.running),
                "queued": load.map(|l| l.queued),
                "paused": peer.pause().map(|why| why.to_string()),
            })
        })
        .collect();
    let tasks = s.tasks.lock().unwrap_or_else(|e| e.into_inner());
    let mut plans: BTreeMap<u64, Vec<&TaskView>> = BTreeMap::new();
    let mut alone = Vec::new();
    for task in tasks.iter() {
        match task.plan {
            Some(plan) => plans.entry(plan).or_default().push(task),
            None => alone.push(task),
        }
    }
    let plans: Vec<Value> = plans
        .iter()
        .rev()
        .take(RECENT_PLANS)
        .map(|(plan, steps)| {
            let running = steps
                .iter()
                .any(|t| matches!(t.status, "running" | "waiting"));
            json!({
                "plan": plan,
                "status": if running { "running" } else { "ended" },
                "run": steps.iter().find_map(|t| t.run.clone()),
                "steps": steps.iter().map(|t| task_json(t)).collect::<Vec<_>>(),
            })
        })
        .collect();
    let alone: Vec<Value> = alone
        .iter()
        .rev()
        .take(RECENT_TASKS)
        .map(|t| task_json(t))
        .collect();
    json!({
        "this_agent": s.info.profile.name,
        "peers": peers,
        "plans": plans,
        "tasks": alone,
        "automatic_resumes": automatic_resumes,
        "waiting_plans": waiting_plans,
    })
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

/// The `lessons` tool: the lessons earlier runs taught, as the plan drafter reads them.
pub(super) fn lessons(profile: &Profile) -> Value {
    let lines = crate::retro::drafter_lines(&profile.knowledge());
    if lines.is_empty() {
        Value::String("There are no lessons from earlier runs yet.".to_owned())
    } else {
        Value::String(lines.join("\n"))
    }
}
