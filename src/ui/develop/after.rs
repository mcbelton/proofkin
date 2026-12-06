//! Plans a lead keeps until an issue closes as completed or a pull request merges
//! (`run_plan_after`). They are saved in the profile, so they outlive a restart; Tasks lists
//! them with **Cancel**. Every [`INTERVAL`] (sooner when the tracker sees issues close) the
//! agent asks GitHub how each one's issue or pull request is: one closed as completed or
//! merged starts its plan, one closed otherwise drops it, and its session hears either.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::{Change, Done, Origin, VIA, follow, now, plan_summary, record};
use crate::develop::{self, EventKind};
use crate::store::{FileLock, write_atomic_private};
use crate::ui::{ApiError, AppState, Shared, internal};

/// How often the waiting plans' issues and pull requests are looked at.
const INTERVAL: Duration = Duration::from_secs(2 * 60);

/// How the waiting plans are checked.
#[derive(Default)]
pub(in crate::ui) struct After {
    /// How often, instead of [`INTERVAL`] (tests set a long one, and check by hand).
    pub(super) interval: OnceLock<Duration>,
    /// Told when issues close, to check sooner.
    soon: Arc<Notify>,
    /// Held by the check running.
    checking: tokio::sync::Mutex<()>,
}

/// An issue or a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::ui) enum ItemKind {
    Issue,
    PullRequest,
}

/// Whether an issue or pull request is open, or how it closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) enum ItemState {
    Open,
    /// An issue closed as completed.
    Completed,
    /// An issue closed as not planned (or as a duplicate).
    NotPlanned,
    Merged,
    /// A pull request closed without merging.
    ClosedUnmerged,
}

impl ItemState {
    /// None while it is open; else whether a plan waiting for it starts.
    fn starts(self) -> Option<bool> {
        match self {
            Self::Open => None,
            Self::Completed | Self::Merged => Some(true),
            Self::NotPlanned | Self::ClosedUnmerged => Some(false),
        }
    }

    fn how(self) -> &'static str {
        match self {
            Self::Open => "is open",
            Self::Completed => "closed as completed",
            Self::NotPlanned => "closed as not planned",
            Self::Merged => "merged",
            Self::ClosedUnmerged => "closed without merging",
        }
    }
}

/// What a plan waits for: issue or pull request `number` of `repo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::ui) struct Trigger {
    pub(super) kind: ItemKind,
    /// None until GitHub was asked: the tracker's or the session's folder's.
    pub(super) repo: Option<String>,
    pub(super) number: u64,
}

impl Trigger {
    /// "issue acme/app#5", "pull request #12".
    fn item(&self) -> String {
        let kind = match self.kind {
            ItemKind::Issue => "issue",
            ItemKind::PullRequest => "pull request",
        };
        format!(
            "{kind} {}#{}",
            self.repo.as_deref().unwrap_or(""),
            self.number
        )
    }

    /// When the plan starts, after "once".
    pub(super) fn describe(&self) -> String {
        match self.kind {
            ItemKind::Issue => format!("{} closes as completed", self.item()),
            ItemKind::PullRequest => format!("{} merges", self.item()),
        }
    }

    /// The `run_plan_after` arguments that keep `plan` for it.
    fn arguments(&self, plan: &str) -> Value {
        let key = match self.kind {
            ItemKind::Issue => "issue",
            ItemKind::PullRequest => "pull_request",
        };
        json!({ "plan": plan, key: self.number, "repo": self.repo })
    }
}

/// A plan waiting to start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct WaitingPlan {
    id: String,
    /// The session that kept it: it follows the run, and hears what became of it.
    origin: Origin,
    plan: String,
    after: Trigger,
    created_ms: u64,
    /// Why GitHub couldn't be asked the last time, if it couldn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    problem: Option<String>,
}

impl WaitingPlan {
    /// As `GET /api/develop/waiting` lists it.
    fn view(&self) -> Value {
        json!({
            "id": self.id,
            "session": self.origin.session,
            "session_title": self.origin.title,
            "folder": self.origin.folder,
            "summary": plan_summary(&self.plan),
            "plan": self.plan,
            "after": self.after,
            "waits_for": self.after.describe(),
            "created_ms": self.created_ms,
            "problem": self.problem,
        })
    }
}

fn path(s: &Shared) -> PathBuf {
    s.info.profile.dir.join("develop").join("waiting.json")
}

fn read(path: &std::path::Path) -> Result<Vec<WaitingPlan>> {
    match std::fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// The waiting plans, oldest first.
fn load(s: &Shared) -> Result<Vec<WaitingPlan>> {
    read(&path(s))
}

/// Changes the waiting plans under their lock.
fn update<T>(s: &Shared, change: impl FnOnce(&mut Vec<WaitingPlan>) -> T) -> Result<T> {
    let path = path(s);
    let _lock = FileLock::acquire(&path.with_file_name("waiting"))?;
    let mut plans = read(&path)?;
    let out = change(&mut plans);
    write_atomic_private(&path, &serde_json::to_vec_pretty(&plans)?)?;
    Ok(out)
}

/// Takes waiting plan `id` off the list (None: it is gone already).
fn take(s: &Shared, id: &str) -> Result<Option<WaitingPlan>> {
    update(s, |plans| {
        let at = plans.iter().position(|p| p.id == id)?;
        Some(plans.remove(at))
    })
}

/// Tells the pages the waiting plans changed.
fn changed(s: &Shared) {
    s.send(json!({ "type": "develop", "waiting": true }));
}

/// The waiting plans, as the lead's `state` tool shows them.
pub(super) fn summaries(s: &Shared) -> Value {
    let plans = load(s).unwrap_or_default();
    json!(
        plans
            .iter()
            .map(|p| json!({
                "id": p.id,
                "plan": plan_summary(&p.plan),
                "waits_for": p.after.describe(),
                "kept_by_session": p.origin.title,
                "problem": p.problem,
            }))
            .collect::<Vec<_>>()
    )
}

/// The `run_plan_after` change, for session `origin`: keeps plan `text` until `trigger`'s
/// issue closes as completed or its pull request merges; one that has, starts it now, and one
/// that closed otherwise is refused. Answers the plan started, if it was.
pub(super) async fn keep(
    s: &AppState,
    origin: &Origin,
    text: &str,
    trigger: &Trigger,
) -> Result<(Option<u64>, Done)> {
    let profile = s.profile_now();
    let (repo, state) = s
        .develop
        .github()
        .item_state(
            &profile,
            &origin.folder,
            trigger.kind,
            trigger.repo.as_deref(),
            trigger.number,
        )
        .await?;
    let trigger = Trigger {
        repo: Some(repo),
        ..trigger.clone()
    };
    match state.starts() {
        None => {
            let waiting = WaitingPlan {
                id: develop::new_id(),
                origin: origin.clone(),
                plan: text.to_owned(),
                after: trigger.clone(),
                created_ms: now(),
                problem: None,
            };
            update(s, |plans| plans.push(waiting.clone()))?;
            changed(s);
            Ok((
                None,
                Done {
                    text: format!("will {} once {}", plan_summary(text), trigger.describe()),
                    result: json!({ "waiting": waiting.id, "after": trigger }),
                },
            ))
        }
        Some(true) => {
            s.agent.settle_peers().await;
            let started =
                crate::ui::start_plan_for(s, text.to_owned(), Some(VIA), Some(&origin.session))
                    .map_err(|e| anyhow!(e))?;
            Ok((
                Some(started.plan),
                Done {
                    text: format!(
                        "ran plan {}, as {} {} already",
                        started.plan,
                        trigger.item(),
                        state.how()
                    ),
                    result: json!({
                        "plan": started.plan,
                        "run": started.run,
                        "steps": started.steps,
                    }),
                },
            ))
        }
        Some(false) => Err(anyhow!(
            "{} {} already: the plan wouldn't start",
            trigger.item(),
            state.how()
        )),
    }
}

/// Looks at each waiting plan's issue or pull request, and starts or drops the plans whose
/// one closed.
pub(super) async fn check(s: &AppState) {
    let _one = s.develop.after.checking.lock().await;
    let plans = match load(s) {
        Ok(plans) => plans,
        Err(e) => {
            s.system(
                "warn",
                format!("{VIA}: couldn't read the waiting plans: {e:#}"),
            );
            return;
        }
    };
    let profile = s.profile_now();
    for plan in plans {
        let asked = s
            .develop
            .github()
            .item_state(
                &profile,
                &plan.origin.folder,
                plan.after.kind,
                plan.after.repo.as_deref(),
                plan.after.number,
            )
            .await;
        let state = match asked {
            Ok((_, state)) => state,
            Err(e) => {
                let problem = Some(crate::redact::redact(&format!("{e:#}")).0);
                set_problem(s, &plan.id, problem);
                continue;
            }
        };
        let Some(starts) = state.starts() else {
            if plan.problem.is_some() {
                set_problem(s, &plan.id, None);
            }
            continue;
        };
        // Another check, or the owner's Cancel, may have taken it meanwhile.
        let plan = match take(s, &plan.id) {
            Ok(Some(plan)) => plan,
            Ok(None) => continue,
            Err(e) => {
                s.system(
                    "warn",
                    format!("{VIA}: couldn't take a waiting plan: {e:#}"),
                );
                continue;
            }
        };
        if starts {
            start(s, &plan, state).await;
        } else {
            let why = format!("{} {}", plan.after.item(), state.how());
            not_started(s, &plan, &why, true);
        }
        changed(s);
    }
}

fn set_problem(s: &Shared, id: &str, problem: Option<String>) {
    let changed_now = update(s, |plans| {
        plans
            .iter_mut()
            .find(|p| p.id == id && p.problem != problem)
            .map(|p| p.problem = problem)
            .is_some()
    });
    if matches!(changed_now, Ok(true)) {
        changed(s);
    }
}

/// Starts waiting plan `plan`, its issue or pull request being in `state`.
async fn start(s: &AppState, plan: &WaitingPlan, state: ItemState) {
    s.agent.settle_peers().await;
    let change = Change::RunPlanAfter(plan.plan.clone(), plan.after.clone());
    let arguments = plan.after.arguments(&plan.plan);
    let item = plan.after.item();
    match crate::ui::start_plan_for(s, plan.plan.clone(), Some(VIA), Some(&plan.origin.session)) {
        Ok(started) => {
            let done = Done {
                text: format!(
                    "ran plan {}, as {item} {} (kept with run_plan_after)",
                    started.plan,
                    state.how()
                ),
                result: json!({ "plan": started.plan, "run": started.run }),
            };
            record(
                s,
                &plan.origin,
                &change,
                &arguments,
                Some(started.plan),
                &Ok(done),
            );
            let text = format!(
                "The plan you kept with run_plan_after started as plan {} (run {}): {item} {}.",
                started.plan,
                started.run,
                state.how()
            );
            tell(s, plan, EventKind::PlanStarted, &text);
        }
        Err(e) => {
            let why = format!("{item} {}, but it couldn't start: {e}", state.how());
            not_started(s, plan, &why, true);
        }
    }
}

/// Tells `plan`'s session it won't start, because of `why`; `recorded` says so in the
/// activity and the audit too.
fn not_started(s: &AppState, plan: &WaitingPlan, why: &str, recorded: bool) {
    if recorded {
        let change = Change::RunPlanAfter(plan.plan.clone(), plan.after.clone());
        let arguments = plan.after.arguments(&plan.plan);
        record(
            s,
            &plan.origin,
            &change,
            &arguments,
            None,
            &Err(anyhow!("{why}")),
        );
    }
    let text = format!(
        "The plan you kept to run once {} won't start: {why}.",
        plan.after.describe()
    );
    tell(s, plan, EventKind::PlanNotStarted, &text);
}

fn tell(s: &AppState, plan: &WaitingPlan, kind: EventKind, text: &str) {
    let key = Some(format!("after:{}", plan.id));
    follow::happened(
        s,
        std::slice::from_ref(&plan.origin.session),
        kind,
        text,
        key,
    );
}

/// Checks the waiting plans sooner: issues closed.
pub(in crate::ui) fn soon(s: &Shared) {
    s.develop.after.soon.notify_one();
}

/// Checks the waiting plans every [`INTERVAL`] (or sooner, see [`soon`]) until the agent
/// stops.
pub(in crate::ui) fn watch(s: &AppState) {
    let shared = Arc::downgrade(s);
    let interval = *s.develop.after.interval.get().unwrap_or(&INTERVAL);
    let (soon, agent) = (s.develop.after.soon.clone(), s.agent.clone());
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = agent.wait_stopped() => return,
                () = tokio::time::sleep(interval) => {}
                () = soon.notified() => {}
            }
            let Some(s) = shared.upgrade() else { return };
            check(&s).await;
        }
    });
}

/// `GET /api/develop/waiting`: the plans waiting for an issue or pull request, oldest first.
pub(in crate::ui) async fn list(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let plans = load(&s).map_err(internal)?;
    let waiting: Vec<Value> = plans.iter().map(WaitingPlan::view).collect();
    Ok(Json(json!({ "waiting": waiting })))
}

/// `DELETE /api/develop/waiting/{id}`: the owner cancels a waiting plan; its session hears so.
pub(in crate::ui) async fn cancel(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let plan = take(&s, &id).map_err(internal)?.ok_or_else(|| {
        (
            axum::http::StatusCode::NOT_FOUND,
            Json(json!({ "error": "there is no such waiting plan" })),
        )
    })?;
    s.system(
        "task",
        format!(
            "Cancelled the plan waiting for {} (lead session \"{}\")",
            plan.after.item(),
            plan.origin.title
        ),
    );
    not_started(&s, &plan, "the owner cancelled it", false);
    changed(&s);
    Ok(Json(json!({ "cancelled": id })))
}
