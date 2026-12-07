//! Local web UI (`proofkin --name me --ui`): a single-page app served on
//! 127.0.0.1 only (or, in a container, on the address --ui-listen names, behind a reverse
//! proxy), guarded by a random access token and a Host check, with live
//! updates over Server-Sent Events.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use axum::body::Bytes;
use axum::extract::{Path, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use futures_util::Stream;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::AbortHandle;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;

use crate::agent::{Agent, Event, Network, PeerInfo};
use crate::audit::{AuditLog, MergeHoldFrom, Outcome};
use crate::keep_awake::{SleepWarnings, Snapshot};
use crate::llm::{Access, Executor, LlmTask, Provider, TaskContext, Usage};
use crate::plan::{ANY_SQUAD, AvailabilityStep, Plan, RunCancellation, SquadStore, StepState};
use crate::profile::{KeepAwake, Profile, validate_name};
use crate::runs::RunRecord;
use crate::tracker::{self, Slot, Tracker, TrackerConfig, WaitingRun};
use crate::trust::{
    DefaultGrant, M365Grant, SHELL_CONSENT, Ticket, TrustStore, TrustedPeer, needs_shell_consent,
};
use crate::workiq::notice::Notifier;

mod capacity;
mod chat;
mod checks;
mod connect;
mod develop;
mod factory;
mod github_sign_in;
pub mod hosts;
mod ideas;
mod invites;
mod models;
mod proxy;
mod releases;
mod repo_skill;
mod retro;
mod sessions;
mod sharing;
mod standin;
mod start;
mod tools;
mod tunnel;
mod workers;
mod workiq;

pub use sessions::sign_out_sessions;
pub use tunnel::{TunnelAction, tunnel_command};

const INDEX_HTML: &str = include_str!("../ui/index.html");
const APP_CSS: &str = include_str!("../ui/app.css");
const APP_JS: &str = include_str!("../ui/app.js");
const TOOLS_JS: &str = include_str!("../ui/tools.js");
const PLAN_TEXT_JS: &str = include_str!("../ui/plan-text.js");
const PLAN_COLORS_JS: &str = include_str!("../ui/plan-colors.js");
const PLAN_SUGGEST_JS: &str = include_str!("../ui/plan-suggest.js");
const PLAN_TREE_JS: &str = include_str!("../ui/plan-tree.js");
const PLAN_GRAPH_JS: &str = include_str!("../ui/plan-graph.js");
const PLAN_DESIGNER_JS: &str = include_str!("../ui/plan-designer.js");
const CHAT_AUDIENCE_JS: &str = include_str!("../ui/chat-audience.js");
const MARKDOWN_JS: &str = include_str!("../ui/markdown.js");
const MD_PREVIEW_JS: &str = include_str!("../ui/md-preview.js");
const MODELS_JS: &str = include_str!("../ui/models.js");
const BRANCHES_JS: &str = include_str!("../ui/branches.js");
const RESUME_JS: &str = include_str!("../ui/resume.js");
const TASK_CLEAR_JS: &str = include_str!("../ui/task-clear.js");
const PLAN_FAMILY_JS: &str = include_str!("../ui/plan-family.js");
const M365_JS: &str = include_str!("../ui/m365.js");
const LINK_JS: &str = include_str!("../ui/link.js");
const MENU_JS: &str = include_str!("../ui/menu.js");
const AVATARS_JS: &str = include_str!("../ui/avatars.js");
const LAYOUT_JS: &str = include_str!("../ui/layout.js");
const PLAN_BUILDER_JS: &str = include_str!("../ui/plan-builder.js");
const WORKERS_JS: &str = include_str!("../ui/workers.js");
const CONNECT_JS: &str = include_str!("../ui/connect.js");
const STANDIN_JS: &str = include_str!("../ui/standin.js");
const SETTINGS_JS: &str = include_str!("../ui/settings.js");
const START_JS: &str = include_str!("../ui/start.js");
const DEVELOP_JS: &str = include_str!("../ui/develop.js");
const FACTORY_JS: &str = include_str!("../ui/factory.js");
const FACTORY_SHARE_JS: &str = include_str!("../ui/factory-share.js");
const TUNNEL_JS: &str = include_str!("../ui/tunnel.js");
const DOCS_JS: &str = include_str!("../ui/docs.js");
const IDEA_JS: &str = include_str!("../ui/idea.js");
const REPO_SKILL_JS: &str = include_str!("../ui/repo-skill.js");
/// The Documents view's reader and Mermaid, served only to the documents sandbox (see
/// [`crate::docs`]).
const DOCS_READER_JS: &str = include_str!("../ui/docs-reader.js");
const DOCS_READER_CSS: &str = include_str!("../ui/docs-reader.css");
const MERMAID_JS: &str = include_str!("../vendor/mermaid/mermaid.min.js");
const FEED_LIMIT: usize = 500;
/// Most tasks kept for the page (and for other agents' lookups), besides running ones:
/// the oldest finished ones go first, failed ones last, a plan's steps together once the
/// plan has ended (see [`prune_tasks`]).
const TASK_LIMIT: usize = 500;
/// The latest tasks kept in `tasks.json` across restarts, and how much of each output.
const KEPT_TASKS: usize = 200;
const KEPT_OUTPUT: usize = 32_000;
/// Why a task that was running when the agent stopped shows as cancelled.
const STOPPED: &str = "The agent stopped before this finished.";
/// What the UI shows about this agent besides live state.
pub struct UiInfo {
    pub profile: Profile,
    pub network: Network,
    pub serving: bool,
    pub access: Access,
    pub workspace: PathBuf,
    pub providers: Vec<Provider>,
    pub accounts: Vec<(Provider, String)>,
    /// Starts and stops this profile's digital workers (none for a digital worker,
    /// which can't own workers).
    pub workers: Option<Arc<crate::workers::Supervisor>>,
}

#[derive(Debug, Clone, Serialize)]
struct TaskView {
    id: u64,
    provider: Provider,
    /// The model that did the work, as its provider (or peer) said.
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    /// What the work used, as its provider (or peer) reported it.
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<Usage>,
    prompt: String,
    target: String,
    status: &'static str,
    output: Option<String>,
    started_ms: u128,
    finished_ms: Option<u128>,
    /// For plan steps: the plan, the step id and the steps it waits for.
    #[serde(skip_serializing_if = "Option::is_none")]
    plan: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    step: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    after: Vec<String>,
    /// An approval step (a person signs off) rather than an LLM task.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    approval: bool,
    #[serde(skip)]
    owner_approval: bool,
    /// A team step: its lead hands the work down to its own team (it runs no model).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    team_step: bool,
    /// An availability step names the peer it controls in `target`.
    #[serde(skip_serializing_if = "Option::is_none")]
    availability: Option<AvailabilityStep>,
    /// A pull request step: its peer opens the pull request with the work before it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pull_request: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pull: Option<crate::pulls::retry::PullRef>,
    /// A question or `@workiq` step answered by Microsoft 365 through Work IQ.
    /// No provider or peer answers it (`target` is `workiq` or `workiq:<agent id>`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    workiq: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    workiq_ask: Option<chat::WorkIqAnswer>,
    /// For peers' results: "verified" (signed by the peer for this output) or "unverified".
    #[serde(skip_serializing_if = "Option::is_none")]
    evidence: Option<&'static str>,
    /// The sandboxed preview of what the task created (a UX prototype, or a review
    /// pack of decks and design documents), and which of the two it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    preview_label: Option<&'static str>,
    /// Started by another agent ("MCP" or "A2A"), not in this UI.
    #[serde(skip_serializing_if = "Option::is_none")]
    via: Option<&'static str>,
    /// The evidence run that keeps what proves it: its plan's run, or, for a task on
    /// its own, the run made of it when it asked for checks or its peer committed work.
    #[serde(skip_serializing_if = "Option::is_none")]
    run: Option<String>,
    /// What its peer last said it is doing, while it runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    progress: Option<crate::protocol::Progress>,
    /// When it began waiting for what `progress` says it waits for (by this agent's clock).
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting_since_ms: Option<u128>,
    /// For a pull request step: the report of its latest maintenance round, while it runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    last_round: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    redo: Option<RedoView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    approval_wait: Option<ApprovalWait>,
    /// For a team step: the lead's team run and its steps, once it has ended.
    #[serde(skip_serializing_if = "Option::is_none")]
    team: Option<TeamView>,
    /// For a step of a team run this agent leads: the peer whose team step it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    for_peer: Option<String>,
    /// For a tracked plan step: its issue, and its run's (see [`crate::tracker`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    issue: Option<crate::tracker::IssueRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan_issue: Option<crate::tracker::IssueRef>,
    /// For a task given to a squad: the squad (`target` is the member that has it).
    #[serde(skip_serializing_if = "Option::is_none")]
    squad: Option<String>,
    /// For a squad step that checks another step's work: that it ran on the peer that made
    /// the work, as no other member could (see [`crate::plan::StepState::note`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    /// For a step of a run that resumes a stopped one: that run (see [`crate::resume`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    resumes: Option<String>,
    /// For a plan step: what its node in the plan's graph shows beyond its card.
    #[serde(skip_serializing_if = "StepShape::is_empty")]
    shape: StepShape,
    /// For a step of a running plan: whether its owner paused the plan or the step (#1035).
    #[serde(skip_serializing_if = "StepPauses::is_empty")]
    paused: StepPauses,
}

/// A plan step's pauses as its card shows them: who paused its plan, and the step itself,
/// and when (see [`crate::plan::Paused`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
struct StepPauses {
    #[serde(skip_serializing_if = "Option::is_none")]
    plan: Option<PauseView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    step: Option<PauseView>,
    /// Who held its pull request's merge, and when (#1125).
    #[serde(skip_serializing_if = "Option::is_none")]
    merge: Option<PauseView>,
    /// What the plan's `wait:` lines still hold it for (#1094).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    waits: Vec<crate::plan::WaitOn>,
    /// The running plans and open pull requests that touch the plan's files (#1094).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    overlaps: Vec<crate::plan::Overlap>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct PauseView {
    by: String,
    at_ms: u128,
}

impl From<&crate::plan::Pause> for PauseView {
    fn from(pause: &crate::plan::Pause) -> Self {
        Self {
            by: pause.by.clone(),
            at_ms: u128::from(pause.at) * 1000,
        }
    }
}

impl StepPauses {
    fn of(paused: &crate::plan::Paused, step: &str) -> Self {
        Self {
            plan: paused.plan.as_ref().map(PauseView::from),
            step: paused.steps.get(step).map(PauseView::from),
            merge: paused.merge_holds.get(step).map(PauseView::from),
            waits: paused.waits.clone(),
            overlaps: paused.overlaps.clone(),
        }
    }

    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// What a plan step's node in the page's graph (ui/plan-graph.js) shows beyond its card:
/// the step whose work it applies, the checks it asks for and the model it asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct StepShape {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    apply: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    checks: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    /// The step works on an issue its plan names (`issue=#N`): the plan's own issue, which
    /// its card shows apart from the plan record kept from `track:` (#1171).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    named_issue: bool,
    /// For a step of a plan in a project of several repositories (#1158): the project, and
    /// the repository its folder is linked to, by which the plan card groups its pull
    /// requests in the order they merge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repo: Option<String>,
}

impl StepShape {
    /// Plan step `step`'s; `plan_model` is the model its plan asks for (`model:`), which a
    /// step that runs a model and names none of its own uses.
    fn of(step: &crate::plan::Step, plan_model: Option<&str>) -> Self {
        Self {
            apply: step.apply.clone(),
            checks: step.checks.clone(),
            model: step
                .model
                .clone()
                .or_else(|| plan_model.filter(|_| step.runs_model()).map(str::to_owned)),
            named_issue: step.issue.is_some(),
            project: None,
            repo: None,
        }
    }

    /// Step `step` of `plan`'s, with the project the plan is in and the repository `repos`
    /// says the step works in (see [`project_repos`]).
    fn in_plan(step: &crate::plan::Step, plan: &Plan, repos: &BTreeMap<String, String>) -> Self {
        Self {
            project: plan.project.clone(),
            repo: repos.get(&step.id).cloned(),
            ..Self::of(step, plan.model.as_deref())
        }
    }

    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The repository each step of `plan` works in, when the plan is in a project of several
/// repositories (see [`crate::project::plan_repos`]); empty otherwise.
fn project_repos(s: &Shared, plan: &Plan) -> BTreeMap<String, String> {
    if plan.project.is_none() {
        return BTreeMap::new();
    }
    let squads = s.squads.lock().unwrap().clone();
    crate::project::plan_repos(plan, &s.agent.peers(), &squads)
}

/// The review that sent a step's earlier result back, independent of its live progress.
#[derive(Debug, Clone, Serialize)]
struct RedoView {
    signoff: String,
    signoff_task: u64,
    note: String,
    round: u32,
    allowed: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ApprovalWait {
    Answer { owner: bool },
    Redo { text: String },
}

/// A team step's team run as the page shows it.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct TeamView {
    run: String,
    lead: String,
    verdict: String,
    passed: bool,
    steps: Vec<crate::protocol::SubStep>,
}

impl TeamView {
    /// The team run in `evidence`, if it carries one.
    fn of(evidence: Option<&crate::evidence::Evidence>) -> Option<Self> {
        let run = evidence?.team.as_ref()?;
        Some(Self {
            run: run.id.clone(),
            lead: run.boss.clone(),
            verdict: run.team_verdict(),
            passed: run.passed(),
            steps: crate::team::run_steps(run),
        })
    }
}

impl TaskView {
    fn finished(&self) -> bool {
        !matches!(self.status, "running" | "waiting")
    }

    fn clear_review(&mut self) {
        self.approval_wait = None;
        if self.redo.take().is_some() {
            self.evidence = None;
        }
    }
}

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
        }
    }
}

/// The tasks kept from before the agent last stopped (none if there are none or the
/// file can't be read), how many of them it stopped, and the next ID it kept.
fn load_tasks(path: &std::path::Path) -> (Vec<TaskView>, usize, u64) {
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
fn first_task_id(profile: &Profile, tasks: &[TaskView], kept: u64) -> u64 {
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

#[derive(Default, PartialEq, Eq)]
struct PeerListing {
    private_chat: HashSet<iroh::EndpointId>,
    ignored: HashSet<String>,
    upgrade_grants: HashSet<iroh::EndpointId>,
    control_grants: HashSet<iroh::EndpointId>,
    /// What each control grant covers, for those that don't cover everything.
    control_scopes: HashMap<iroh::EndpointId, crate::protocol::ControlScope>,
    /// When the usage file last changed, and the day it counts as today: the card shows
    /// again what peers' tasks used of this agent's accounts when either does (#1212).
    usage_stamp: (Option<std::time::SystemTime>, String),
}

impl PeerListing {
    fn prune_ignored_refusals(&self, feed: &mut VecDeque<Value>) {
        if !self.ignored.is_empty() {
            // Only refusal notices have a `peer` field.
            feed.retain(|item| {
                item["peer"]
                    .as_str()
                    .is_none_or(|id| !self.ignored.contains(id))
            });
        }
    }
}

/// What a peer's tasks used of this agent's accounts today, this month and in the last 7
/// days, and the caps its owner set on it (#1212).
fn peer_usage_json(
    requester: Option<&crate::peer_usage::Requester>,
    today: chrono::NaiveDate,
) -> Value {
    let none = crate::peer_usage::Requester::default();
    let requester = requester.unwrap_or(&none);
    json!({
        "today": requester.on(today).describe(),
        "month": requester.month_to(today).describe(),
        "week": requester.week_to(today).describe(),
        "caps": requester.caps,
        "caps_text": requester.caps.describe(),
    })
}

struct Shared {
    agent: Agent,
    trust_edits: Mutex<()>,
    listed_peers: Mutex<PeerListing>,
    can_invite: bool,
    info: UiInfo,
    executor: Option<Arc<dyn Executor>>,
    token: String,
    port: AtomicU16,
    feed: Mutex<VecDeque<Value>>,
    next_feed_id: AtomicU64,
    private_chat: Mutex<chat::History>,
    /// Owned by a running Microsoft 365 ask until it ends, so asks don't race the history.
    workiq_chat: Arc<tokio::sync::Mutex<chat::WorkIqConversations>>,
    tasks: Mutex<Vec<TaskView>>,
    /// How to cancel each running task, for `DELETE /api/tasks/{id}`.
    running: Mutex<HashMap<u64, TaskControl>>,
    /// How to pause and resume each running plan and its steps, by plan ID (#1035).
    plans: Mutex<HashMap<u64, PlanControl>>,
    next_task_id: AtomicU64,
    squads: Mutex<SquadStore>,
    tx: broadcast::Sender<String>,
    event_seq: Mutex<u64>,
    previews: crate::preview::Previews,
    scheduler: std::sync::OnceLock<crate::schedule::Scheduler>,
    staging: tools::Staging,
    /// Fires whenever a task changes (for waiting on one to finish).
    changed: tokio::sync::Notify,
    /// Fires whenever the tasks change, for saving them (see [`keep_tasks`]).
    unsaved: tokio::sync::Notify,
    /// Other agents connected over MCP and A2A: their token and the work they started.
    connect: connect::Connect,
    /// Team runs this agent leads for peers' team steps, by (peer, its task id): the
    /// run's id and the task ids of its steps here.
    team_runs: Mutex<TeamRuns>,
    /// Started with --ui-port: the address other agents use stays the same.
    fixed_port: bool,
    /// Listens on an address besides loopback (--ui-listen, in a container): then only a
    /// request from a loopback address can be this computer's (see [`from_this_computer`]).
    listens_wide: bool,
    /// Where imports search Microsoft 365, if not Work IQ's hosted service.
    work: Option<Arc<dyn crate::workiq::context::WorkContext>>,
    /// GitHub CLI sign-ins run for the user: granting a scope, signing in an account.
    gh: Arc<crate::gh_auth::Flows>,
    /// Serializes the check and checkpoint when starting a run that resumes a stopped one.
    resume_start: Mutex<()>,
    auto_resumes: std::sync::OnceLock<crate::resume::automatic::Retrier>,
    /// The agent factory's evaluation that runs, by its id, to cancel it (see
    /// [`factory::cancel`]).
    evaluations: Mutex<HashMap<String, AbortHandle>>,
    /// What squads learned about their members' checks from the evidence runs, for the
    /// Squads card (see [`CheckTimes`]).
    check_times: Mutex<CheckTimes>,
    /// The run links and pending automatic resumes `GET /api/state` and `GET /api/runs`
    /// answer, kept until runs or the automatic resumes' tickets change (see [`RunLists`]).
    run_lists: RunLists,
    /// Host names the web UI also answers and how tabs sign in at them, as the profile last
    /// said (see [`hosts`]).
    ui_hosts: Mutex<hosts::Settings>,
    /// The tabs' sessions (see [`sessions`]).
    auth: Arc<sessions::Auth>,
    /// GitHub sign-ins that wait for their codes (see [`github_sign_in`]).
    github_sign_ins: github_sign_in::SignIns,
    /// The forwarded hosts the feed said a rewritten request came for (see [`proxy`]).
    proxy_refusals: Mutex<HashSet<String>>,
    /// Lead sessions' running turns and their tools (see [`develop`]).
    develop: develop::Leads,
    /// The private Dev Tunnel to the web UI: hosted, checked (see [`tunnel`]).
    tunnel: tunnel::Tunnel,
    /// The flows from an idea (#1047, see [`ideas`]).
    ideas: crate::idea::Ideas,
    /// The boss's capacity reviews and its latest proposal for each peer (#1114, see
    /// [`capacity`]).
    capacity: capacity::Reviews,
}

#[derive(Clone)]
enum TaskControl {
    Standalone(AbortHandle),
    Plan {
        cancellation: RunCancellation,
        saved: watch::Receiver<Option<Result<PlanEnd, String>>>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlanEnd {
    Finished,
    Cancelled,
}

/// A plan running here: the plan as it runs, its pauses, moves and steps' task IDs (see
/// [`pause_plan`] and [`move_plan_step`]), and what other plans' waits and overlap warnings
/// see of it (#1094).
#[derive(Clone)]
struct PlanControl {
    pauses: crate::plan::RunPauses,
    moves: crate::plan::RunMoves,
    plan: Arc<Plan>,
    steps: HashMap<String, u64>,
    run: String,
    resumes: Option<String>,
    title: String,
    repo: Option<String>,
    /// The files its steps changed, by step, once they have a commit (#1171): they replace
    /// what the steps' text (in `written`, the plan as written) names in its overlap warnings
    /// and other plans'.
    changed: Arc<Mutex<crate::plan::waits::ChangedFiles>>,
    written: Arc<Plan>,
    waits_for: Vec<u64>,
    /// The plans' tracker repository its `wait: #N` lines name issues of.
    wait_repo: Option<String>,
}

type AppState = Arc<Shared>;
type ApiError = (StatusCode, Json<Value>);
/// Team runs this agent leads, by (peer, its task id): the run's id, and the task id
/// here of each of its steps.
type TeamRuns = HashMap<(String, u64), (String, HashMap<String, u64>)>;

/// The profile's evidence runs as squads learn from them (see [`crate::plan::choose_peer`]),
/// and when they were last read: they are read again a minute later, or once a run is saved.
#[derive(Default)]
struct CheckTimes {
    read: Option<std::time::Instant>,
    history: crate::check_history::CheckHistory,
}

impl CheckTimes {
    const FRESH: Duration = Duration::from_secs(60);

    /// The history, read again from `runs_dir` if it is older than [`Self::FRESH`].
    fn now(&mut self, runs_dir: &std::path::Path) -> &crate::check_history::CheckHistory {
        if self.read.is_none_or(|at| at.elapsed() >= Self::FRESH) {
            self.history.refresh(runs_dir, crate::runs::unix_now());
            self.read = Some(std::time::Instant::now());
        }
        &self.history
    }
}

/// Each run that resumes another or is resumed (see [`run_links`]) and the automatic resumes
/// the boss still means to make (see [`crate::resume::automatic::waiting`]), as
/// `GET /api/state` and `GET /api/runs` answer them. Read from the runs once and kept, they
/// are read again only after [`Shared::runs_changed`] or a ticket made or cleared says they
/// changed: a request reads no run record when nothing changed.
#[derive(Default)]
struct RunLists {
    kept: Mutex<KeptRunLists>,
    /// How many times the lists were read from the runs.
    reads: AtomicU64,
}

#[derive(Default)]
struct KeptRunLists {
    /// Counts the changes, so lists read while one happened aren't kept.
    changes: u64,
    lists: Option<Arc<ReadRunLists>>,
}

struct ReadRunLists {
    links: Vec<crate::runs::RunLinks>,
    /// With automatic resumes on: the owner's setting is read on each answer.
    auto_resumes: Vec<crate::resume::automatic::PendingResume>,
}

impl RunLists {
    /// The lists kept, or read from `profile`'s runs if a change came since.
    fn now(&self, profile: &Profile) -> Arc<ReadRunLists> {
        let changes = {
            let kept = self.kept.lock().unwrap();
            if let Some(lists) = &kept.lists {
                return lists.clone();
            }
            kept.changes
        };
        self.reads.fetch_add(1, Ordering::Relaxed);
        let links = run_links(profile);
        let auto_resumes = crate::resume::automatic::waiting_if_on(profile, &links);
        let lists = Arc::new(ReadRunLists {
            links,
            auto_resumes,
        });
        let mut kept = self.kept.lock().unwrap();
        if kept.changes == changes {
            kept.lists = Some(lists.clone());
        }
        lists
    }

    /// Runs or tickets changed: the next answer reads the lists again.
    fn changed(&self) {
        let mut kept = self.kept.lock().unwrap();
        kept.changes += 1;
        kept.lists = None;
    }
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn bad_request(msg: impl ToString) -> ApiError {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": msg.to_string() })),
    )
}

impl Shared {
    fn send(&self, mut msg: Value) {
        // Sequence assignment and publication must happen in the same order.
        let mut seq = self.event_seq.lock().unwrap();
        *seq += 1;
        msg["seq"] = json!(*seq);
        let _ = self.tx.send(msg.to_string());
    }

    /// The profile as its files say now: sign-ins made while the agent runs (Work IQ, GitHub)
    /// included. Its folders are the same; when its settings can't be read, as it started.
    fn profile_now(&self) -> crate::profile::Profile {
        self.info
            .profile
            .reload()
            .unwrap_or_else(|_| self.info.profile.clone())
    }

    fn push_feed(&self, item: Value) {
        self.push_feed_at(item, now_ms());
    }

    fn upgrade_feed(&self, activity: crate::agent::UpgradeActivity) {
        self.push_feed_at(
            json!({
                "kind": "system", "level": if activity.warn { "warn" } else { "info" },
                "text": activity.text,
            }),
            activity.at,
        );
    }

    fn push_feed_at(&self, mut item: Value, at: u128) {
        item["id"] = json!(self.next_feed_id.fetch_add(1, Ordering::Relaxed));
        item["ts"] = json!(at);
        {
            let mut feed = self.feed.lock().unwrap();
            feed.push_back(item.clone());
            while feed.len() > FEED_LIMIT {
                feed.pop_front();
            }
        }
        self.send(json!({ "type": "feed", "item": item }));
    }

    fn system(&self, level: &str, text: impl Into<String>) {
        self.push_feed(json!({ "kind": "system", "level": level, "text": text.into() }));
    }

    fn peer_listing(&self) -> PeerListing {
        // The CLI changes these saved settings without reloading the live allowlist.
        let saved = self.info.profile.trust().unwrap_or_else(|error| {
            eprintln!("could not read saved peer settings, using the live allowlist: {error:#}");
            self.agent.trusted()
        });
        // A peer paused until it proves its GitHub account again shows the grants its owner
        // gave it, which it gets back then.
        let owners: Vec<crate::trust::TrustedPeer> = saved
            .peers
            .iter()
            .filter_map(|p| saved.unheld(&p.id))
            .collect();
        PeerListing {
            private_chat: self.agent.private_chat_peers(),
            ignored: saved.ignored.iter().map(ToString::to_string).collect(),
            upgrade_grants: owners
                .iter()
                .filter(|p| p.can_upgrade)
                .map(|p| p.id)
                .collect(),
            control_grants: owners
                .iter()
                .filter(|p| p.can_control)
                .map(|p| p.id)
                .collect(),
            control_scopes: saved
                .peers
                .iter()
                .map(|p| (p.id, saved.control_scope(&p.id)))
                .filter(|(_, scope)| !scope.is_all())
                .collect(),
            usage_stamp: (
                std::fs::metadata(self.info.profile.peer_usage_path())
                    .and_then(|meta| meta.modified())
                    .ok(),
                crate::peer_usage::day_key(crate::peer_usage::today()),
            ),
        }
    }

    fn peers_json(&self, listing: &PeerListing) -> Value {
        let peers = self.agent.peers();
        let exact_effort = self.agent.exact_effort_peers();
        let chat_context = self.agent.chat_context_peers();
        let chat_workiq = self.agent.chat_workiq_peers();
        let check_runs = self.agent.check_run_peers();
        let upgrade_waits = self.agent.upgrade_waits();
        let reviewing = self.agent.review_peers();
        let mut peers_json: Vec<Value> = peers
            .iter()
            .map(|p| {
                // The repositories whose pull requests it reviews for this agent (#1127).
                let reviews: Vec<Value> = reviewing
                    .iter()
                    .filter(|(id, _, _)| *id == p.id)
                    .flat_map(|(_, _, infos)| infos)
                    .map(|info| {
                        json!({
                            "host": info.host,
                            "repo": info.repo,
                            "engine": info.engine_label(),
                            "model": info.model,
                            "login": info.login,
                            "label": info.label(),
                            "checks": info.checks,
                            // Whether it approves them for this agent too (#1128), or only
                            // comments its automatic decisions (#1209).
                            "approve": info.approve_mode().as_str(),
                            "comment_only": info.comment_only,
                        })
                    })
                    .collect();
                // Its folders whose Rust toolchain will fail their Cargo checks, and why; then
                // those where a tool their checks need is missing or too old, with the fix.
                let toolchain_warnings: Vec<Value> = p
                    .shares
                    .iter()
                    .flat_map(|s| {
                        s.tool_warnings()
                            .into_iter()
                            .map(move |text| json!({ "share": s.name, "text": text }))
                    })
                    .collect();
                // Its folders whose repository GitHub refuses its account (SSO, IP allow
                // list, enterprise boundary, no write access), in its words (#1205).
                let github_warnings: Vec<Value> = p
                    .shares
                    .iter()
                    .filter_map(|s| {
                        let check = s.github_check.as_ref()?;
                        Some(json!({
                            "share": s.name,
                            "text": check.warning()?,
                            "policy": check.policy,
                        }))
                    })
                    .collect();
                // The upgrade request it accepted and hasn't finished: since when, and
                // whether it drains (no new squad or #any steps) with this boss's steps left.
                let upgrade_wait = upgrade_waits.get(&p.id).map(|wait| {
                    json!({
                        "version": wait.version,
                        "since_ms": wait.since.saturating_mul(1000),
                        "draining": wait.draining,
                        "now": wait.now,
                        "installing": wait.installing,
                        "steps_left": self.agent.pending_steps_to(p.id),
                    })
                });
                json!({
                    "id": p.id.to_string(),
                    "short": p.id.fmt_short().to_string(),
                    "name": p.name,
                    "version": p.version,
                    "older_than_boss": p.older_than(self.agent.version()),
                    "can_upgrade": self.agent.peer_can_upgrade(p.id),
                    "upgrade_requests": p.takes_upgrade_requests(),
                    "upgrade_to": self.agent.version(),
                    "upgrade_status": self.agent.peer_upgrade_status(p.id),
                    "upgrade_wait": upgrade_wait,
                    "private_chat": listing.private_chat.contains(&p.id),
                    "exact_effort": exact_effort.contains(&p.id),
                    "chat_context": chat_context.contains(&p.id),
                    "chat_workiq": chat_context.contains(&p.id) && chat_workiq.contains(&p.id),
                    // It runs its folders' checks on demand (Run checks…).
                    "check_runs": check_runs.contains(&p.id),
                    "capabilities": p.capabilities,
                    "owner": p.owner,
                    "role": p.role,
                    // For a deployed factory agent: the release it runs (name@version).
                    "agent": p.agent,
                    "shares": p.shares,
                    "reviews": reviews,
                    "toolchain_warnings": toolchain_warnings,
                    "github_warnings": github_warnings,
                    // How busy it says it is, with this agent's tasks there right now.
                    "load": p.load,
                    "paused": p.paused,
                    "can_control": p.can_control,
                    // What its control grant covers: its availability, its limits or both.
                    "control_scope": p.control_scope,
                    "availability": p.availability,
                    "machine": p.machine,
                    "mine": self.agent.pending_to(p.id),
                    // Its providers' default models and the ones tasks may ask for, and
                    // the models its accounts offer that they may (with their efforts).
                    "models": p.models,
                    "offers": p.offers,
                })
            })
            .collect();
        let allowlist = self.agent.trusted();
        let owners = crate::trust::Own::of(&self.info.profile);
        // What each peer's tasks used of this agent's accounts, and its caps (#1212).
        let usage = crate::peer_usage::Ledger::load(&self.info.profile.peer_usage_path())
            .unwrap_or_default();
        let today = crate::peer_usage::today();
        let trusted: Vec<Value> = allowlist
            .peers
            .iter()
            .map(|entry| {
                // A peer paused until it proves its GitHub account again shows the grants its
                // owner gave it (Change… edits them); `hold` says why it has none now.
                let t = allowlist.unheld(&entry.id).unwrap_or_else(|| entry.clone());
                let hold = allowlist
                    .hold_of(&t.id)
                    .map(|hold| json!({ "reason": hold.reason, "since_ms": hold.since_ms }));
                json!({
                    "id": t.id.to_string(),
                    "short": t.id.fmt_short().to_string(),
                    "name": t.name,
                    "can_delegate": t.can_delegate,
                    "tasks_per_hour": t.tasks_per_hour,
                    "usage": peer_usage_json(usage.requester(&t.id), today),
                    "access": t.access,
                    "shares": t.shares,
                    "m365": t.m365,
                    "own": t.own,
                    // The GitHub login typed for it: only shown, and flagged when it isn't
                    // the account it proved (`proven`: host, login, proven_ms), which pull
                    // request steps ask.
                    "github": t.github,
                    "proven": allowlist.proven_account(&t.id),
                    "github_flagged": allowlist.typed_disagrees(&t.id),
                    // It proved one of the owner's own accounts, which makes it the owner's
                    // own unless marked as another person's (see `TrustStore::owns`).
                    "owners_own": allowlist.owns(&owners, &t.id)
                        && allowlist.proved_own_account(&owners, &t.id),
                    "hold": hold,
                    "paused": t.paused,
                    "can_upgrade": listing.upgrade_grants.contains(&t.id),
                    "can_control": listing.control_grants.contains(&t.id),
                    "control_scope": listing
                        .control_scopes
                        .get(&t.id)
                        .copied()
                        .unwrap_or_default(),
                    "connected": peers.iter().any(|p| p.id == t.id),
                    // Another person's machine, which gets least privilege by default.
                    "other_person": allowlist.is_other_person(&t.id),
                    // Another person's peer the owner shares this machine's readings with.
                    "machine_readings": allowlist.machine_readings.contains(&t.id),
                })
            })
            .collect();
        let saved = self.squads.lock().unwrap();
        let mut times = self.check_times.lock().unwrap();
        let history = times.now(&self.info.profile.runs_dir());
        // What each check typically costs each peer, by folder, and what an older peer, or one
        // that withholds its machine's readings (#1214), leaves out of its machine report
        // (issue #1112).
        for (entry, peer) in peers_json.iter_mut().zip(&peers) {
            let note = if peer.load.is_some_and(|load| load.machine_withheld) {
                Some(crate::telemetry::WITHHELD_NOTE.to_owned())
            } else {
                crate::telemetry::upgrade_note(peer.version.as_deref())
            };
            entry["check_costs"] = json!(history.costs(&peer.name));
            entry["telemetry_note"] = json!(note);
            entry["capacity_proposal"] = self.capacity.shown(&peer.name);
        }
        let listed = |names: &[&str]| -> Vec<Value> {
            names
                .iter()
                .map(|&m| {
                    let mut member =
                        json!({ "name": m, "online": peers.iter().any(|p| p.name == m) });
                    if allowlist.get_by_name(m).is_some_and(|p| p.paused) {
                        member["paused"] = json!(true);
                    }
                    // How long its checks typically take, once an evidence run says.
                    if let Some(line) = history.summary(m) {
                        member["checks"] = json!(line);
                    }
                    member
                })
                .collect()
        };
        let mut squads: Vec<Value> = Vec::new();
        // The built-in `#any` first: every peer on the allowlist (unless a squad of the
        // same name, saved before it was built in, hides it).
        if saved.is_any(ANY_SQUAD) {
            let mut names: Vec<&str> = allowlist.peers.iter().map(|t| t.name.as_str()).collect();
            names.sort_unstable();
            names.dedup();
            let members = listed(&names);
            squads.push(json!({ "name": ANY_SQUAD, "built_in": true, "members": members }));
        }
        for s in &saved.squads {
            let names: Vec<&str> = s.members.iter().map(String::as_str).collect();
            squads.push(json!({ "name": s.name, "members": listed(&names) }));
        }
        json!({
            "peers": peers_json,
            "trusted": trusted,
            "ignored": listing.ignored,
            "squads": squads,
            "projects": self.projects_json(&peers),
            // The last hour of each peer's machine, by machine ID, oldest first.
            "machine_history": self.agent.machine_history(),
            "now_ms": crate::check_history::now_ms(),
        })
    }

    fn broadcast_peers(&self) {
        self.publish_peers(false);
    }

    /// The profile's projects of several repositories (see [`crate::project`]): each one's
    /// repositories in the order their changes land, with the folders of connected `peers`
    /// linked to each, and its tracker.
    fn projects_json(&self, peers: &[PeerInfo]) -> Value {
        let store = crate::project::ProjectStore::load(&self.info.profile.projects_path())
            .unwrap_or_default();
        store
            .projects
            .iter()
            .map(|project| {
                let repos: Vec<Value> = project
                    .repos
                    .iter()
                    .map(|repo| {
                        let folders = crate::project::folders_of(repo, peers);
                        json!({ "repo": repo, "folders": folders })
                    })
                    .collect();
                json!({ "name": project.name, "tracker": project.tracker, "repos": repos })
            })
            .collect()
    }

    /// An evidence run was saved: pages list it, and the Squads card says again how long
    /// the members' checks take.
    fn runs_changed(&self) {
        self.run_lists.changed();
        self.check_times.lock().unwrap().read = None;
        self.send(json!({ "type": "runs" }));
        self.broadcast_peers();
    }

    /// The run links and the pending automatic resumes (see [`RunLists`]), as `profile`'s
    /// settings now leave them.
    fn run_lists(&self, profile: &Profile) -> (Value, Value) {
        let lists = self.run_lists.now(profile);
        let auto_resumes = if profile.config.auto_resume_off {
            json!([])
        } else {
            json!(lists.auto_resumes)
        };
        (json!(lists.links), auto_resumes)
    }

    fn publish_peers(&self, changed_only: bool) {
        let mut listed = self.listed_peers.lock().unwrap();
        let listing = self.peer_listing();
        if changed_only && *listed == listing {
            return;
        }
        listing.prune_ignored_refusals(&mut self.feed.lock().unwrap());
        let mut msg = self.peers_json(&listing);
        msg["type"] = json!("peers");
        self.send(msg);
        *listed = listing;
    }

    /// This agent changed (e.g. its models): pages show it again.
    fn broadcast_me(&self) {
        self.send(json!({ "type": "me", "me": self.me_json() }));
    }

    fn me_json(&self) -> Value {
        let addr = self.agent.addr();
        let ticket = Ticket {
            name: self.info.profile.name.clone(),
            addr: addr.clone(),
        }
        .encode();
        let accounts: Vec<Value> = self
            .info
            .accounts
            .iter()
            .map(|(p, account)| json!({ "provider": p, "account": account }))
            .collect();
        let (offers, model_lists) = self.agent.offers_with_list_status(models::LISTS_MODELS);
        json!({
            "name": self.agent.name(),
            "id": self.agent.id().to_string(),
            "boss": self.agent.owner_id().map(|id| id.to_string()),
            "can_invite": self.can_invite,
            "short": self.agent.id().fmt_short().to_string(),
            "profile": self.info.profile.name,
            "version": env!("CARGO_PKG_VERSION"),
            "network": match self.info.network { Network::Internet => "internet", Network::Local => "local" },
            "relay": addr.relay_urls().next().map(|u| u.to_string()),
            "serving": self.info.serving,
            "paused": self.agent.paused(),
            "standby": self.agent.standby(),
            "service": self.agent.service(),
            "service_configured": crate::service::configured(&self.info.profile),
            "access": self.info.access,
            "workspace": self.info.workspace.display().to_string(),
            "providers": self.info.providers,
            "exact_effort": true,
            "accounts": accounts,
            // Its providers' default models and efforts and the models tasks may ask for,
            // as now set (a digital worker's include its owner's), and the models its
            // accounts offer that they may.
            "models": self.agent.models(),
            "offers": offers,
            "model_lists": model_lists,
            "shares": if self.info.serving { self.shares_json() } else { json!([]) },
            "ticket": ticket,
            "ui_hosts": self.ui_hosts(),
            "ui_hosts_link_only": self.ui_hosts_link_only(),
            "ui_github_app": self.ui_github_app(),
        })
    }

    /// This agent's shared folders, each with what it can preview ("prototype" or
    /// "review pack"), if anything.
    fn shares_json(&self) -> Value {
        let linked =
            crate::github::RepoStore::load(&self.info.profile.repos_path()).unwrap_or_default();
        let shares: Vec<Value> = self
            .agent
            .shares()
            .shares
            .iter()
            .map(|share| {
                let mut v = json!(share);
                let is = |rel: &str, dir: bool| {
                    std::fs::symlink_metadata(share.path.join(rel))
                        .is_ok_and(|m| if dir { m.is_dir() } else { m.is_file() })
                };
                v["preview"] = if is("review", true) || is("design", true) {
                    json!("review pack")
                } else if is("prototype/index.html", false) {
                    json!("prototype")
                } else {
                    Value::Null
                };
                // A linked repository without CI is offered Add CI, or merging on the
                // worker's checks (#1153).
                if let Ok(repo) = linked.get(&share.name) {
                    v["no_ci"] = json!(!crate::add_ci::has_workflows(&repo.path));
                }
                // The owner's UI shows MCP servers without their secret values.
                v["mcp"] = json!(
                    share
                        .mcp
                        .iter()
                        .map(|(name, s)| json!({
                            "name": name,
                            "access": s.access,
                            "tools": s.tools,
                            "describe": s.describe(),
                        }))
                        .collect::<Vec<_>>()
                );
                v
            })
            .collect();
        json!(shares)
    }

    /// Adds and publishes a task, letting the oldest finished ones go.
    fn add_task(&self, view: &TaskView) {
        let mut tasks = self.tasks.lock().unwrap();
        tasks.push(view.clone());
        prune_tasks(&mut tasks, TASK_LIMIT);
        self.send(json!({ "type": "task", "task": view }));
        self.unsaved.notify_one();
    }

    fn update_task(&self, id: u64, f: impl FnOnce(&mut TaskView)) {
        {
            let mut tasks = self.tasks.lock().unwrap();
            let Some(task) = tasks.iter_mut().find(|t| t.id == id) else {
                return;
            };
            f(task);
            self.send(json!({ "type": "task", "task": task }));
        }
        self.unsaved.notify_one();
        self.changed.notify_waiters();
    }

    /// Shows a team run this agent leads for `from`'s team step as a plan of its
    /// own: its steps as tasks, marked whose they are. The agent runs them (they end
    /// when the team step ends, not by a cancel here).
    fn show_team_run(&self, from: &str, task_id: u64, run: &str, steps: &[crate::plan::Step]) {
        let plan_id = self.next_task_id.fetch_add(1, Ordering::Relaxed);
        let mut ids = HashMap::new();
        for step in steps {
            let id = self.next_task_id.fetch_add(1, Ordering::Relaxed);
            ids.insert(step.id.clone(), id);
            let mut view = step_view(id, plan_id, step, None);
            view.for_peer = Some(from.to_owned());
            self.add_task(&view);
        }
        self.team_runs
            .lock()
            .unwrap()
            .insert((from.to_owned(), task_id), (run.to_owned(), ids));
        self.system(
            "task",
            format!(
                "Team run {run} started for {from}'s team step: {} step{} on your team",
                steps.len(),
                if steps.len() == 1 { "" } else { "s" }
            ),
        );
    }

    /// `from`'s team step `task_id` ended (`verb`): its team run's steps link to the
    /// saved run, and those that hadn't finished stopped with it.
    fn end_team_run(&self, from: &str, task_id: u64, verb: &str) {
        let Some((run, ids)) = self
            .team_runs
            .lock()
            .unwrap()
            .remove(&(from.to_owned(), task_id))
        else {
            return;
        };
        for id in ids.values() {
            self.update_task(*id, |t| {
                if !t.finished() {
                    t.status = "cancelled";
                    t.output = Some(format!("The team run stopped: {from}'s team step {verb}."));
                    t.finished_ms = Some(now_ms());
                    t.progress = None;
                    t.clear_review();
                }
                t.run = Some(run.clone());
            });
        }
        self.runs_changed();
    }

    /// Saves only this edit, then applies it live in the same order as other UI edits.
    fn edit_trust<T>(
        &self,
        change: impl FnOnce(&mut TrustStore) -> Result<T>,
        apply: impl FnOnce(&Agent, &T),
    ) -> Result<T> {
        let _edit = self.trust_edits.lock().unwrap();
        let (changed, _) = self.info.profile.update_trust(change)?;
        apply(&self.agent, &changed);
        Ok(changed)
    }

    fn allow_saved_peer(&self, peer: TrustedPeer) -> Result<(), ApiError> {
        self.edit_trust(
            |trust| {
                trust.allow(peer.clone());
                Ok(peer)
            },
            |agent, peer| agent.allow(peer.clone()),
        )
        .map(|_| ())
        .map_err(trust_edit_error)
    }
}

/// Lets the oldest finished tasks go until at most `limit` are left (running ones always
/// stay): first done and cancelled work, oldest first, then, only while that isn't enough,
/// failed work (see [`failed_work`]), oldest first. A plan's steps go together, once every
/// one of them has finished.
fn prune_tasks(tasks: &mut Vec<TaskView>, limit: usize) {
    if tasks.len() <= limit {
        return;
    }
    let running: HashSet<u64> = tasks
        .iter()
        .filter(|t| !t.finished())
        .filter_map(|t| t.plan)
        .collect();
    let failed = failed_work(tasks);
    let mut gone = HashSet::new();
    let mut left = tasks.len();
    for failed_too in [false, true] {
        for t in tasks.iter() {
            if left <= limit {
                break;
            }
            let held = !failed_too && failed.contains(&t.id);
            if held || !t.finished() || gone.contains(&t.id) {
                continue;
            }
            match t.plan {
                None => {
                    gone.insert(t.id);
                    left -= 1;
                }
                Some(plan) if running.contains(&plan) => {}
                Some(plan) => {
                    for step in tasks.iter().filter(|s| s.plan == Some(plan)) {
                        if gone.insert(step.id) {
                            left -= 1;
                        }
                    }
                }
            }
        }
    }
    tasks.retain(|t| !gone.contains(&t.id));
}

/// Each plan in `tasks` with the first run of its family: a plan and the runs that resume
/// it, directly or through other resumes, as Tasks shows them (`planFamilies` in
/// ui/plan-family.js).
fn plan_families(tasks: &[TaskView]) -> HashMap<u64, u64> {
    let plan_of_run: HashMap<&str, u64> = tasks
        .iter()
        .filter_map(|t| Some((t.run.as_deref()?, t.plan?)))
        .collect();
    let parent: HashMap<u64, u64> = tasks
        .iter()
        .filter_map(|t| Some((t.plan?, *plan_of_run.get(t.resumes.as_deref()?)?)))
        .filter(|(plan, parent)| plan != parent)
        .collect();
    let mut roots = HashMap::new();
    for plan in tasks.iter().filter_map(|t| t.plan) {
        if roots.contains_key(&plan) {
            continue;
        }
        let mut seen = HashSet::from([plan]);
        let mut root = plan;
        while let Some(&up) = parent.get(&root) {
            // Runs can't resume each other in a ring; should the links say so, this one starts.
            if !seen.insert(up) {
                root = plan;
                break;
            }
            root = up;
        }
        roots.insert(plan, root);
    }
    roots
}

/// The IDs of the failed work in `tasks`: each task on its own that failed, and the steps of
/// each plan family (see [`plan_families`]) whose newest run has a failed step. A family whose
/// newest run didn't fail isn't, its earlier failed runs included.
fn failed_work(tasks: &[TaskView]) -> HashSet<u64> {
    let roots = plan_families(tasks);
    let mut newest: HashMap<u64, u64> = HashMap::new();
    for (&plan, &root) in &roots {
        let run = newest.entry(root).or_insert(plan);
        *run = (*run).max(plan);
    }
    let failed_plans: HashSet<u64> = tasks
        .iter()
        .filter(|t| t.status == "failed")
        .filter_map(|t| t.plan)
        .collect();
    tasks
        .iter()
        .filter(|t| match t.plan {
            None => t.status == "failed",
            Some(plan) => failed_plans.contains(&newest[&roots[&plan]]),
        })
        .map(|t| t.id)
        .collect()
}

/// Saves the latest tasks whenever they change (at most once a second), so the list
/// is still there after the agent restarts.
fn keep_tasks(shared: &AppState) {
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

/// A running UI server.
pub struct UiServer {
    pub url: String,
    task: tokio::task::JoinHandle<Result<()>>,
    #[cfg(test)]
    shared: AppState,
}

impl UiServer {
    /// Waits for the UI to stop and remove its link after the agent shuts down.
    pub async fn stopped(self) -> Result<()> {
        self.task.await?
    }
}

/// Reads the private link and checks that its token still opens this agent's UI.
pub async fn running_link(profile: &Profile) -> Result<Option<String>> {
    let path = profile.ui_link_path();
    let saved = match tokio::fs::read_to_string(&path).await {
        Ok(saved) => saved,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let Some((port, token)) = saved
        .trim()
        .strip_prefix("http://127.0.0.1:")
        .and_then(|rest| rest.split_once("/#t="))
    else {
        return Ok(None);
    };
    let Ok(port) = port.parse::<u16>() else {
        return Ok(None);
    };
    if port == 0 || !is_capability(token) {
        return Ok(None);
    }
    // Keep the token on the same loopback address, even with proxies configured.
    let host = format!("127.0.0.1:{port}");
    let client = crate::workiq::client::http_client_builder(Duration::from_secs(2))?
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let live = client
        .get(format!("http://{host}/api/state"))
        .header(header::HOST, host.as_str())
        .bearer_auth(token)
        .send()
        .await
        .is_ok_and(|response| response.status() == StatusCode::OK);
    Ok(live.then(|| format!("http://{host}/#t={token}")))
}

/// Checks that the web UI on this computer's `port` answers, as a container's health check
/// does: `GET /api/sign-in` at `127.0.0.1`, which needs no token and changes nothing, must
/// say the address takes the agent's link.
pub async fn check_health(port: u16) -> Result<()> {
    let host = format!("127.0.0.1:{port}");
    let client = crate::workiq::client::http_client_builder(Duration::from_secs(5))?
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let response = client
        .get(format!("http://{host}/api/sign-in"))
        .header(header::HOST, host.as_str())
        .send()
        .await
        .map_err(|e| anyhow!("the web UI doesn't answer at {host}: {e}"))?;
    let status = response.status();
    let body: Value = serde_json::from_slice(&response.bytes().await?).unwrap_or_default();
    if status != StatusCode::OK || body["github"] != json!(false) {
        bail!("the web UI at {host} answered {status} instead of how this computer signs in");
    }
    Ok(())
}

/// A stopped run must be resumed by its profile's existing agent, if it has a UI.
pub async fn retry_pull_in_running_ui(profile: &Profile, pr: &str) -> Result<Option<String>> {
    let Some(link) = running_link(profile).await? else {
        return Ok(None);
    };
    let (base, token) = link.split_once("/#t=").context("invalid web UI link")?;
    let client = crate::workiq::client::http_client_builder(Duration::from_secs(30))?
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let reply = client
        .post(format!("{base}/api/pr/retry"))
        .bearer_auth(token)
        .header(header::CONTENT_TYPE, "application/json")
        .body(serde_json::to_string(&json!({"pr": pr}))?)
        .send()
        .await?;
    let status = reply.status();
    let result: Value = serde_json::from_slice(&reply.bytes().await?)
        .context("reading the web UI's pull request retry response")?;
    if !status.is_success() {
        anyhow::bail!(
            "{}",
            result["error"]
                .as_str()
                .unwrap_or("could not retry the pull request")
        );
    }
    Ok(Some(
        result["message"]
            .as_str()
            .context("missing retry response")?
            .to_owned(),
    ))
}

/// Pauses (or with `resume`, resumes) plan `plan`, or its step `step`, in the profile's
/// running web UI (#1035): what it says, or `None` if no web UI is running.
pub async fn pause_plan_in_running_ui(
    profile: &Profile,
    plan: u64,
    step: Option<&str>,
    resume: bool,
) -> Result<Option<String>> {
    let Some(link) = running_link(profile).await? else {
        return Ok(None);
    };
    let (base, token) = link.split_once("/#t=").context("invalid web UI link")?;
    let client = crate::workiq::client::http_client_builder(Duration::from_secs(30))?
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let action = if resume { "resume" } else { "pause" };
    let path = match step {
        Some(step) => format!(
            "/api/plans/{plan}/steps/{}/{action}",
            urlencoding_path(step)
        ),
        None => format!("/api/plans/{plan}/{action}"),
    };
    let reply = client
        .post(format!("{base}{path}"))
        .bearer_auth(token)
        .send()
        .await?;
    let status = reply.status();
    let result: Value = serde_json::from_slice(&reply.bytes().await?)
        .with_context(|| format!("reading the web UI's answer to {action}"))?;
    if !status.is_success() {
        anyhow::bail!(
            "{}",
            result["error"].as_str().unwrap_or("the web UI refused")
        );
    }
    Ok(Some(
        result["message"]
            .as_str()
            .context("missing answer")?
            .to_owned(),
    ))
}

/// Sends `body` to `path` (an `/api/ideas` route, #1047) of the profile's running web UI with
/// `method`: what it says, or `None` if no web UI is running.
pub async fn idea_in_running_ui(
    profile: &Profile,
    method: reqwest::Method,
    path: &str,
    body: &Value,
) -> Result<Option<String>> {
    ask_running_ui(profile, method, path, body).await
}

/// Sends `body` to `path` of the profile's running web UI with `method`: the `message` it
/// answers, its error, or `None` if no web UI is running.
async fn ask_running_ui(
    profile: &Profile,
    method: reqwest::Method,
    path: &str,
    body: &Value,
) -> Result<Option<String>> {
    let Some(link) = running_link(profile).await? else {
        return Ok(None);
    };
    let (base, token) = link.split_once("/#t=").context("invalid web UI link")?;
    let client = crate::workiq::client::http_client_builder(Duration::from_secs(30))?
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let reply = client
        .request(method, format!("{base}{path}"))
        .bearer_auth(token)
        .header(header::CONTENT_TYPE, "application/json")
        .body(serde_json::to_string(body)?)
        .send()
        .await?;
    let status = reply.status();
    let result: Value =
        serde_json::from_slice(&reply.bytes().await?).context("reading the web UI's answer")?;
    if !status.is_success() {
        anyhow::bail!(
            "{}",
            result["error"].as_str().unwrap_or("the web UI refused")
        );
    }
    Ok(Some(
        result["message"]
            .as_str()
            .context("missing answer")?
            .to_owned(),
    ))
}

/// Holds (or with `release`, releases) the merge of pull request `pr` (its number or URL)
/// in the profile's running web UI (#1125): what it says, or `None` if none is running.
pub async fn hold_pull_in_running_ui(
    profile: &Profile,
    pr: &str,
    release: bool,
) -> Result<Option<String>> {
    let action = if release { "release" } else { "hold" };
    let path = format!("/api/pr/{action}");
    let body = json!({ "pr": pr, "from": crate::audit::MergeHoldFrom::CommandLine });
    ask_running_ui(profile, reqwest::Method::POST, &path, &body).await
}

/// Asks the boss to try again the merge of pull request `pr` (its number or URL) it left to
/// its owner, in the profile's running web UI (#1132): what it says, or `None` if none is
/// running.
pub async fn merge_pull_in_running_ui(profile: &Profile, pr: &str) -> Result<Option<String>> {
    let body = json!({ "pr": pr });
    ask_running_ui(profile, reqwest::Method::POST, "/api/pr/merge", &body).await
}

/// What pull request `pr` (its number or URL) still needs approved, and by whom, as its
/// step in the profile's running web UI last read it (#1126), or `None` if none is running.
pub async fn approvals_in_running_ui(profile: &Profile, pr: &str) -> Result<Option<String>> {
    let body = json!({ "pr": pr });
    ask_running_ui(profile, reqwest::Method::POST, "/api/pr/approvals", &body).await
}

/// Holds every merge (or with `frozen` false, releases them) in the profile's running web
/// UI (#1125): what it says, or `None` if none is running.
pub async fn freeze_merges_in_running_ui(
    profile: &Profile,
    frozen: bool,
) -> Result<Option<String>> {
    let body = json!({ "frozen": frozen, "from": crate::audit::MergeHoldFrom::CommandLine });
    let path = "/api/plans/merge-freeze";
    ask_running_ui(profile, reqwest::Method::PUT, path, &body).await
}

/// Moves step `step` of plan `plan` to `to` (`@peer` or `#squad`) in the profile's running
/// web UI (#1050; a running step stops on its peer first, #1309): what it says, or `None` if
/// no web UI is running.
pub async fn move_step_in_running_ui(
    profile: &Profile,
    plan: u64,
    step: &str,
    to: &str,
) -> Result<Option<String>> {
    let path = format!("/api/plans/{plan}/steps/{}/move", urlencoding_path(step));
    ask_running_ui(profile, reqwest::Method::POST, &path, &json!({ "to": to })).await
}

/// `text` as one URL path segment.
fn urlencoding_path(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Starts the UI on `bind` (use 127.0.0.1). Consumes the agent's event stream.
pub async fn start(
    agent: Agent,
    events: mpsc::UnboundedReceiver<Event>,
    info: UiInfo,
    executor: Option<Arc<dyn Executor>>,
    bind: SocketAddr,
) -> Result<UiServer> {
    start_with_work(agent, events, info, executor, bind, None).await
}

/// [`start`], also showing the boss's invite activity in its feed.
pub async fn start_with_invites(
    agent: Agent,
    events: mpsc::UnboundedReceiver<Event>,
    info: UiInfo,
    executor: Option<Arc<dyn Executor>>,
    bind: SocketAddr,
    invites: Option<mpsc::Receiver<crate::invite::Activity>>,
) -> Result<UiServer> {
    start_inner(agent, events, info, executor, bind, None, invites).await
}

/// [`start`], with `work` as the Work IQ the UI's imports search (none: Work IQ's hosted
/// service with the profile's account).
pub async fn start_with_work(
    agent: Agent,
    events: mpsc::UnboundedReceiver<Event>,
    info: UiInfo,
    executor: Option<Arc<dyn Executor>>,
    bind: SocketAddr,
    work: Option<Arc<dyn crate::workiq::context::WorkContext>>,
) -> Result<UiServer> {
    start_inner(agent, events, info, executor, bind, work, None).await
}

async fn start_inner(
    agent: Agent,
    mut events: mpsc::UnboundedReceiver<Event>,
    info: UiInfo,
    executor: Option<Arc<dyn Executor>>,
    bind: SocketAddr,
    work: Option<Arc<dyn crate::workiq::context::WorkContext>>,
    mut invites: Option<mpsc::Receiver<crate::invite::Activity>>,
) -> Result<UiServer> {
    // The profile name is inserted as plain text in the expired-link banner.
    validate_name(&info.profile.name)?;
    let token = data_encoding::HEXLOWER.encode(&iroh::SecretKey::generate().to_bytes()[..16]);
    let (tx, _) = broadcast::channel(256);
    let squads = SquadStore::load(&info.profile.squads_path()).unwrap_or_default();
    let (tasks, stopped, kept_id) = load_tasks(&info.profile.tasks_path());
    // Ids go on from the kept tasks' (a plan's id is one too), and from cleared ones'.
    let next_task_id = first_task_id(&info.profile, &tasks, kept_id);
    let ui_hosts = hosts::Settings::of(
        &info
            .profile
            .reload()
            .unwrap_or_else(|_| info.profile.clone()),
    );
    let auth = sessions::Auth::new(&info.profile);
    let ideas = crate::idea::Ideas::new(info.profile.dir.join("ideas"));
    let shared = Arc::new(Shared {
        agent,
        trust_edits: Mutex::new(()),
        listed_peers: Mutex::default(),
        can_invite: invites.is_some() && info.profile.config.owner.is_none(),
        info,
        executor,
        token: token.clone(),
        port: AtomicU16::new(0),
        feed: Mutex::new(VecDeque::new()),
        next_feed_id: AtomicU64::new(1),
        private_chat: Mutex::default(),
        workiq_chat: Arc::default(),
        tasks: Mutex::new(tasks),
        squads: Mutex::new(squads),
        running: Mutex::new(HashMap::new()),
        plans: Mutex::default(),
        next_task_id: AtomicU64::new(next_task_id),
        tx,
        event_seq: Mutex::new(0),
        previews: crate::preview::Previews::default(),
        scheduler: std::sync::OnceLock::new(),
        staging: tools::Staging::default(),
        changed: tokio::sync::Notify::new(),
        unsaved: tokio::sync::Notify::new(),
        connect: connect::Connect::default(),
        team_runs: Mutex::new(HashMap::new()),
        fixed_port: bind.port() != 0,
        listens_wide: !bind.ip().is_loopback(),
        work,
        gh: crate::gh_auth::Flows::new(Arc::new(crate::gh_auth::GhCli::new())),
        resume_start: Mutex::new(()),
        auto_resumes: std::sync::OnceLock::new(),
        evaluations: Mutex::new(HashMap::new()),
        check_times: Mutex::new(CheckTimes::default()),
        run_lists: RunLists::default(),
        ui_hosts: Mutex::new(ui_hosts),
        auth,
        github_sign_ins: github_sign_in::SignIns::default(),
        proxy_refusals: Mutex::new(HashSet::new()),
        develop: develop::Leads::default(),
        tunnel: tunnel::Tunnel::new(),
        ideas,
        capacity: capacity::Reviews::default(),
    });
    let history = shared.agent.upgrade_activity();
    let last_upgrade_event = history.last().map_or(0, |event| event.sequence);
    for event in history {
        shared.upgrade_feed(event);
    }
    let retries = automatic_resumes(&shared);
    let _ = shared.auto_resumes.set(retries.clone());
    watch_keep_awake(&shared);
    // Plan runs the agent stopped in the middle of go on: their tasks aren't cancelled.
    let stopped = stopped.saturating_sub(resume_plans(&shared));
    retries.restore();
    if stopped > 0 {
        let (were, they, them) = if stopped == 1 {
            ("task was", "it", "it")
        } else {
            ("tasks were", "they", "them")
        };
        shared.system(
            "warn",
            format!(
                "{stopped} {were} cancelled because the agent stopped before {they} finished; run {them} again if you still need {them}"
            ),
        );
        // Kept as cancelled from now on.
        shared.unsaved.notify_one();
    }
    keep_tasks(&shared);
    start_scheduler(&shared);
    // After the plans resumed: a flow's running plan is one of them.
    ideas::resume(&shared);
    settle_tracked_runs(&shared);
    develop::follow::resume(&shared);
    develop::after::watch(&shared);
    watch_workers(&shared);
    capacity::watch(&shared);
    releases::start(&shared);

    let pump = shared.clone();
    tokio::spawn(async move {
        // A CLI edit doesn't emit an agent event. Refresh the settings it changes
        // on open pages without reloading the live allowlist.
        let mut peer_settings = tokio::time::interval(Duration::from_secs(1));
        peer_settings.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let event = tokio::select! {
                event = events.recv() => event,
                invite = async {
                    match &mut invites {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending().await,
                    }
                } => {
                    if let Some(invite) = invite {
                        let joined = matches!(invite, crate::invite::Activity::Joined(_));
                        pump.system(if joined { "join" } else { "warn" }, invite.text());
                        if joined {
                            pump.send(json!({ "type": "invites" }));
                            pump.broadcast_peers();
                        }
                    } else {
                        invites = None;
                    }
                    continue;
                }
                _ = peer_settings.tick() => {
                    pump.publish_peers(true);
                    pump.refresh_ui_hosts();
                    continue;
                }
            };
            let Some(event) = event else { break };
            match event {
                Event::PeerConnected { name, .. } => {
                    pump.system("join", format!("{name} connected"));
                    pump.broadcast_peers();
                    // Live checks may wait for this peer to run a new release.
                    develop::after::soon(&pump);
                }
                Event::PeerDisconnected { name, .. } => {
                    pump.system("leave", format!("{name} disconnected"));
                    pump.broadcast_peers();
                }
                Event::PeerRejected { id, count } => {
                    // CLI edits don't reload live grants, but can silence a refused peer now.
                    if pump
                        .info
                        .profile
                        .trust()
                        .is_ok_and(|trust| trust.ignored.contains(&id))
                    {
                        continue;
                    }
                    let short = id.fmt_short();
                    let text = match count {
                        None => format!("Refused a connection from {short} (not on the allowlist)"),
                        Some(count) => format!(
                            "Refused {count} connections from {short} in the last hour (not on the allowlist)"
                        ),
                    };
                    pump.push_feed(json!({
                        "kind": "system",
                        "level": "warn",
                        "text": text,
                        "peer": id.to_string(),
                    }));
                }
                // The page draws the sender's avatar from the peer it came from, so a name it
                // gives can't look like another peer's.
                Event::Chat { from, text, peer } => pump.push_feed(json!({
                    "kind": "chat", "from": from, "from_id": peer.to_string(), "text": text, "self": false,
                })),
                Event::PrivateChat(message) => {
                    pump.private_chat.lock().unwrap().push(message);
                }
                Event::PeerBusy { .. } | Event::PeerModels { .. } | Event::PeerShares { .. } => {
                    pump.broadcast_peers()
                }
                Event::PauseChanged { paused } => {
                    pump.broadcast_me();
                    pump.system("info", if paused {
                        "You paused this agent: it finishes accepted work and takes no new work from peers"
                    } else {
                        "You resumed this agent: it can take new work from peers"
                    });
                }
                Event::PeerPauseChanged {
                    name,
                    paused,
                    source,
                } => {
                    pump.broadcast_peers();
                    pump.system("info", source.notice(&name, paused));
                    if source == crate::agent::PauseSource::Owner && pump.info.workers.is_some() {
                        pump.send(json!({ "type": "workers" }));
                    }
                }
                Event::ModelsChanged => pump.broadcast_me(),
                Event::MachineNotice { text } => pump.system("info", text),
                Event::PeerReview { warn, text } => {
                    pump.system(if warn { "warn" } else { "info" }, text);
                    pump.send(json!({ "type": "audit" }));
                }
                Event::PeerAccount { warn, text } => {
                    pump.system(if warn { "warn" } else { "info" }, text);
                    pump.broadcast_peers();
                    pump.send(json!({ "type": "audit" }));
                }
                Event::PeerControl { warn, text } => {
                    pump.system(if warn { "warn" } else { "info" }, text);
                    pump.broadcast_me();
                    pump.broadcast_peers();
                    // A boss may have changed this agent's limits: This agent › Limits and
                    // the audit log show it.
                    pump.send(json!({ "type": "limits" }));
                    pump.send(json!({ "type": "audit" }));
                    if pump.info.workers.is_some() {
                        pump.send(json!({ "type": "workers" }));
                    }
                }
                Event::PeerUpgrade(activity) => {
                    if activity.sequence > last_upgrade_event {
                        pump.upgrade_feed(activity);
                    }
                    pump.broadcast_peers();
                }
                Event::Catalog { name, entries, .. } => {
                    if entries > 0 {
                        pump.system(
                            "info",
                            format!(
                                "{name} publishes {entries} agent release{} to you (Agent factory › Catalog)",
                                if entries == 1 { "" } else { "s" }
                            ),
                        );
                    }
                    pump.send(json!({ "type": "catalog" }));
                }
                Event::TaskReceived {
                    from,
                    task_id,
                    provider,
                    origin,
                    team,
                } => {
                    let what = origin.as_ref().and_then(crate::protocol::Origin::describe);
                    pump.system(
                        "task",
                        match (what, team) {
                            (Some(what), true) => format!(
                                "{from} handed {what} to this agent's team (team step, task #{task_id})"
                            ),
                            (None, true) => {
                                format!("{from} handed team step #{task_id} to this agent's team")
                            }
                            (Some(what), false) => format!(
                                "{from} delegated {what} to this agent (task #{task_id}, {provider})"
                            ),
                            (None, false) => {
                                format!("{from} delegated task #{task_id} ({provider}) to this agent")
                            }
                        },
                    )
                }
                Event::TeamRun {
                    from,
                    task_id,
                    run,
                    steps,
                } => pump.show_team_run(&from, task_id, &run, &steps),
                Event::TeamStep {
                    from,
                    task_id,
                    step,
                    state,
                    review,
                } => {
                    let ids = pump
                        .team_runs
                        .lock()
                        .unwrap()
                        .get(&(from, task_id))
                        .and_then(|(_, steps)| {
                            let id = *steps.get(&step)?;
                            let review =
                                review.as_ref().map(|round| (round, steps[&round.signoff]));
                            Some((id, review))
                        });
                    if let Some((id, review)) = ids {
                        pump.update_task(id, |t| match review {
                            Some((round, signoff)) => show_review_round(t, round, signoff),
                            None => apply_state(&pump, t, &state),
                        });
                    }
                }
                Event::TaskCompleted {
                    from,
                    task_id,
                    outcome,
                    stop,
                } => {
                    let (level, verb) = match outcome {
                        Outcome::Done => ("task", "finished"),
                        Outcome::Cancelled => ("warn", "was cancelled"),
                        _ => ("warn", "failed"),
                    };
                    let verb = stop.as_deref().unwrap_or(verb);
                    pump.system(level, format!("Task #{task_id} from {from} {verb}"));
                    pump.end_team_run(&from, task_id, verb);
                    pump.send(json!({ "type": "audit" }));
                }
                Event::TaskRefused {
                    from,
                    task_id,
                    reason,
                } => {
                    pump.system(
                        "warn",
                        format!("Refused task #{task_id} from {from}: {reason}"),
                    );
                    pump.send(json!({ "type": "audit" }));
                }
                Event::ApprovalRequested { id, from, title } => {
                    pump.system(
                        "task",
                        format!("{from} asks you to approve: {title} (#{id})"),
                    );
                    pump.send(json!({ "type": "approvals", "approvals": approvals_json(&pump) }));
                }
                Event::ApprovalDelegated {
                    title,
                    provider,
                    model,
                    output,
                } => {
                    pump.system("task", format!("{title} · {provider} ({model}): {output}"));
                    pump.send(json!({ "type": "audit" }));
                }
                Event::DelegateSettingChanged => {
                    pump.send(json!({ "type": "plan-settings" }));
                }
                Event::ApprovalReviewChanged { id, reason } => {
                    pump.send(
                        json!({ "type": "approval-review-changed", "id": id, "reason": reason }),
                    );
                }
                Event::ApprovalClosed { .. } => {
                    pump.send(json!({ "type": "approvals", "approvals": approvals_json(&pump) }));
                }
                Event::AutomaticMerge { text } | Event::MergeHold { text } => {
                    pump.system("task", text);
                    pump.send(json!({ "type": "audit" }));
                }
                Event::NoticeFailed { title, error } => {
                    pump.system(
                        "warn",
                        format!(
                            "The Microsoft 365 notice of the sign-off \"{title}\" wasn't sent \
                             (it isn't sent again; the sign-off still waits): {error}"
                        ),
                    );
                }
                Event::UsageCapReached { text, .. } | Event::GithubRateLow { text } => {
                    pump.system("warn", text);
                }
                Event::UsageSummary { text } => pump.system("info", text),
                Event::UnusualDelegation { text, .. } => {
                    pump.system("warn", format!("Unusual delegation: {text}"));
                    // The Health card lists it.
                    pump.send(json!({ "type": "ops" }));
                }
                Event::PeerKey { warn, text } => {
                    pump.system(if warn { "warn" } else { "info" }, text);
                    pump.broadcast_peers();
                }
                Event::ShareSuspended { text } => pump.system("warn", text),
                Event::PeersCountedOwn { text } => {
                    pump.system("warn", text);
                    pump.broadcast_peers();
                }
            }
        }
    });

    let api = Router::new()
        .route("/api/state", get(state))
        .route("/api/events", get(events_stream))
        .route("/api/chat", post(chat::public))
        .route("/api/chat/ask", post(chat::ask))
        .route("/api/chat/context-preview", post(chat::context_preview))
        .route("/api/private-chat", get(chat::history).post(chat::private))
        .route("/api/private-chat/events", get(chat::events))
        .route("/api/tasks", post(create_task).delete(clear_tasks))
        .route("/api/tasks/{id}", delete(cancel_task))
        .route("/api/audit", get(audit))
        .route("/api/peers/upgrade", post(request_peer_upgrade))
        .route("/api/peers/{id}/control", post(request_peer_control))
        .route("/api/peers/{id}/limits", post(request_peer_limits))
        .route("/api/peers/{id}/steps/move", post(move_peer_steps_route))
        .route("/api/limits", get(get_own_limits).post(change_own_limits))
        .route("/api/limits/reset-boss", post(reset_boss_limits))
        .route("/api/limits/proposals/apply", post(apply_limit_proposal))
        .route(
            "/api/limits/proposals/dismiss",
            post(dismiss_limit_proposal),
        )
        .route("/api/pause", put(change_pause))
        .route("/api/plans", post(create_plan_route))
        .route("/api/ideas", get(ideas::list).post(ideas::create))
        .route("/api/ideas/{id}", get(ideas::get))
        .route("/api/ideas/{id}/pause", post(ideas::pause))
        .route("/api/ideas/{id}/resume", post(ideas::resume_route))
        .route("/api/ideas/{id}/redo", post(ideas::redo))
        .route(
            "/api/plans/upgrade-peers",
            get(upgrade_peers_setting).put(change_upgrade_peers_setting),
        )
        .route(
            "/api/plans/install-releases",
            get(install_releases_setting).put(change_install_releases_setting),
        )
        .route(
            "/api/plans/keep-awake",
            get(keep_awake_setting).put(change_keep_awake_setting),
        )
        .route(
            "/api/plans/auto-resume",
            get(auto_resume_setting).put(change_auto_resume_setting),
        )
        .route(
            "/api/plans/work-off",
            get(work_off_setting).put(change_work_off_setting),
        )
        .route(
            "/api/plans/auto-limits",
            get(auto_limits_setting).put(change_auto_limits_setting),
        )
        .route(
            "/api/plans/delegate",
            get(delegate_setting).put(change_delegate_setting),
        )
        .route(
            "/api/plans/merge",
            get(merge_setting).put(change_merge_setting),
        )
        .route(
            "/api/plans/merge-queue",
            get(merge_queue_setting).put(change_merge_queue_setting),
        )
        .route(
            "/api/plans/merge-freeze",
            get(merge_freeze_setting).put(change_merge_freeze_setting),
        )
        .route(
            "/api/plans/cancel-ci-on-conflict",
            get(cancel_ci_setting).put(change_cancel_ci_setting),
        )
        .route(
            "/api/plans/checks",
            get(checks_setting).put(change_checks_setting),
        )
        .route("/api/schedules", get(list_schedules).post(add_schedule))
        .route(
            "/api/schedules/{name}",
            delete(remove_schedule)
                .patch(toggle_schedule)
                .put(edit_schedule),
        )
        .route("/api/schedules/{name}/run", post(run_schedule))
        .route("/api/schedule-preview", post(preview_when))
        .route("/api/runs", get(list_runs))
        .route("/api/runs/{id}", get(get_run))
        .route("/api/runs/{id}/file", get(run_file))
        .route("/api/runs/{id}/e2e", get(checks::run_e2e))
        .route("/api/runs/{id}/e2e/{sha}", get(checks::run_e2e_file))
        .route("/api/runs/{id}/perf", get(checks::run_perf))
        .route("/api/runs/{id}/perf/issues", post(checks::file_perf_issues))
        .route("/api/checks/run", post(checks::run_checks))
        .route("/api/runs/{id}/pull-request", post(open_run_pull_request))
        .route("/api/runs/{id}/resume", post(resume_run))
        .route("/api/plans/{id}/pause", post(pause_plan_route))
        .route("/api/plans/{id}/resume", post(resume_plan_route))
        .route("/api/plans/{id}/move", post(move_plan_steps_route))
        .route(
            "/api/plans/{id}/waits",
            post(add_wait_route).delete(stop_waiting_route),
        )
        .route("/api/plans/{id}/steps/{step}/pause", post(pause_step_route))
        .route("/api/plans/{id}/steps/{step}/move", post(move_step_route))
        .route(
            "/api/plans/{id}/steps/{step}/resume",
            post(resume_step_route),
        )
        .route("/api/plans/{id}/steps/{step}/hold", post(hold_step_route))
        .route(
            "/api/plans/{id}/steps/{step}/release",
            post(release_step_route),
        )
        .route("/api/pr/retry", post(retry_pull_request))
        .route("/api/pr/hold", post(hold_pull_request))
        .route("/api/pr/release", post(release_pull_request))
        .route("/api/pr/merge", post(merge_pull_request))
        .route("/api/pr/approvals", post(pull_request_approvals))
        .route("/api/previews", post(create_preview))
        .route("/api/documents", post(open_documents))
        .route("/api/approvals/{id}", post(answer_approval))
        .route("/api/approvals/{id}/changes", get(approval_changes))
        .route("/api/ops", get(ops_state))
        .route("/api/monitors", post(add_monitor))
        .route("/api/monitors/{name}", delete(delete_monitor))
        .route("/api/playbooks", get(list_playbooks).post(save_playbook))
        .route(
            "/api/playbooks/{name}",
            post(render_playbook).delete(delete_playbook),
        )
        .route("/api/kb/import/workiq", post(import_workiq))
        .route(
            "/api/kb/{topic}",
            get(kb_topic).delete(delete_topic).post(retro::add_lesson),
        )
        .route(
            "/api/kb/plan-lessons/{id}",
            put(retro::change_lesson).delete(retro::delete_lesson),
        )
        .route("/api/plans/check", post(check_plan))
        .route(
            "/api/plans/draft",
            get(plan_draft_options).post(draft_plan_route),
        )
        .route("/api/plans/improve", post(improve_plan))
        .route("/api/github", get(github_state))
        .route("/api/github/copilot-review", put(github_copilot_review))
        .route("/api/github/login", post(github_sign_in))
        .route("/api/github/login/new", post(github_sign_in_new))
        .route("/api/github/grant", post(github_grant))
        .route(
            "/api/github/flow",
            get(github_flow).delete(cancel_github_flow),
        )
        .route("/api/repos", post(link_repo))
        .route("/api/new-repo", post(new_repo))
        .route("/api/start", get(start::state))
        .route("/api/start/machine", put(start::machine))
        .route("/api/start/repos", get(start::repos))
        .route("/api/start/folder", post(start::share_folder))
        .route("/api/repos/{name}", delete(unlink_repo))
        .route("/api/repos/{name}/sync", post(sync_repo))
        .route("/api/repos/{name}/pr", post(open_pr))
        .route(
            "/api/repos/{name}/add-ci",
            get(add_ci_offer).post(add_ci_open),
        )
        .route("/api/repos/{name}/proof", get(branch_proof))
        .route("/api/repos/{name}/changes", get(branch_changes))
        .route(
            "/api/repos/{name}/branches",
            get(repo_branches).delete(delete_task_branch),
        )
        .route(
            "/api/repos/{name}/skill",
            get(repo_skill::get_skill)
                .put(repo_skill::save_skill)
                .delete(repo_skill::remove_skill),
        )
        .route(
            "/api/repos/{name}/skill/draft",
            post(repo_skill::draft_skill).delete(repo_skill::discard_draft),
        )
        .route(
            "/api/tracker",
            get(tracker_state).put(link_tracker).delete(unlink_tracker),
        )
        .route("/api/tracker/items", get(tracker_items))
        .route("/api/tracker/repo", get(tracker_repo))
        .route("/api/tracker/issues/{number}", get(tracker_issue))
        .route("/api/tracker/add", post(add_to_board))
        .route("/api/tracker/sync", post(sync_tracker))
        .route("/api/skills", get(list_skills).post(tools::add_skill))
        .route(
            "/api/skills/{name}",
            get(skill_text).delete(tools::remove_skill),
        )
        .route("/api/agents", post(tools::add_agent))
        .route(
            "/api/agents/{name}",
            get(agent_def).delete(tools::remove_agent),
        )
        .route(
            "/api/plugins",
            get(tools::list_plugins).post(tools::install_plugin),
        )
        .route("/api/plugin-preview", post(tools::preview_plugin))
        .route(
            "/api/plugins/{name}",
            delete(tools::remove_plugin).patch(tools::toggle_plugin),
        )
        .route("/api/plugins/{name}/update", post(tools::update_plugin))
        .route("/api/mcp", get(tools::mcp_state).post(tools::offer_mcp))
        .route("/api/mcp/parse", post(tools::parse_mcp))
        .route(
            "/api/mcp/{share}/{name}",
            delete(tools::remove_mcp).patch(tools::edit_mcp),
        )
        .route(
            "/api/shares/{name}/team",
            put(tools::set_team).delete(tools::remove_team),
        )
        .route("/api/shares/{name}/tasks", put(tools::set_task_limit))
        .route("/api/shares/{name}/checks", put(checks::save_checks))
        .route(
            "/api/shares/{name}/checks/proposed",
            get(checks::proposed_checks),
        )
        .route("/api/shares/{name}/checks/try", post(checks::try_checks))
        .route(
            "/api/shares/{name}/pull-requests",
            put(tools::set_pull_requests),
        )
        .route("/api/reviews", get(tools::reviews).post(tools::set_reviews))
        .route("/api/squads", post(save_squad))
        .route("/api/squads/{name}", delete(remove_squad))
        .route("/api/projects", post(save_project))
        .route("/api/projects/{name}", delete(remove_project))
        .route("/api/workers", get(workers::list).post(workers::create))
        .route(
            "/api/workers/{name}",
            delete(workers::delete).patch(workers::edit),
        )
        .route("/api/workers/{name}/start", post(workers::start))
        .route("/api/workers/{name}/stop", post(workers::stop))
        .route("/api/workers/{name}/pause", post(workers::pause))
        .route("/api/workers/{name}/control", post(workers::control))
        .route("/api/workers/{name}/resume", post(workers::resume))
        .route(
            "/api/workers/{name}/models",
            get(models::get_worker).put(models::put_worker),
        )
        .route("/api/models", get(models::get_own).put(models::put_own))
        .route("/api/sign-in/copilot", post(workers::sign_in_copilot))
        .route("/api/workiq", get(workiq::state).delete(workiq::sign_out))
        .route("/api/workiq/doctor", post(workiq::doctor))
        .route("/api/workiq/sign-in", post(workiq::sign_in))
        .route("/api/workiq/budget", put(workiq::budget))
        .route("/api/workiq/agents", get(workiq::agents))
        .route("/api/standin", get(standin::state).put(standin::change))
        .route(
            "/api/standin/topics/{name}",
            put(standin::put_topic).delete(standin::delete_topic),
        )
        .route("/api/standin/never", post(standin::add_never))
        .route(
            "/api/standin/never/{subject}",
            delete(standin::remove_never),
        )
        .route("/api/standin/try", post(standin::try_question))
        .route("/api/standin/queue", get(standin::queue_list))
        .route("/api/standin/queue/{id}/done", post(standin::queue_done))
        .route(
            "/api/standin/queue/{id}/answer",
            post(standin::queue_answer),
        )
        .route("/api/standin/log", get(standin::log_list))
        .route("/api/standin/digest", get(standin::digest_view))
        .route(
            "/api/connect",
            get(connect::state)
                .post(connect::turn_on)
                .delete(connect::turn_off),
        )
        .route("/api/ui-hosts/{host}", delete(hosts::remove))
        .route("/api/trust", post(allow_peer))
        .route("/api/trust/{id}", delete(remove_peer).put(change_peer))
        .route("/api/trust/{id}/ignore", post(ignore_peer))
        .route("/api/trust/{id}/pause", put(change_peer_pause))
        .route("/api/trust/{id}/caps", put(change_peer_caps))
        .route("/api/invites", get(invites::list).post(invites::create))
        .route("/api/invites/{name}", delete(invites::revoke))
        .route("/api/factory/templates", get(factory::list_templates))
        .route("/api/factory/drafts", post(factory::create_draft))
        .route(
            "/api/factory/drafts/{name}",
            get(factory::get_draft).put(factory::save_draft),
        )
        .route(
            "/api/factory/drafts/{name}/check",
            post(factory::check_draft),
        )
        .route("/api/factory/agents", get(factory::list_agents))
        .route("/api/factory/agents/{name}", get(factory::get_agent))
        .route(
            "/api/factory/agents/{name}/evaluations",
            post(factory::start_evaluation),
        )
        .route(
            "/api/factory/agents/{name}/releases",
            post(releases::request_release),
        )
        .route(
            "/api/factory/agents/{name}/releases/{version}",
            get(releases::get_release),
        )
        .route(
            "/api/factory/agents/{name}/deployments",
            post(releases::deploy_agent),
        )
        .route(
            "/api/factory/agents/{name}/rollback",
            post(releases::rollback_agent),
        )
        .route(
            "/api/factory/agents/{name}/lifecycle",
            post(releases::set_lifecycle),
        )
        .route(
            "/api/factory/agents/{name}/metrics",
            get(releases::get_metrics),
        )
        .route(
            "/api/factory/agents/{name}/budgets",
            put(releases::set_budgets),
        )
        .route("/api/factory/agents/{name}/watch", put(releases::set_watch))
        .route(
            "/api/factory/agents/{name}/improvements",
            post(factory::propose_improvement),
        )
        .route(
            "/api/factory/agents/{name}/publication",
            put(sharing::publish_agent),
        )
        .route("/api/factory/catalog", get(sharing::list_catalog))
        .route("/api/factory/imports", post(sharing::import_agent))
        .route(
            "/api/factory/evaluations/{id}",
            get(factory::get_evaluation).delete(factory::cancel_evaluation),
        )
        .route(
            "/api/develop/sessions",
            get(develop::list).post(develop::create),
        )
        .route(
            "/api/develop/sessions/{id}",
            get(develop::get).delete(develop::delete),
        )
        .route("/api/develop/sessions/{id}/messages", post(develop::send))
        .route("/api/develop/sessions/{id}/cancel", post(develop::cancel))
        .route("/api/develop/sessions/{id}/mode", post(develop::set_mode))
        .route(
            "/api/develop/sessions/{id}/follow",
            post(develop::follow::set_follow),
        )
        .route("/api/develop/approvals/{id}", post(develop::approve))
        .route("/api/develop/waiting", get(develop::after::list))
        .route("/api/develop/waiting/{id}", delete(develop::after::cancel))
        .route(
            "/api/develop/settings",
            get(develop::settings).post(develop::set_settings),
        )
        // Remote access: for this computer alone, never through an allowed host.
        .merge(tunnel::routes(&shared))
        .route_layer(middleware::from_fn_with_state(
            shared.clone(),
            sessions::require_token,
        ))
        .route("/api/session", post(sessions::create))
        // How a tab signs in here, and a GitHub sign-in at an allowed host.
        .route("/api/sign-in", get(github_sign_in::method))
        .route("/api/sign-in/github", post(github_sign_in::start))
        .route(
            "/api/sign-in/github/{flow}",
            get(github_sign_in::poll).delete(github_sign_in::cancel),
        );
    // Other agents (MCP, A2A): their own token, never the web UI's, and only at this
    // computer's own addresses, never at a host allowed for the web UI.
    let integrations = Router::new()
        .route(
            "/mcp",
            post(connect::mcp)
                .get(connect::mcp_no_stream)
                .delete(connect::mcp_no_stream),
        )
        .route("/a2a", post(connect::a2a))
        .route_layer(middleware::from_fn_with_state(
            shared.clone(),
            connect::require_integration_token,
        ))
        // The A2A agent card is public (to this machine), like any agent's.
        .route("/.well-known/agent-card.json", get(connect::agent_card))
        .route_layer(middleware::from_fn_with_state(
            shared.clone(),
            require_local_host,
        ));
    let app = Router::new()
        .route("/", get(ui_page))
        .route(
            "/app.css",
            get(|| async { asset("text/css; charset=utf-8", APP_CSS) }),
        )
        .route(
            "/app.js",
            get(|| async { asset("text/javascript; charset=utf-8", APP_JS) }),
        )
        .route(
            "/tools.js",
            get(|| async { asset("text/javascript; charset=utf-8", TOOLS_JS) }),
        )
        .route(
            "/plan-text.js",
            get(|| async { asset("text/javascript; charset=utf-8", PLAN_TEXT_JS) }),
        )
        .route(
            "/plan-colors.js",
            get(|| async { asset("text/javascript; charset=utf-8", PLAN_COLORS_JS) }),
        )
        .route(
            "/plan-suggest.js",
            get(|| async { asset("text/javascript; charset=utf-8", PLAN_SUGGEST_JS) }),
        )
        .route(
            "/plan-tree.js",
            get(|| async { asset("text/javascript; charset=utf-8", PLAN_TREE_JS) }),
        )
        .route(
            "/plan-graph.js",
            get(|| async { asset("text/javascript; charset=utf-8", PLAN_GRAPH_JS) }),
        )
        .route(
            "/plan-designer.js",
            get(|| async { asset("text/javascript; charset=utf-8", PLAN_DESIGNER_JS) }),
        )
        .route(
            "/chat-audience.js",
            get(|| async { asset("text/javascript; charset=utf-8", CHAT_AUDIENCE_JS) }),
        )
        .route(
            "/markdown.js",
            get(|| async { asset("text/javascript; charset=utf-8", MARKDOWN_JS) }),
        )
        .route(
            "/md-preview.js",
            get(|| async { asset("text/javascript; charset=utf-8", MD_PREVIEW_JS) }),
        )
        .route(
            "/models.js",
            get(|| async { asset("text/javascript; charset=utf-8", MODELS_JS) }),
        )
        .route(
            "/branches.js",
            get(|| async { asset("text/javascript; charset=utf-8", BRANCHES_JS) }),
        )
        .route(
            "/resume.js",
            get(|| async { asset("text/javascript; charset=utf-8", RESUME_JS) }),
        )
        .route(
            "/task-clear.js",
            get(|| async { asset("text/javascript; charset=utf-8", TASK_CLEAR_JS) }),
        )
        .route(
            "/layout.js",
            get(|| async { asset("text/javascript; charset=utf-8", LAYOUT_JS) }),
        )
        .route(
            "/settings.js",
            get(|| async { asset("text/javascript; charset=utf-8", SETTINGS_JS) }),
        )
        .route(
            "/start.js",
            get(|| async { asset("text/javascript; charset=utf-8", START_JS) }),
        )
        .route(
            "/plan-family.js",
            get(|| async { asset("text/javascript; charset=utf-8", PLAN_FAMILY_JS) }),
        )
        .route(
            "/m365.js",
            get(|| async { asset("text/javascript; charset=utf-8", M365_JS) }),
        )
        .route(
            "/link.js",
            get(|| async { asset("text/javascript; charset=utf-8", LINK_JS) }),
        )
        .route(
            "/menu.js",
            get(|| async { asset("text/javascript; charset=utf-8", MENU_JS) }),
        )
        .route(
            "/avatars.js",
            get(|| async { asset("text/javascript; charset=utf-8", AVATARS_JS) }),
        )
        .route(
            "/plan-builder.js",
            get(|| async { asset("text/javascript; charset=utf-8", PLAN_BUILDER_JS) }),
        )
        .route(
            "/workers.js",
            get(|| async { asset("text/javascript; charset=utf-8", WORKERS_JS) }),
        )
        .route(
            "/connect.js",
            get(|| async { asset("text/javascript; charset=utf-8", CONNECT_JS) }),
        )
        .route(
            "/standin.js",
            get(|| async { asset("text/javascript; charset=utf-8", STANDIN_JS) }),
        )
        .route(
            "/develop.js",
            get(|| async { asset("text/javascript; charset=utf-8", DEVELOP_JS) }),
        )
        .route(
            "/factory.js",
            get(|| async { asset("text/javascript; charset=utf-8", FACTORY_JS) }),
        )
        .route(
            "/factory-share.js",
            get(|| async { asset("text/javascript; charset=utf-8", FACTORY_SHARE_JS) }),
        )
        .route(
            "/tunnel.js",
            get(|| async { asset("text/javascript; charset=utf-8", TUNNEL_JS) }),
        )
        .route(
            "/docs.js",
            get(|| async { asset("text/javascript; charset=utf-8", DOCS_JS) }),
        )
        .route(
            "/idea.js",
            get(|| async { asset("text/javascript; charset=utf-8", IDEA_JS) }),
        )
        .route(
            "/repo-skill.js",
            get(|| async { asset("text/javascript; charset=utf-8", REPO_SKILL_JS) }),
        )
        // Outside the token check: the documents sandbox loads them, and they hold no
        // secrets (see crate::docs).
        .route("/docs-sandbox/{file}", get(docs_sandbox_file))
        // Outside the token check: the unguessable capability in the path is the
        // authorization, and the content runs in a CSP sandbox (see crate::preview).
        .route("/preview/{cap}", get(preview_root))
        .route("/preview/{cap}/", get(preview_index))
        .route("/preview/{cap}/{*path}", get(preview_file))
        .merge(api)
        .merge(integrations)
        .layer(middleware::from_fn_with_state(
            shared.clone(),
            require_ui_host,
        ))
        .with_state(shared.clone());

    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .context("binding the UI server")?;
    let port = listener.local_addr()?.port();
    shared.port.store(port, Ordering::Relaxed);
    let url = format!("http://127.0.0.1:{port}/#t={token}");
    let link_path = shared.info.profile.ui_link_path();
    crate::store::write_atomic_private(&link_path, url.as_bytes())?;
    // Tells `proofkin connect` where other agents reach this agent.
    let _ = std::fs::write(shared.info.profile.ui_port_path(), port.to_string());
    let agent = shared.agent.clone();
    let task = tokio::spawn(async move {
        let served = tokio::select! {
            result = async {
                axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await
            } => result.context("serving the web UI"),
            _ = agent.wait_stopped() => Ok(()),
        };
        let removed = match std::fs::remove_file(&link_path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("removing {}", link_path.display())),
        };
        served.and(removed)
    });
    shared.system("info", "Agent started");
    // Existing accountless peers that already used account-backed access stay working once,
    // but only by acquiring an explicit ownership mark.
    match crate::trust::upgrade_profile_peer_owners(&shared.info.profile) {
        Ok(Some((text, peers))) => {
            for peer in peers {
                shared.agent.allow(peer);
            }
            shared.system("warn", text);
        }
        Ok(None) => {}
        Err(e) => shared.system(
            "warn",
            format!("Could not migrate the peer ownership marks: {e:#}"),
        ),
    }
    // Once, after the upgrade that stopped a typed GitHub login making a peer the owner's own
    // (#1325): the feed names the peers that keep working by the one mark.
    match crate::trust::upgrade_profile_own_marks(&shared.info.profile) {
        Ok(Some((text, peers))) => {
            for peer in peers {
                shared.agent.allow(peer);
            }
            shared.system("warn", text);
        }
        Ok(None) => {}
        Err(e) => shared.system(
            "warn",
            format!("Could not mark the peers that are your own: {e:#}"),
        ),
    }
    // Once, after the upgrade that made MCP offers per peer: what stopped for other people.
    match crate::shares::upgrade_profile_mcp_offers(&shared.info.profile) {
        Ok(Some(text)) => shared.system("warn", text),
        Ok(None) => {}
        Err(e) => shared.system("warn", format!("Could not check the MCP offers: {e:#}")),
    }
    tunnel::resume(&shared);
    if shared.listens_wide {
        shared.system(
            "warn",
            format!(
                "The web UI listens on {}:{port}, not only on this computer's 127.0.0.1: keep \
                 its port reachable by nothing but your reverse proxy. Only requests from the \
                 computer itself count as this computer's; any other needs an allowed host and \
                 its sign-in.",
                bind.ip()
            ),
        );
    }
    let hosts = shared.ui_hosts();
    if !hosts.is_empty() {
        let these = if hosts.len() == 1 {
            "this host"
        } else {
            "these hosts"
        };
        shared.system(
            "warn",
            format!(
                "The web UI also answers at {these}, besides this computer: {}. A tab there signs in with GitHub as an account this profile allows, or with this agent's link at a host added with --no-github-sign-in. Remove a host when you're done, under This agent › Web UI, or with: proofkin ui hosts remove <host> --profile {}",
                hosts.join(", "),
                shared.info.profile.name
            ),
        );
    }
    Ok(UiServer {
        url,
        task,
        #[cfg(test)]
        shared,
    })
}

/// Tells the page when a digital worker's process starts or ends, and the feed when
/// one stops on its own.
fn watch_workers(shared: &AppState) {
    let Some(supervisor) = shared.info.workers.clone() else {
        return;
    };
    let mut changes = supervisor.subscribe();
    let pump = shared.clone();
    tokio::spawn(async move {
        // When each worker last stopped on its own, once said: its start again changing
        // or being cancelled is no new stop.
        let mut said = HashMap::new();
        loop {
            let name = match changes.recv().await {
                Ok(name) => Some(name),
                Err(broadcast::error::RecvError::Lagged(_)) => None,
                Err(broadcast::error::RecvError::Closed) => return,
            };
            if let Some(name) = name
                && let Ok(worker) = crate::workers::worker_of(&pump.info.profile, &name)
                && let crate::workers::Process::Exited {
                    at_ms,
                    code,
                    restart_at_ms,
                    ..
                } = supervisor.process(&worker)
                && said.insert(name.clone(), at_ms) != Some(at_ms)
            {
                let again = restart_at_ms
                    .map(|again| {
                        let wait = u64::try_from(again.saturating_sub(at_ms)).unwrap_or(u64::MAX);
                        format!(
                            "; it starts again in {}",
                            crate::workers::wait_in_words(Duration::from_millis(wait))
                        )
                    })
                    .unwrap_or_default();
                pump.system(
                    "warn",
                    format!(
                        "Digital worker {name} stopped on its own{}{again}; its log is under Digital workers",
                        code.map(|c| format!(" (exit code {c})")).unwrap_or_default()
                    ),
                );
            }
            pump.send(json!({ "type": "workers" }));
        }
    });
}

fn watch_keep_awake(shared: &AppState) {
    if let Some(keeper) = shared.agent.keep_awake() {
        tokio::spawn(forward_keep_awake(
            Arc::downgrade(shared),
            keeper.watch(),
            Notifier::of,
        ));
    }
}

async fn forward_keep_awake(
    shared: Weak<Shared>,
    mut updates: mpsc::UnboundedReceiver<Snapshot>,
    mut notices: impl FnMut(&Profile) -> Option<Arc<Notifier>>,
) {
    let mut warnings = SleepWarnings::default();
    while let Some(status) = updates.recv().await {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        shared.send(json!({ "type": "keep-awake", "keep_awake": status }));
        let Some(text) = warnings.update(status) else {
            continue;
        };
        shared.push_feed(json!({
            "kind": "system", "level": "warn", "text": text,
            "action": "keep-awake-on-battery",
        }));
        if let Some(notifier) = notices(&shared.info.profile) {
            let feed = Arc::downgrade(&shared);
            tokio::spawn(async move {
                if let Err(error) = notifier.send_sleep_warning(&text).await
                    && let Some(shared) = feed.upgrade()
                {
                    let error = crate::runs::one_line(&error.to_string());
                    let (error, _) = crate::redact::redact(&error);
                    shared.system(
                        "warn",
                        format!("The Microsoft 365 sleep warning wasn't sent: {error}"),
                    );
                }
            });
        }
    }
}

async fn ui_page(State(s): State<AppState>) -> Response {
    asset(
        "text/html; charset=utf-8",
        INDEX_HTML
            .replace("{{version}}", env!("CARGO_PKG_VERSION"))
            .replace("{{profile}}", &s.info.profile.name),
    )
}

fn asset(content_type: &'static str, body: impl IntoResponse) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'self'; style-src 'self'; script-src 'self'; img-src 'self' data:; frame-ancestors 'none'",
            ),
        ],
        body,
    )
        .into_response()
}

fn is_capability(cap: &str) -> bool {
    cap.len() == 32 && cap.bytes().all(|b| b.is_ascii_hexdigit())
}

fn no_preview() -> Response {
    (
        StatusCode::NOT_FOUND,
        "There is no such preview (previews expire after 2 hours).",
    )
        .into_response()
}

async fn preview_root(Path(cap): Path<String>) -> Response {
    if !is_capability(&cap) {
        return no_preview();
    }
    axum::response::Redirect::permanent(&format!("/preview/{cap}/")).into_response()
}

async fn preview_index(State(s): State<AppState>, Path(cap): Path<String>) -> Response {
    serve_preview(&s, &cap, "")
}

async fn preview_file(
    State(s): State<AppState>,
    Path((cap, path)): Path<(String, String)>,
) -> Response {
    serve_preview(&s, &cap, &path)
}

/// A prototype file, in a CSP sandbox: an opaque origin without network access, so
/// it can't reach this UI's API or token.
fn serve_preview(s: &Shared, cap: &str, path: &str) -> Response {
    match s.previews.serve(cap, path) {
        Some((kind, body, csp)) => (
            [
                (header::CONTENT_TYPE, kind),
                (header::CACHE_CONTROL, "no-store"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CONTENT_SECURITY_POLICY, csp),
                (header::REFERRER_POLICY, "no-referrer"),
            ],
            body,
        )
            .into_response(),
        None => no_preview(),
    }
}

#[derive(Deserialize)]
struct PreviewBody {
    /// A folder this agent shares: its prototype, decks and design documents now.
    share: Option<String>,
    /// A saved run and step: what the step's patch created.
    run: Option<String>,
    step: Option<String>,
    /// An open approval request that came with something to preview.
    approval: Option<u64>,
}

/// Opens a sandboxed preview of a UX prototype or a review pack; returns its
/// capability URL.
async fn create_preview(
    State(s): State<AppState>,
    Json(body): Json<PreviewBody>,
) -> Result<Json<Value>, ApiError> {
    let files = if let Some(id) = body.approval {
        s.agent
            .approval_preview(id)
            .ok_or_else(|| bad_request("that approval request has nothing to preview"))?
    } else if let (Some(run), Some(step)) = (&body.run, &body.step) {
        validate_name(run)
            .and(validate_name(step))
            .map_err(|_| bad_request("invalid run or step"))?;
        let path = s
            .info
            .profile
            .runs_dir()
            .join(run)
            .join(format!("{step}.patch"));
        let patch = std::fs::read_to_string(path)
            .map_err(|_| bad_request(format!("run {run} has no patch for step {step}")))?;
        crate::preview::site(&crate::preview::sources_from_patch(&patch))
    } else if let Some(name) = &body.share {
        let path = s
            .agent
            .shares()
            .get(name)
            .map(|share| share.path.clone())
            .ok_or_else(|| bad_request(format!("this agent shares no folder '{name}'")))?;
        tokio::task::spawn_blocking(move || {
            crate::preview::site(&crate::preview::sources_from_dir(&path))
        })
        .await
        .map_err(internal)?
    } else {
        return Err(bad_request("give a share, a run and step, or an approval"));
    };
    let cap = s.previews.add(files).ok_or_else(|| {
        bad_request(
            "there is nothing to preview (no prototype/index.html, review/ decks or design/ documents)",
        )
    })?;
    Ok(Json(json!({ "url": format!("/preview/{cap}/") })))
}

/// A file of the documents sandbox (the reader, its styles, the Markdown renderer and the
/// vendored Mermaid), served under the sandbox's policy (see [`crate::docs`]).
async fn docs_sandbox_file(Path(file): Path<String>) -> Response {
    let (kind, body) = match file.as_str() {
        "docs-reader.js" => ("text/javascript; charset=utf-8", DOCS_READER_JS),
        "docs-reader.css" => ("text/css; charset=utf-8", DOCS_READER_CSS),
        "markdown.js" => ("text/javascript; charset=utf-8", MARKDOWN_JS),
        "mermaid.min.js" => ("text/javascript; charset=utf-8", MERMAID_JS),
        _ => return (StatusCode::NOT_FOUND, "There is no such file.").into_response(),
    };
    (
        [
            (header::CONTENT_TYPE, kind),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_SECURITY_POLICY, crate::docs::DOCS_CSP),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        body,
    )
        .into_response()
}

#[derive(Deserialize)]
struct DocumentsBody {
    /// A saved run: the documents its steps' patches created (one step's with `step`).
    run: Option<String>,
    step: Option<String>,
    /// A folder this agent shares: its documents now.
    share: Option<String>,
    /// A linked repository (its folder name), at `branch` (default: the one it tracks) or
    /// at pull request `pull`'s head.
    repo: Option<String>,
    branch: Option<String>,
    pull: Option<u64>,
    /// A project (#1158): the documents of each of its repositories, at the branch its clone
    /// tracks when it is linked, else at its default branch.
    project: Option<String>,
}

/// Opens the Documents view of a run's result, a shared folder, a linked repository or a
/// project (see [`crate::docs`]): returns its sandbox's address, what it shows and the
/// documents' paths, with the findings of a model's review among them. The documents' text
/// goes only to the sandbox.
async fn open_documents(
    State(s): State<AppState>,
    Json(body): Json<DocumentsBody>,
) -> Result<Json<Value>, ApiError> {
    let (docs, title, source) = if let Some(run) = &body.run {
        validate_name(run).map_err(|_| bad_request("invalid run"))?;
        if let Some(step) = &body.step {
            validate_name(step).map_err(|_| bad_request("invalid step"))?;
        }
        let dir = s.info.profile.runs_dir();
        let record = RunRecord::load(&dir, run)
            .map_err(|_| bad_request(format!("there is no run {run}")))?;
        let steps: Vec<String> = match &body.step {
            Some(step) => vec![step.clone()],
            None => record.steps.iter().map(|st| st.step.id.clone()).collect(),
        };
        let patches: Vec<String> = steps
            .iter()
            .filter_map(|step| {
                std::fs::read_to_string(dir.join(run).join(format!("{step}.patch"))).ok()
            })
            .collect();
        let source = match &body.step {
            Some(step) => format!("run {run}, step {step}"),
            None => format!("run {run}"),
        };
        let title = Some(record.title()).filter(|t| !t.is_empty());
        (
            crate::docs::from_patches(patches.iter().map(String::as_str)),
            title.unwrap_or_else(|| format!("Run {run}")),
            source,
        )
    } else if let Some(name) = &body.share {
        let path = s
            .agent
            .shares()
            .get(name)
            .map(|share| share.path.clone())
            .ok_or_else(|| bad_request(format!("this agent shares no folder '{name}'")))?;
        let docs = tokio::task::spawn_blocking(move || crate::docs::from_dir(&path))
            .await
            .map_err(internal)?;
        (docs, name.clone(), format!("shared folder {name}"))
    } else if let Some(name) = &body.repo {
        let (repo, creds) = linked(&s, name)?;
        let branch = body
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty());
        let at = match (body.pull, branch) {
            (Some(number), _) => crate::docs::At::Pull(number),
            (None, Some(branch)) => crate::docs::At::Branch(branch.to_owned()),
            (None, None) => crate::docs::At::Branch(repo.branch.clone()),
        };
        let api = crate::tracker::GhApi::new(creds);
        let (docs, label) = crate::docs::from_github(&api, &repo.slug, &at)
            .await
            .map_err(|e| bad_request(format!("{e:#}")))?;
        (docs, repo.slug.clone(), label)
    } else if let Some(name) = &body.project {
        let profile = s.info.profile.reload().map_err(internal)?;
        let project = crate::project::ProjectStore::load(&profile.projects_path())
            .map_err(internal)?
            .find(name)
            .map_err(bad_request)?
            .clone();
        let linked = crate::github::RepoStore::load(&profile.repos_path()).map_err(internal)?;
        let creds = profile
            .github()
            .map_err(|e| bad_request(format!("{e:#}")))?;
        let api = crate::tracker::GhApi::new(creds);
        let (mut repos, mut labels, mut unread) = (Vec::new(), Vec::new(), Vec::new());
        for slug in &project.repos {
            let branch = linked
                .repos
                .iter()
                .find(|r| r.slug.eq_ignore_ascii_case(slug))
                .map_or("HEAD", |r| r.branch.as_str());
            let at = crate::docs::At::Branch(branch.to_owned());
            match crate::docs::from_github(&api, slug, &at).await {
                Ok((docs, label)) => {
                    repos.push((slug.clone(), docs));
                    labels.push(label);
                }
                Err(e) => unread.push(format!("{slug}: {e:#}")),
            }
        }
        if repos.is_empty() {
            return Err(bad_request(unread.join("; ")));
        }
        let mut source = format!("project {name}: {}", labels.join(", "));
        if !unread.is_empty() {
            source += &format!(" (not read: {})", unread.join("; "));
        }
        (crate::docs::combine(&repos), name.clone(), source)
    } else {
        return Err(bad_request(
            "give a run, a shared folder, a linked repository with a branch or pull request, \
             or a project",
        ));
    };
    let paths: Vec<&str> = crate::docs::ordered(&docs)
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    if paths.is_empty() {
        return Err(bad_request(crate::docs::NONE_HERE));
    }
    let site = crate::docs::site(&title, &source, &docs);
    let cap = s
        .previews
        .add_with_policy(site, crate::docs::DOCS_CSP)
        .ok_or_else(|| internal("the documents' page is missing"))?;
    // A model's review (#1041): its findings, as text, for the owner to pick from.
    let findings: Vec<Value> = crate::docs_review::findings_in(&docs)
        .iter()
        .map(crate::docs_review::Finding::json)
        .collect();
    Ok(Json(json!({
        "url": format!("/preview/{cap}/"),
        "title": title,
        "source": source,
        "documents": paths,
        "review": docs.contains_key(crate::docs_review::REVIEW),
        "findings": findings,
    })))
}

/// The request's `Host`, if it has one.
fn host_of(req: &Request) -> &str {
    host_in(req.headers())
}

/// The `Host` among `headers`, if there is one.
fn host_in(headers: &axum::http::HeaderMap) -> &str {
    headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
}

/// Whether `host` is this loopback server's own address.
fn is_local_host(s: &Shared, host: &str) -> bool {
    let port = s.port.load(Ordering::Relaxed);
    host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}")
}

/// Whether a request from `peer` may be this computer's: always when the web UI listens on
/// loopback alone, and otherwise (--ui-listen) only from a loopback address, so that no
/// other machine or container reaches it as `127.0.0.1` without the sign-in.
fn from_this_computer(listens_wide: bool, peer: Option<SocketAddr>) -> bool {
    !listens_wide || peer.is_some_and(|peer| peer.ip().to_canonical().is_loopback())
}

/// The address a request came from, as the server saw it.
fn peer_of(req: &Request) -> Option<SocketAddr> {
    req.extensions()
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
        .map(|info| info.0)
}

/// Whether `req` came straight to this server's own address from this computer.
fn is_local_request(s: &Shared, req: &Request) -> bool {
    !proxy::is_forwarded(req.headers())
        && is_local_host(s, host_of(req))
        && from_this_computer(s.listens_wide, peer_of(req))
}

/// Rejects requests whose Host isn't this loopback server (DNS-rebinding defense), and every
/// request a proxy forwarded, whatever its Host (see [`proxy`]).
async fn require_local_host(State(s): State<AppState>, req: Request, next: Next) -> Response {
    if is_local_request(&s, &req) {
        next.run(req).await
    } else {
        (StatusCode::FORBIDDEN, "forbidden host").into_response()
    }
}

/// Rejects requests whose Host isn't this loopback server or a host the profile allows for
/// the web UI (DNS-rebinding defense; see [`hosts`]). A request a proxy forwarded is never
/// this computer's, and one whose Host the proxy rewrote is refused with how to fix the proxy
/// (see [`proxy`]).
async fn require_ui_host(State(s): State<AppState>, req: Request, next: Next) -> Response {
    let host = host_of(&req);
    let allowed = match proxy::route(req.headers(), host) {
        proxy::Route::Direct => is_local_request(&s, &req) || s.ui_host_allowed(host),
        proxy::Route::Proxied => s.ui_host_allowed(host),
        proxy::Route::Rewritten(forwarded) => {
            return proxy::refuse(&s, req.uri().path(), &forwarded);
        }
    };
    if allowed {
        next.run(req).await
    } else {
        (StatusCode::FORBIDDEN, "forbidden host").into_response()
    }
}

async fn state(State(s): State<AppState>) -> Json<Value> {
    // Serialize the task and peer snapshots with their publishers. Read the watermark
    // before the other fields so it cannot cover an update the snapshot missed.
    let listed = s.listed_peers.lock().unwrap();
    let (seq, tasks) = {
        let tasks = s.tasks.lock().unwrap();
        let seq = *s.event_seq.lock().unwrap();
        (seq, tasks.clone())
    };
    let listing = s.peer_listing();
    let mut v = s.peers_json(&listing);
    drop(listed);
    v["seq"] = json!(seq);
    v["me"] = s.me_json();
    v["feed"] = {
        let mut feed = s.feed.lock().unwrap();
        listing.prune_ignored_refusals(&mut feed);
        json!(*feed)
    };
    v["tasks"] = json!(tasks);
    v["approvals"] = approvals_json(&s);
    let profile = s.profile_now();
    let (links, auto_resumes) = s.run_lists(&profile);
    v["auto_resumes"] = auto_resumes;
    v["run_links"] = links;
    v["builtin_checks"] = crate::spec::BUILT_IN_CHECKS
        .iter()
        .map(|name| json!({ "name": name, "about": crate::spec::about(name) }))
        .collect();
    Json(v)
}

async fn events_stream(
    State(s): State<AppState>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    live_events(s.tx.subscribe())
}

/// A page's live stream: the messages sent from now on, until the channel closes or the
/// stream's lifetime is up (see [`page_stream`]). A page too slow to keep up misses those it
/// fell behind on and goes on with the rest.
fn live_events(
    rx: broadcast::Receiver<String>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let stream = BroadcastStream::new(rx)
        .filter_map(|msg| msg.ok())
        .map(|msg| Ok(SseEvent::default().data(msg)));
    page_stream(stream).keep_alive(page_keep_alive())
}

/// A page's stream says it is still open every 15 seconds while nothing else is sent, as a
/// `keepalive` event: a page sees an event, but not a comment, so it can tell a stream a
/// relay holds back from a quiet one (#1080).
fn page_keep_alive() -> KeepAlive {
    KeepAlive::new().interval(Duration::from_secs(15)).event(
        SseEvent::default()
            .event("keepalive")
            .data(r#"{"type":"keepalive"}"#),
    )
}

/// How long a page waits before it opens a live stream again once it drops.
const STREAM_RETRY: Duration = Duration::from_secs(3);

/// How long a live stream stays open by default (see [`stream_lifetime`]).
const STREAM_LIFETIME: Duration = Duration::from_secs(600);

/// How long each live stream stays open before the agent ends it:
/// `PROOFKIN_UI_STREAM_SECS` seconds, or 10 minutes. A relay such as a Dev Tunnel may never
/// say that a tab went away, and would carry every event to it until the relay restarts; a
/// bounded stream stops within this time (#1080).
fn stream_lifetime() -> Duration {
    static LIFETIME: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
    *LIFETIME.get_or_init(|| {
        crate::profile::env_setting("UI_STREAM_SECS")
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&secs| secs > 0)
            .map_or(STREAM_LIFETIME, Duration::from_secs)
    })
}

/// Every live stream (`text/event-stream`): an opening message, then `events` until the
/// stream's lifetime is up (see [`stream_lifetime`]). The opening (the comment `: open` and
/// `retry: 3000`) goes out as soon as the stream opens, before any event, so a proxy that
/// holds a response's headers until its first body chunk, such as a Dev Tunnel, passes them
/// on at once rather than with the first event (#1000). An A2A client subscribes again to a
/// task still running.
fn live_stream<S>(events: S) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>>
where
    S: Stream<Item = Result<SseEvent, Infallible>> + Send + 'static,
{
    bounded_stream(events, None)
}

/// A page's live stream: [`live_stream`], ending with a `reopen` event, on which the page
/// opens the stream again at once and reloads what it shows, so it misses no change made
/// while the stream was closed.
fn page_stream<S>(events: S) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>>
where
    S: Stream<Item = Result<SseEvent, Infallible>> + Send + 'static,
{
    bounded_stream(
        events,
        Some(
            SseEvent::default()
                .event("reopen")
                .data(r#"{"type":"reopen"}"#),
        ),
    )
}

fn bounded_stream<S>(
    events: S,
    last: Option<SseEvent>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>>
where
    S: Stream<Item = Result<SseEvent, Infallible>> + Send + 'static,
{
    let opening = SseEvent::default().comment("open").retry(STREAM_RETRY);
    let events = futures_util::StreamExt::take_until(events, tokio::time::sleep(stream_lifetime()));
    Sse::new(
        tokio_stream::once(Ok(opening))
            .chain(events)
            .chain(tokio_stream::iter(last.map(Ok))),
    )
}

#[derive(Deserialize)]
struct TaskBody {
    provider: Provider,
    prompt: String,
    /// "local", "auto" (first peer serving the provider), a peer endpoint id, or
    /// "#squad" (the squad's least busy member that can run it; "#any": any peer on the
    /// allowlist).
    target: String,
    /// For peers: the shared folder to run in (default: their `data` folder).
    share: Option<String>,
    /// For peers: MCP servers of that folder the model may use.
    #[serde(default)]
    mcp: Vec<String>,
    /// For peers: the folder's checks their runtime runs after the model, as evidence.
    #[serde(default)]
    checks: Vec<String>,
    /// Model attempts while the checks fail (default 1).
    #[serde(default)]
    attempts: Option<u32>,
    /// The model it runs on (default: the agent's or the peer's default).
    #[serde(default)]
    model: Option<String>,
    /// The reasoning effort it works at (default: the agent's or the peer's default).
    #[serde(default)]
    effort: Option<String>,
}

async fn create_task(
    State(s): State<AppState>,
    Json(body): Json<TaskBody>,
) -> Result<Json<Value>, ApiError> {
    start_task(&s, body, None).map(|view| Json(json!(view)))
}

/// Starts a task on this agent or a peer; it shows up as a task, updated live.
/// `via`: another agent started it (over MCP or A2A).
fn start_task(
    s: &AppState,
    body: TaskBody,
    via: Option<&'static str>,
) -> Result<TaskView, ApiError> {
    start_task_with(s, body, via, false)
}

fn start_task_with(
    s: &AppState,
    body: TaskBody,
    via: Option<&'static str>,
    chat: bool,
) -> Result<TaskView, ApiError> {
    let prompt = body.prompt.trim().to_owned();
    if prompt.is_empty() {
        return Err(bad_request("prompt is empty"));
    }
    let mut task = LlmTask::new(body.provider, prompt.clone());
    task.title = Some(crate::llm::title_of(&prompt));
    if let Some(model) = body
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        crate::models::check_name(model).map_err(|e| bad_request(format!("{e:#}")))?;
        task.model = Some(model.to_owned());
    }
    if let Some(effort) = body
        .effort
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
    {
        crate::models::check_effort(effort).map_err(|e| bad_request(format!("{e:#}")))?;
        task.effort = Some(effort.to_ascii_lowercase());
    }
    task.exact_effort = chat && task.effort.is_some();
    task.question_only = chat;
    if body.target != "local" {
        task.mcp = body.mcp;
    }
    if !body.checks.is_empty() || body.attempts.is_some() {
        if body.target == "local" {
            return Err(bad_request(
                "checks run on a peer's runtime: pick a peer to run the task on",
            ));
        }
        if body
            .attempts
            .is_some_and(|n| !(1..=crate::evidence::MAX_ATTEMPTS).contains(&n))
        {
            return Err(bad_request(format!(
                "attempts must be 1 to {}",
                crate::evidence::MAX_ATTEMPTS
            )));
        }
        task = task.with_checks(body.checks, body.attempts);
    }
    if let Some(share) = body
        .share
        .filter(|s| !s.is_empty() && body.target != "local")
    {
        task = task.in_share(share);
    }
    enum Route {
        Local(Arc<dyn Executor>),
        Peer(iroh::EndpointId, String),
        /// A squad (by name) and where it goes first, including its reason.
        Squad(String, Box<crate::plan::Choice>),
    }
    let route = match body.target.as_str() {
        "local" => match &s.executor {
            Some(e) if e.providers().contains(&body.provider) => {
                if chat {
                    crate::models::check_chat_selection(
                        &s.agent.models(),
                        &s.agent.listed(),
                        task.provider,
                        task.model.as_deref(),
                        task.effort.as_deref(),
                    )
                    .map_err(|error| bad_request(error.to_string()))?;
                }
                Route::Local(e.clone())
            }
            _ => {
                return Err(bad_request(format!(
                    "{} is not enabled on this agent",
                    body.provider
                )));
            }
        },
        "auto" if !chat => {
            // A peer that allows the model and reasoning effort it asks for, if one does
            // (their hello says); else the first, which says why it refuses.
            let admits = |p: &PeerInfo| {
                crate::models::choice(&p.models, body.provider)
                    .admits(task.model.as_deref(), task.effort.as_deref())
            };
            let peer = s
                .agent
                .peers()
                .into_iter()
                .filter(|p| p.capabilities.contains(&body.provider))
                .min_by_key(|p| (p.pause().is_some(), !admits(p)))
                .ok_or_else(|| {
                    bad_request(format!("no connected peer serves {}", body.provider))
                })?;
            if let Some(pause) = peer.pause() {
                return Err(bad_request(pause.to_string()));
            }
            Route::Peer(peer.id, peer.name)
        }
        squad if !chat && squad.starts_with('#') => {
            let squad = &squad[1..];
            let squads = SquadStore::load(&s.info.profile.squads_path()).map_err(internal)?;
            let choice = crate::plan::squad_choice(
                &s.agent,
                &squads,
                squad,
                &task,
                &std::collections::HashSet::new(),
            )
            .map_err(|e| bad_request(format!("{e:#}")))?;
            Route::Squad(squad.to_owned(), Box::new(choice))
        }
        id => {
            let Some(peer) = s.agent.peers().into_iter().find(|p| p.id.to_string() == id) else {
                if !chat && let Some(pause) = s.agent.local_peer_pause(id) {
                    return Err(bad_request(pause.to_string()));
                }
                return Err(bad_request(if chat {
                    "That responder is unavailable. Context is unavailable."
                } else {
                    "that peer is not connected"
                }));
            };
            if let Some(pause) = peer.pause() {
                return Err(bad_request(pause.to_string()));
            }
            if chat {
                if !s.agent.chat_context_peers().contains(&peer.id) {
                    return Err(bad_request(
                        "This responder can't answer chat questions safely. Context is unavailable.",
                    ));
                }
                if !peer.capabilities.contains(&task.provider) {
                    return Err(bad_request(format!(
                        "{} does not serve {}",
                        peer.name, task.provider
                    )));
                }
                if task.exact_effort && !s.agent.exact_effort_peers().contains(&peer.id) {
                    return Err(bad_request(
                        "This responder can't take an exact reasoning effort. Use its default or update it.",
                    ));
                }
                crate::models::check_chat_selection(
                    &peer.models,
                    &peer.offers,
                    task.provider,
                    task.model.as_deref(),
                    task.effort.as_deref(),
                )
                .map_err(|error| bad_request(error.to_string()))?;
            }
            Route::Peer(peer.id, peer.name)
        }
    };
    let active = s.agent.try_work_in_progress().map_err(bad_request)?;
    let id = s.next_task_id.fetch_add(1, Ordering::Relaxed);
    let target = match &route {
        Route::Local(_) => "this agent".to_owned(),
        Route::Peer(_, name) => name.clone(),
        Route::Squad(_, choice) => choice.peer.name.clone(),
    };
    let mut view = standalone_task(id, body.provider, prompt, target, via);
    if let Route::Squad(squad, choice) = &route {
        view.squad = Some(squad.clone());
        // Why the squad picked this member (machine load), until the member reports.
        view.progress = choice
            .why
            .clone()
            .map(|text| crate::protocol::Progress::new(crate::protocol::Phase::Running, text));
    }
    s.add_task(&view);

    let shared = s.clone();
    let handle = tokio::spawn(async move {
        let _work = active;
        let started = crate::runs::unix_now();
        let settled = match route {
            Route::Local(executor) => {
                let label = if task.question_only { "chat" } else { "task" };
                let _label = shared
                    .agent
                    .name_active_work(format!("{label} #{id} ({})", task.provider));
                let run = async {
                    let folder = task
                        .question_only
                        .then(crate::factory::draft::EmptyFolder::new)
                        .transpose()?;
                    let ctx = match &folder {
                        Some(folder) => TaskContext::new(Access::ReadOnly, folder.path()),
                        None => TaskContext::new(shared.info.access, shared.info.workspace.clone()),
                    };
                    if task.question_only {
                        crate::models::check_chat_selection(
                            &shared.agent.models(),
                            &shared.agent.listed(),
                            task.provider,
                            task.model.as_deref(),
                            task.effort.as_deref(),
                        )?;
                    }
                    executor.execute(&task, &ctx).await
                };
                match shared.agent.while_online(run).await {
                    Ok(ran) => Settled {
                        model: ran.shown_model(),
                        usage: ran.usage.clone(),
                        ..Settled::of(Ok(ran.output))
                    },
                    Err(e) => Settled::of(Err(e)),
                }
            }
            Route::Peer(peer, name) => {
                let delivered = deliver(&shared, id, peer, &task).await;
                settle(&shared, &name, &task, delivered, started)
            }
            Route::Squad(squad, choice) => {
                let (name, delivered) =
                    deliver_to_squad(&shared, id, &squad, choice.peer, &task).await;
                settle(&shared, &name, &task, delivered, started)
            }
        };
        finish_task(&shared, id, settled);
    });
    {
        // The task removes itself when done; insert only if it's still running.
        let mut running = s.running.lock().unwrap();
        if !handle.is_finished() {
            running.insert(id, TaskControl::Standalone(handle.abort_handle()));
        }
    }
    Ok(view)
}

fn standalone_task(
    id: u64,
    provider: Provider,
    prompt: String,
    target: String,
    via: Option<&'static str>,
) -> TaskView {
    TaskView {
        id,
        provider,
        model: None,
        usage: None,
        prompt,
        target,
        status: "running",
        output: None,
        started_ms: now_ms(),
        finished_ms: None,
        plan: None,
        step: None,
        after: Vec::new(),
        approval: false,
        owner_approval: false,
        team_step: false,
        availability: None,
        pull_request: false,
        pull: None,
        workiq: false,
        workiq_ask: None,
        evidence: None,
        preview: None,
        preview_label: None,
        via,
        run: None,
        progress: None,
        waiting_since_ms: None,
        last_round: None,
        redo: None,
        approval_wait: None,
        team: None,
        for_peer: None,
        issue: None,
        plan_issue: None,
        squad: None,
        note: None,
        resumes: None,
        shape: StepShape::default(),
        paused: StepPauses::default(),
    }
}

/// Page task `id` ended as `settled`: its card says how.
fn finish_task(shared: &Shared, id: u64, settled: Settled) {
    shared.running.lock().unwrap().remove(&id);
    shared.update_task(id, |t| {
        t.finished_ms = Some(now_ms());
        t.evidence = settled.evidence;
        t.run = settled.run;
        t.progress = None;
        t.model = settled.model;
        t.usage = settled.usage;
        match settled.result {
            Ok(out) => {
                t.status = "done";
                t.output = Some(out);
            }
            Err(e) => {
                t.status = "failed";
                t.output = Some(format!("{e:#}"));
            }
        }
    });
}

/// How a task ended, for its card: its output (or why it failed), the model that did
/// it and what it used, whether its peer signed it, and the evidence run kept of it.
struct Settled {
    result: anyhow::Result<String>,
    model: Option<String>,
    usage: Option<Usage>,
    evidence: Option<&'static str>,
    run: Option<String>,
}

impl Settled {
    fn of(result: anyhow::Result<String>) -> Self {
        Self {
            result,
            model: None,
            usage: None,
            evidence: None,
            run: None,
        }
    }
}

/// Sends `task` to `peer` as this page's task `id`; what the peer says it is doing
/// shows on the task's card.
async fn deliver(
    shared: &AppState,
    id: u64,
    peer: iroh::EndpointId,
    task: &LlmTask,
) -> anyhow::Result<crate::agent::Delivered> {
    let origin = crate::protocol::Origin {
        task: Some(id),
        ..Default::default()
    };
    deliver_with(shared, id, peer, task, origin).await
}

/// [`deliver`], saying the task is part of `origin`.
async fn deliver_with(
    shared: &AppState,
    id: u64,
    peer: iroh::EndpointId,
    task: &LlmTask,
    origin: crate::protocol::Origin,
) -> anyhow::Result<crate::agent::Delivered> {
    let delegation = shared.agent.send_task(peer, task.clone(), Some(origin))?;
    let progress = shared.clone();
    delegation
        .finish(|p| progress.update_task(id, |t| t.progress = Some(p)))
        .await
}

/// Sends `task` to `peer`, the member of squad `squad` it went to, and on to another
/// member while one turns it down or goes away before running it, as a plan step on
/// the squad moves; its card follows, saying why it moved. Returns who ran it.
async fn deliver_to_squad(
    shared: &AppState,
    id: u64,
    squad: &str,
    mut peer: PeerInfo,
    task: &LlmTask,
) -> (String, anyhow::Result<crate::agent::Delivered>) {
    let squads = SquadStore::load(&shared.info.profile.squads_path()).unwrap_or_default();
    let mut tried = std::collections::HashSet::new();
    loop {
        let delivered = deliver(shared, id, peer.id, task).await;
        if let Some(why) = crate::plan::movable(&delivered) {
            tried.insert(peer.name.clone());
            if let Ok(next) = crate::plan::squad_choice(&shared.agent, &squads, squad, task, &tried)
            {
                let mut moved = format!("moved here: {}: {why}", peer.name);
                if let Some(why) = next.why {
                    moved.push_str("; ");
                    moved.push_str(&why);
                }
                shared.update_task(id, |t| {
                    t.target = next.peer.name.clone();
                    t.progress = Some(crate::protocol::Progress::new(
                        crate::protocol::Phase::Running,
                        moved,
                    ));
                });
                peer = next.peer;
                continue;
            }
        }
        return (peer.name, delivered);
    }
}

/// What a peer's answer means for its task's card (see [`Settled`]); a task that asked
/// for checks, or whose peer committed work, is kept as an evidence run.
fn settle(
    shared: &Shared,
    peer: &str,
    task: &LlmTask,
    delivered: anyhow::Result<crate::agent::Delivered>,
    started: u64,
) -> Settled {
    let d = match delivered {
        Ok(d) => d,
        Err(e) => return Settled::of(Err(e)),
    };
    let evidence =
        d.evidence
            .is_some()
            .then_some(if d.verified { "verified" } else { "unverified" });
    let run = if RunRecord::worth_keeping(task, &d) {
        save_task_run(shared, peer, task, d.clone(), started)
    } else {
        None
    };
    Settled {
        model: d.model.clone(),
        usage: d.usage.clone(),
        evidence,
        run,
        result: if d.ok {
            Ok(d.output)
        } else {
            Err(anyhow::anyhow!("{}", d.output))
        },
    }
}

/// Saves a task delegated on its own as a one-step evidence run (see
/// [`RunRecord::for_task`]); the run's id, if it was saved.
fn save_task_run(
    shared: &Shared,
    peer: &str,
    task: &LlmTask,
    delivered: crate::agent::Delivered,
    started: u64,
) -> Option<String> {
    let mut run = RunRecord::for_task(
        shared.agent.name(),
        &shared.agent.id().to_string(),
        peer,
        task,
        delivered,
        started,
    );
    run.peer_ids = crate::runs::peer_ids(&shared.agent);
    match run.save(&shared.info.profile.runs_dir()) {
        Ok(_) => {
            let (level, text) = if run.claims.is_empty() {
                ("info", format!("{peer}'s signed commit is saved"))
            } else if run.passed() {
                ("info", run.verdict_line())
            } else {
                ("warn", run.verdict_line())
            };
            shared.system(level, format!("Evidence run {}: {text}", run.id));
            shared.runs_changed();
            shared.send(json!({ "type": "ops" }));
            Some(run.id)
        }
        Err(e) => {
            shared.system(
                "warn",
                format!("Could not save the task's evidence run: {e:#}"),
            );
            None
        }
    }
}

/// Cancels a running task, or the whole plan a step belongs to. Dropping a
/// delegation tells the peer to stop it; a local task's provider run is aborted.
async fn cancel_task(
    State(s): State<AppState>,
    Path(id): Path<u64>,
) -> Result<Json<Value>, ApiError> {
    if !cancel_running(&s, id, s.agent.name())
        .await
        .map_err(internal)?
    {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({ "error": "that task is not running" })),
        ));
    }
    let run = s
        .tasks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.id == id)
        .and_then(|t| t.run.clone());
    let mut result = json!({ "cancelled": id });
    if let Some(run) = run {
        result["run"] = json!(run);
    }
    Ok(Json(result))
}

/// Stops a task or plan. A peer's answer can win the race with a cancellation request.
async fn cancel_running(shared: &Shared, id: u64, by: &str) -> Result<bool, String> {
    let saved = {
        let mut running = shared.running.lock().unwrap();
        match running.get(&id) {
            Some(TaskControl::Plan {
                cancellation,
                saved,
            }) if cancellation.request(by) => Some(saved.clone()),
            Some(TaskControl::Standalone(handle)) => {
                handle.abort();
                running.remove(&id);
                None
            }
            _ => return Ok(false),
        }
    };
    if let Some(mut saved) = saved {
        // Wait for the runner to save the evidence and link the tasks before acknowledging.
        let end = saved
            .wait_for(Option::is_some)
            .await
            .map_err(|_| "the plan stopped before its run was saved".to_owned())?;
        return end
            .as_ref()
            .expect("the run has stopped")
            .as_ref()
            .map(|&end| end == PlanEnd::Cancelled)
            .map_err(Clone::clone);
    }
    shared.update_task(id, |t| {
        t.finished_ms = Some(now_ms());
        t.status = "cancelled";
        t.output = Some(if t.workiq {
            chat::workiq_stopped(shared, by)
        } else {
            cancelled_by(shared, by)
        });
        t.progress = None;
        t.clear_review();
    });
    Ok(true)
}

fn cancelled_by(shared: &Shared, by: &str) -> String {
    let who = if by == shared.agent.name() { "you" } else { by };
    format!("Cancelled by {who}.")
}

/// The finished plans and tasks `DELETE /api/tasks` clears, by ID: a plan with all its
/// steps, and tasks on their own.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClearTasksBody {
    #[serde(default)]
    plans: Vec<u64>,
    #[serde(default)]
    tasks: Vec<u64>,
}

/// Lets finished tasks go: without a body, every done, cancelled or skipped task (a plan's
/// steps once the whole plan has ended) but failed work (see [`finished_tasks`]), while
/// running ones stay; with a list of plans and tasks, only those, failed ones included (see
/// [`chosen_tasks`]). Other agents can no longer look up work of theirs that is let go.
/// Evidence runs stay.
async fn clear_tasks(State(s): State<AppState>, body: Bytes) -> Result<Json<Value>, ApiError> {
    let chosen = if body.trim_ascii().is_empty() {
        None
    } else {
        Some(
            serde_json::from_slice::<ClearTasksBody>(&body)
                .map_err(|e| bad_request(format!("the plans and tasks to clear: {e}")))?,
        )
    };
    let (cleared, tasks) = {
        let mut tasks = s.tasks.lock().unwrap();
        let gone = match &chosen {
            None => finished_tasks(&tasks),
            Some(chosen) => chosen_tasks(&tasks, chosen)?,
        };
        tasks.retain(|t| !gone.contains(&t.id));
        s.send(json!({ "type": "tasks", "tasks": tasks.as_slice() }));
        (gone.len(), tasks.clone())
    };
    s.unsaved.notify_one();
    Ok(Json(json!({ "cleared": cleared, "tasks": tasks })))
}

/// The IDs of every finished task but failed work (see [`failed_work`]: a failed task on its
/// own, and a plan family whose newest run failed, which stay until the owner clears them by
/// name) and the steps of a plan that goes on, or that a plan going on resumes, directly or
/// through other resumes: a plan and its resumes go together. A family whose newest run is
/// done or cancelled goes whole, its earlier failed runs with it.
fn finished_tasks(tasks: &[TaskView]) -> HashSet<u64> {
    let failed = failed_work(tasks);
    let mut going: HashSet<u64> = tasks
        .iter()
        .filter(|t| !t.finished())
        .filter_map(|t| t.plan)
        .collect();
    let plan_of_run: HashMap<&str, u64> = tasks
        .iter()
        .filter_map(|t| Some((t.run.as_deref()?, t.plan?)))
        .collect();
    loop {
        let earlier: Vec<u64> = tasks
            .iter()
            .filter(|t| t.plan.is_some_and(|p| going.contains(&p)))
            .filter_map(|t| plan_of_run.get(t.resumes.as_deref()?).copied())
            .filter(|p| !going.contains(p))
            .collect();
        if earlier.is_empty() {
            break;
        }
        going.extend(earlier);
    }
    tasks
        .iter()
        .filter(|t| t.finished() && !failed.contains(&t.id))
        .filter(|t| !t.plan.is_some_and(|p| going.contains(&p)))
        .map(|t| t.id)
        .collect()
}

/// The IDs of the tasks `chosen` names: each plan's steps and each task on its own. It
/// refuses the whole list, clearing nothing, when it names nothing, a plan or task the
/// list doesn't have, a plan's step (it goes with its plan), or a plan or task that
/// hasn't finished.
fn chosen_tasks(tasks: &[TaskView], chosen: &ClearTasksBody) -> Result<HashSet<u64>, ApiError> {
    if chosen.plans.is_empty() && chosen.tasks.is_empty() {
        return Err(bad_request("name the plans and tasks to clear"));
    }
    let missing = |what: String| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("there is no {what} in the task list") })),
        )
    };
    let mut gone = HashSet::new();
    let mut going = Vec::new();
    for &plan in &chosen.plans {
        let steps: Vec<&TaskView> = tasks.iter().filter(|t| t.plan == Some(plan)).collect();
        if steps.is_empty() {
            return Err(missing(format!("plan {plan}")));
        }
        if steps.iter().any(|t| !t.finished()) {
            going.push(format!("plan {plan}"));
        }
        gone.extend(steps.iter().map(|t| t.id));
    }
    for &id in &chosen.tasks {
        let Some(t) = tasks.iter().find(|t| t.id == id) else {
            return Err(missing(format!("task #{id}")));
        };
        if let Some(plan) = t.plan {
            return Err(bad_request(format!(
                "task #{id} is a step of plan {plan}: clear the plan"
            )));
        }
        if !t.finished() {
            going.push(format!("task #{id}"));
        }
        gone.insert(id);
    }
    if !going.is_empty() {
        let verb = if going.len() == 1 {
            "hasn't"
        } else {
            "haven't"
        };
        return Err((
            StatusCode::CONFLICT,
            Json(json!({
                "error": format!(
                    "{} {verb} finished: only finished plans and tasks can be cleared",
                    going.join(", ")
                )
            })),
        ));
    }
    Ok(gone)
}

#[derive(Deserialize)]
struct PlanBody {
    text: String,
}

#[derive(Deserialize)]
struct CreatePlanBody {
    text: String,
    /// A lead session's request to run a plan, which running this edited plan approves.
    #[serde(default)]
    develop_approval: Option<String>,
}

async fn create_plan_route(
    State(s): State<AppState>,
    Json(body): Json<CreatePlanBody>,
) -> Result<Json<Value>, ApiError> {
    if let Some(request) = body.develop_approval {
        let decided = develop::decide(&s, &request, develop::Answer::Edited(body.text)).await?;
        return Ok(Json(json!({
            "plan": decided["result"]["plan"],
            "steps": decided["result"]["steps"],
            "develop": decided["session"]["id"],
        })));
    }
    create_plan(State(s), Json(PlanBody { text: body.text })).await
}

/// Runs a plan (see [`crate::plan`]); each step shows up as a task, updated live.
/// When it ends, the run and its evidence report are saved in the profile.
async fn create_plan(
    State(s): State<AppState>,
    Json(body): Json<PlanBody>,
) -> Result<Json<Value>, ApiError> {
    s.agent.settle_peers().await;
    let started = start_plan(&s, body.text, None).map_err(bad_request)?;
    Ok(Json(
        json!({ "plan": started.plan, "steps": started.steps }),
    ))
}

/// A plan started by [`start_plan`].
struct StartedPlan {
    plan: u64,
    run: String,
    steps: HashMap<String, u64>,
    /// The saved run's verdict line and id, when the plan ends.
    done: tokio::task::JoinHandle<crate::schedule::Outcome>,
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
fn step_target(t: &TaskView, peer: &str) -> String {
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

/// Shows plan step `state` on its task `t` (a step of a plan run here, or of a team
/// run this agent leads): its peer, what it is doing, and its result and evidence.
fn apply_state(shared: &Shared, t: &mut TaskView, state: &StepState) {
    if state.finished() {
        t.clear_review();
    }
    match state {
        // A step its owner stopped, or held while it waited for its peer, waits again (#1035).
        StepState::Waiting => {
            t.status = "waiting";
            t.progress = None;
            t.waiting_since_ms = None;
            t.last_round = None;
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
                t.started_ms = now_ms();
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
                Some(_) if same => t.waiting_since_ms.or_else(|| Some(now_ms())),
                Some(_) => Some(now_ms()),
                None => None,
            };
            if let Some(round) = progress
                .as_ref()
                .and_then(|progress| progress.last_round.clone())
            {
                t.last_round = Some(round);
            }
            let mut progress = progress.clone();
            // Notes between polls don't repeat what it needs approved: its card keeps it.
            if t.pull_request
                && let Some(progress) = progress.as_mut()
                && progress.approvals.is_none()
            {
                progress.approvals = t.progress.as_ref().and_then(|p| p.approvals.clone());
            }
            t.progress = progress;
            t.note = None;
        }
        StepState::Done {
            peer,
            output,
            evidence,
            verified,
            patch,
            model,
            note,
        } => {
            t.status = "done";
            t.target = step_target(t, peer);
            t.output = Some(output.clone());
            t.finished_ms = Some(now_ms());
            t.progress = None;
            t.waiting_since_ms = None;
            t.last_round = None;
            t.model = model.clone();
            t.note = note.clone();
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
        } => {
            t.status = "failed";
            if let Some(peer) = peer {
                t.target = step_target(t, peer);
            }
            t.output = Some(error.clone());
            t.finished_ms = Some(now_ms());
            t.progress = None;
            t.waiting_since_ms = None;
            t.last_round = None;
            t.model = model.clone();
            t.note = note.clone();
            t.evidence = evidence
                .as_ref()
                .map(|_| if *verified { "verified" } else { "unverified" });
            t.team = TeamView::of(evidence.as_ref());
        }
        StepState::Skipped { reason } => {
            t.status = "skipped";
            t.output = Some(format!("Skipped: {reason}"));
            t.finished_ms = Some(now_ms());
            t.progress = None;
            t.waiting_since_ms = None;
            t.last_round = None;
        }
        StepState::Cancelled { peer, by } => {
            t.status = "cancelled";
            if let Some(peer) = peer {
                t.target = step_target(t, peer);
            }
            t.output = Some(cancelled_by(shared, by));
            t.finished_ms = Some(now_ms());
            t.progress = None;
            t.waiting_since_ms = None;
            t.last_round = None;
            t.evidence = None;
            t.team = None;
            t.preview = None;
            t.preview_label = None;
            t.model = None;
            t.note = None;
        }
    }
}

/// A sign-off waits while the steps sent back have only their earlier results.
fn show_review_round(task: &mut TaskView, review: &crate::plan::ReviewRound, signoff_task: u64) {
    task.status = "waiting";
    task.progress = None;
    if task.id == signoff_task {
        let steps = review.steps.join(", ");
        let verb = if review.steps.len() == 1 { "is" } else { "are" };
        task.approval_wait = Some(ApprovalWait::Redo {
            text: format!(
                "asks {} again once {steps} {verb} redone (round {} of {})",
                task.target, review.round, review.allowed,
            ),
        });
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
fn show_tracked(
    shared: &Shared,
    step_ids: &HashMap<String, u64>,
    tracked: &crate::tracker::TrackedRun,
    known: usize,
) {
    if known == 0
        && let Some(line) = tracked.issue_line()
    {
        shared.system("info", format!("Tracking the run on GitHub: {line}"));
    }
    for (step, id) in step_ids {
        shared.update_task(*id, |t| {
            t.issue = tracked.steps.get(step).cloned();
            t.plan_issue = tracked.issue.clone();
        });
    }
    for problem in tracked.problems.iter().skip(known) {
        shared.system("warn", format!("Tracker: {problem}"));
    }
}

fn owner_approval(step: &crate::plan::Step) -> bool {
    step.approve && matches!(&step.target, crate::plan::Target::Peer(name) if name == "me")
}

/// The task of plan step `step` (task `id` of plan `plan_id`) before it starts.
fn step_view(
    id: u64,
    plan_id: u64,
    step: &crate::plan::Step,
    via: Option<&'static str>,
) -> TaskView {
    TaskView {
        id,
        provider: step.provider,
        model: None,
        usage: None,
        prompt: step
            .availability_line()
            .unwrap_or_else(|| step.prompt.clone()),
        target: first_target(step),
        status: "waiting",
        output: None,
        started_ms: now_ms(),
        finished_ms: None,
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
        redo: None,
        approval_wait: None,
        team: None,
        for_peer: None,
        issue: None,
        plan_issue: None,
        squad: None,
        note: None,
        resumes: None,
        shape: StepShape::of(step, None),
        paused: StepPauses::default(),
    }
}

/// Starts plan `text` (`via`: another agent started it, over MCP or A2A).
fn start_plan(
    s: &AppState,
    text: String,
    via: Option<&'static str>,
) -> Result<StartedPlan, String> {
    start_plan_for(s, text, via, None)
}

/// What is wrong with `plan`'s `wait:` lines (see [`crate::plan::waits::check`]): each as an
/// error.
fn wait_problems(s: &Shared, profile: &crate::profile::Profile, plan: &Plan) -> Vec<String> {
    if plan.waits.is_empty() {
        return Vec::new();
    }
    let repo = match tracker::plans_repository(profile, plan) {
        Ok(repo) => repo,
        Err(e) => return vec![format!("{e:#}")],
    };
    let running = running_plans(s);
    let runs_dir = s.info.profile.runs_dir();
    crate::plan::waits::check(&plan.waits, repo.as_deref(), |n| {
        crate::plan::waits::known_plan(&runs_dir, &running, n)
    })
}

/// Starts plan `text` (see [`start_plan`]); lead session `session` asked for it, and follows
/// through on its run.
fn start_plan_for(
    s: &AppState,
    text: String,
    via: Option<&'static str>,
    session: Option<&str>,
) -> Result<StartedPlan, String> {
    let active = s
        .agent
        .try_work_in_progress()
        .map_err(|error| error.to_string())?;
    let plan = Plan::parse(&text).map_err(|e| format!("{e:#}"))?;
    let profile = s.profile_now();
    tracker::check_plan(&profile, &plan).map_err(|err| format!("{err:#}"))?;
    let wait_errors = wait_problems(s, &profile, &plan);
    if !wait_errors.is_empty() {
        return Err(format!(
            "the plan was not started:\n{}",
            wait_errors.join("\n")
        ));
    }
    let kb = profile.knowledge();
    let skills = profile.skills();
    let squads_now = s.squads.lock().unwrap().clone();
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
    let plan_id = s.next_task_id.fetch_add(1, Ordering::Relaxed);
    let mut ids = HashMap::new();
    let repos = project_repos(s, &plan);
    for step in &plan.steps {
        let id = s.next_task_id.fetch_add(1, Ordering::Relaxed);
        ids.insert(step.id.clone(), id);
        let mut view = step_view(id, plan_id, step, via);
        view.shape = StepShape::in_plan(step, &plan, &repos);
        s.add_task(&view);
    }
    let run = crate::runs::new_run_id();
    let progress = PlanProgress {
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
        ..PlanProgress::default()
    };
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
        done,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanSetting {
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PeerUpgradeBody {
    peer: String,
    /// Upgrade now: the peer stops its tasks and installs without waiting to be idle.
    #[serde(default)]
    now: bool,
}

async fn request_peer_upgrade(
    State(s): State<AppState>,
    Json(body): Json<PeerUpgradeBody>,
) -> Result<StatusCode, ApiError> {
    if body.now {
        s.agent.request_peer_upgrade_now(&body.peer)
    } else {
        s.agent.request_peer_upgrade(&body.peer)
    }
    .map_err(bad_request)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ControlBody {
    state: crate::protocol::ControlState,
    #[serde(default)]
    now: bool,
}

async fn request_peer_control(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<ControlBody>,
) -> Result<Json<crate::protocol::ControlStatus>, ApiError> {
    let peer = id.parse().map_err(|_| bad_request("invalid peer id"))?;
    if s.agent.trusted().get(&peer).is_none() {
        return Err(bad_request("that peer is not on the allowlist"));
    }
    s.agent
        .request_peer_control(&id, body.state, body.now)
        .await
        .map(Json)
        .map_err(bad_request)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitsBody {
    #[serde(default)]
    memory_floor: Option<String>,
    #[serde(default)]
    disk_floor: Option<String>,
    #[serde(default)]
    cpu_ceiling: Option<u32>,
    #[serde(default)]
    machine_tasks: Option<u32>,
    #[serde(default)]
    tasks: Option<u32>,
    #[serde(default)]
    queue: Option<u32>,
    #[serde(default)]
    reset: bool,
}

impl LimitsBody {
    /// The limits it sets, sizes read as `proofkin agent limits` reads them.
    fn change(&self) -> Result<crate::protocol::ResourceLimits, ApiError> {
        Ok(crate::protocol::ResourceLimits {
            memory_floor: parse_size_field("memory floor", self.memory_floor.as_deref())?,
            disk_floor: parse_size_field("disk floor", self.disk_floor.as_deref())?,
            cpu_ceiling: self.cpu_ceiling,
            machine_tasks: self.machine_tasks,
            tasks: self.tasks,
            queue: self.queue,
        })
    }
}

/// A size such as "4GiB" from a form's field, saying which field it can't read.
fn parse_size_field(what: &str, text: Option<&str>) -> Result<Option<u64>, ApiError> {
    text.map(|text| {
        crate::resources::parse_size(text).map_err(|why| bad_request(format!("{what}: {why}")))
    })
    .transpose()
}

/// Asks a peer that lets this agent control it to set its machine limits, sizes read as
/// `proofkin agent limits` reads them; answers with the limits the peer applied.
async fn request_peer_limits(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<LimitsBody>,
) -> Result<Json<crate::protocol::ResourceLimits>, ApiError> {
    let peer = id.parse().map_err(|_| bad_request("invalid peer id"))?;
    if s.agent.trusted().get(&peer).is_none() {
        return Err(bad_request("that peer is not on the allowlist"));
    }
    let change = body.change()?;
    s.agent
        .request_peer_limits(&id, change, body.reset)
        .await
        .map(Json)
        .map_err(bad_request)
}

/// This agent's own limits as This agent › Limits shows them: the owner's, the ranges a
/// controlling boss may set them within, and a boss's changes in effect.
fn own_limits_json(s: &AppState) -> Result<Value, ApiError> {
    let config = s.info.profile.reload().map_err(internal)?.config;
    let effective = config.effective_limits();
    let resources = s.agent.machine_resources();
    let bounds = s
        .agent
        .limit_bounds(&config.limits, &config.limit_ranges, resources.as_ref());
    let boss = config.boss_limits.as_ref().map(|boss| {
        json!({
            "name": boss.name,
            "limits": boss.limits,
            "described": bounds.describe(&boss.limits),
        })
    });
    Ok(json!({
        "limits": config.limits,
        "ranges": config.limit_ranges,
        "effective": effective,
        "summary": effective.summary(),
        "ranges_summary": config.limit_ranges.summary(),
        "bounds": bounds,
        "boss": boss,
        "proposals": limit_proposals_json(s),
    }))
}

/// The proposals controlling bosses sent for this agent's limits (#1114), each with its
/// evidence and the change in words.
fn limit_proposals_json(s: &AppState) -> Vec<Value> {
    s.agent
        .limit_proposals()
        .into_iter()
        .map(|received| {
            json!({
                "from": received.from,
                "at_ms": received.at_ms,
                "text": received.proposal.text,
                "evidence": received.proposal.evidence,
                "changed": received.proposal.limits.changed(),
                "limits": received.proposal.limits,
            })
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProposalBody {
    from: String,
}

/// The owner applies a boss's proposal for this agent's limits as their own change.
async fn apply_limit_proposal(
    State(s): State<AppState>,
    Json(body): Json<ProposalBody>,
) -> Result<Json<Value>, ApiError> {
    let received = s.agent.take_limit_proposal(&body.from).ok_or_else(|| {
        bad_request(format!(
            "no proposal from {} for this agent's limits (it was applied or dismissed)",
            body.from
        ))
    })?;
    let limits = received.proposal.limits;
    let profile = &s.info.profile;
    if let Err(error) = profile.update_limits(&limits, false) {
        s.agent.restore_limit_proposal(received);
        return Err(bad_request(error));
    }
    crate::audit::AuditLog::new(profile.audit_path()).record_limits(crate::audit::LimitsRecord {
        ts_ms: 0,
        limits_by: profile.name.clone(),
        requester: None,
        limits,
        ranges: Default::default(),
        reset: false,
    });
    s.system(
        "info",
        format!(
            "Applied {}'s proposal for this agent's limits: {}",
            received.from,
            limits.changed().join(", ")
        ),
    );
    own_limits_json(&s).map(Json)
}

/// The owner dismisses a boss's proposal for this agent's limits.
async fn dismiss_limit_proposal(
    State(s): State<AppState>,
    Json(body): Json<ProposalBody>,
) -> Result<Json<Value>, ApiError> {
    s.agent.take_limit_proposal(&body.from);
    own_limits_json(&s).map(Json)
}

async fn get_own_limits(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    own_limits_json(&s).map(Json)
}

/// The owner's change to this agent's limits and the ranges for a controlling boss
/// (`proofkin agent limits`); it replaces a boss's changes.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnLimitsBody {
    #[serde(default)]
    limits: Option<LimitsBody>,
    #[serde(default)]
    tasks_max: Option<u32>,
    #[serde(default)]
    queue_max: Option<u32>,
    #[serde(default)]
    machine_tasks_max: Option<u32>,
    #[serde(default)]
    cpu_ceiling_max: Option<u32>,
    #[serde(default)]
    memory_floor_min: Option<String>,
    #[serde(default)]
    disk_floor_min: Option<String>,
    /// Clears the ranges first, so a boss may only lower the load.
    #[serde(default)]
    reset_ranges: bool,
}

async fn change_own_limits(
    State(s): State<AppState>,
    Json(body): Json<OwnLimitsBody>,
) -> Result<Json<Value>, ApiError> {
    let ranges = crate::protocol::LimitRanges {
        tasks_max: body.tasks_max,
        queue_max: body.queue_max,
        machine_tasks_max: body.machine_tasks_max,
        cpu_ceiling_max: body.cpu_ceiling_max,
        memory_floor_min: parse_size_field(
            "lowest memory floor",
            body.memory_floor_min.as_deref(),
        )?,
        disk_floor_min: parse_size_field("lowest disk floor", body.disk_floor_min.as_deref())?,
    };
    ranges.validate().map_err(bad_request)?;
    let (change, reset) = match &body.limits {
        Some(limits) => (limits.change()?, limits.reset),
        None => (crate::protocol::ResourceLimits::default(), false),
    };
    change.validate().map_err(bad_request)?;
    let profile = &s.info.profile;
    if !change.is_empty() || reset {
        profile.update_limits(&change, reset).map_err(internal)?;
    }
    if !ranges.is_empty() || body.reset_ranges {
        profile
            .update_limit_ranges(&ranges, body.reset_ranges)
            .map_err(internal)?;
    }
    if !change.is_empty() || reset || !ranges.is_empty() || body.reset_ranges {
        crate::audit::AuditLog::new(profile.audit_path()).record_limits(
            crate::audit::LimitsRecord {
                ts_ms: 0,
                limits_by: profile.name.clone(),
                requester: None,
                limits: change,
                ranges,
                reset,
            },
        );
    }
    own_limits_json(&s).map(Json)
}

/// Undoes a controlling boss's changes to this agent's limits: the owner's own are in
/// effect again.
async fn reset_boss_limits(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = &s.info.profile;
    let boss = profile
        .reload()
        .map_err(internal)?
        .config
        .boss_limits
        .map(|boss| boss.name);
    if profile.reset_boss_limits().map_err(internal)? {
        crate::audit::AuditLog::new(profile.audit_path()).record_limits(
            crate::audit::LimitsRecord {
                ts_ms: 0,
                limits_by: profile.name.clone(),
                requester: None,
                limits: Default::default(),
                ranges: Default::default(),
                reset: true,
            },
        );
        s.system(
            "info",
            format!(
                "Undid {}'s changes to this agent's limits: your own are in effect",
                boss.as_deref().unwrap_or("the boss")
            ),
        );
    }
    own_limits_json(&s).map(Json)
}

#[derive(Deserialize)]
struct PauseBody {
    paused: bool,
}

async fn change_pause(
    State(shared): State<AppState>,
    Json(body): Json<PauseBody>,
) -> Result<Json<Value>, ApiError> {
    shared
        .agent
        .set_paused(&shared.info.profile, body.paused)
        .map_err(internal)?;
    Ok(Json(json!({
        "paused": shared.agent.paused(),
        "standby": shared.agent.standby(),
    })))
}

async fn change_peer_pause(
    State(shared): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<PauseBody>,
) -> Result<Json<Value>, ApiError> {
    let peer = id.parse().map_err(|_| bad_request("invalid peer id"))?;
    if shared.agent.trusted().get(&peer).is_none() {
        return Err(bad_request("that peer is not on the allowlist"));
    }
    shared
        .agent
        .set_peer_paused(&shared.info.profile, &id, body.paused)
        .map_err(internal)?;
    Ok(Json(json!({ "paused": body.paused })))
}

/// Sets the caps on what a peer's tasks may use of this agent's accounts (#1212): they
/// replace its caps and apply to its next task.
async fn change_peer_caps(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(caps): Json<crate::peer_usage::Caps>,
) -> Result<Json<Value>, ApiError> {
    let peer = id.parse().map_err(|_| bad_request("invalid peer id"))?;
    let name = s
        .agent
        .trusted()
        .get(&peer)
        .map(|p| p.name.clone())
        .ok_or_else(|| bad_request("that peer is not on the allowlist"))?;
    crate::peer_usage::set_caps(&s.info.profile.peer_usage_path(), &peer, &name, caps)
        .map_err(|error| internal(format!("could not save {name}'s caps: {error:#}")))?;
    s.system(
        "info",
        if caps.is_empty() {
            format!("{name}'s tasks may use your accounts without caps")
        } else {
            format!(
                "Capped what {name}'s tasks may use of your accounts: {}",
                caps.describe()
            )
        },
    );
    s.broadcast_peers();
    Ok(Json(json!({ "name": name, "caps": caps })))
}

async fn upgrade_peers_setting(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(bad_request)?;
    Ok(Json(json!({ "enabled": profile.config.upgrade_peers })))
}

async fn change_upgrade_peers_setting(
    State(s): State<AppState>,
    Json(setting): Json<PlanSetting>,
) -> Result<Json<Value>, ApiError> {
    s.info
        .profile
        .set_upgrade_peers(setting.enabled)
        .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    Ok(Json(json!({ "enabled": setting.enabled })))
}

async fn install_releases_setting(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(bad_request)?;
    Ok(Json(json!({ "enabled": profile.config.install_releases })))
}

async fn change_install_releases_setting(
    State(s): State<AppState>,
    Json(setting): Json<PlanSetting>,
) -> Result<Json<Value>, ApiError> {
    s.info
        .profile
        .set_install_releases(setting.enabled)
        .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    Ok(Json(json!({ "enabled": setting.enabled })))
}

async fn auto_resume_setting(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(bad_request)?;
    Ok(Json(json!({ "enabled": !profile.config.auto_resume_off })))
}

async fn change_auto_resume_setting(
    State(s): State<AppState>,
    Json(setting): Json<PlanSetting>,
) -> Result<Json<Value>, ApiError> {
    s.info
        .profile
        .set_auto_resume(setting.enabled)
        .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    Ok(Json(json!({ "enabled": setting.enabled })))
}

/// Whether no squad, `#any` or fallback step of this boss's plans goes to an agent on its
/// own machine (`proofkin machine work off`, #1050).
async fn work_off_setting(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(bad_request)?;
    Ok(Json(json!({ "enabled": profile.config.work_off })))
}

async fn change_work_off_setting(
    State(s): State<AppState>,
    Json(setting): Json<PlanSetting>,
) -> Result<Json<Value>, ApiError> {
    s.info
        .profile
        .set_work_off(setting.enabled)
        .map_err(bad_request)?;
    s.agent.set_work_off(setting.enabled);
    s.send(json!({ "type": "plan-settings" }));
    Ok(Json(json!({ "enabled": setting.enabled })))
}

/// Whether this boss applies its own capacity proposals for its peers' limits, within
/// their owners' ranges, or only offers them to the owners (#1114). Off by default.
async fn auto_limits_setting(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(bad_request)?;
    Ok(Json(json!({ "enabled": profile.config.plan_auto_limits })))
}

async fn change_auto_limits_setting(
    State(s): State<AppState>,
    Json(setting): Json<PlanSetting>,
) -> Result<Json<Value>, ApiError> {
    s.info
        .profile
        .set_plan_auto_limits(setting.enabled)
        .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    Ok(Json(json!({ "enabled": setting.enabled })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeepAwakeSetting {
    mode: KeepAwake,
}

async fn keep_awake_setting(
    State(s): State<AppState>,
) -> Result<Json<crate::keep_awake::Snapshot>, ApiError> {
    if let Some(keeper) = s.agent.keep_awake()
        && let Some(snapshot) = keeper.refresh().await
    {
        return Ok(Json(snapshot));
    }
    let profile = s.info.profile.reload().map_err(bad_request)?;
    Ok(Json(crate::keep_awake::Snapshot::unavailable(
        profile.config.keep_awake,
    )))
}

async fn change_keep_awake_setting(
    State(s): State<AppState>,
    body: Result<Json<KeepAwakeSetting>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<crate::keep_awake::Snapshot>, ApiError> {
    let Json(setting) = body.map_err(|error| bad_request(error.body_text()))?;
    s.info
        .profile
        .set_keep_awake(setting.mode)
        .map_err(bad_request)?;
    keep_awake_setting(State(s)).await
}

async fn delegate_setting(State(shared): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = shared.info.profile.reload().map_err(bad_request)?;
    Ok(Json(json!({ "enabled": profile.config.delegate_signoffs })))
}

async fn change_delegate_setting(
    State(shared): State<AppState>,
    body: Result<Json<PlanSetting>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(setting) = body.map_err(|error| bad_request(error.body_text()))?;
    shared
        .info
        .profile
        .set_delegate_signoffs(setting.enabled)
        .map_err(bad_request)?;
    let (fresh, _) = shared
        .agent
        .reload_delegate_setting(&shared.info.profile)
        .map_err(bad_request)?;
    Ok(Json(json!({ "enabled": fresh.config.delegate_signoffs })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanMergeSetting {
    mode: crate::profile::PlanMerge,
}

async fn merge_setting(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(bad_request)?;
    Ok(Json(json!({ "mode": profile.config.plan_merge })))
}

async fn change_merge_setting(
    State(s): State<AppState>,
    body: Result<Json<PlanMergeSetting>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(setting) = body.map_err(|error| bad_request(error.body_text()))?;
    s.info
        .profile
        .set_plan_merge(setting.mode)
        .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    Ok(Json(json!({ "mode": setting.mode })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanMergeQueueSetting {
    mode: crate::profile::PlanMergeQueue,
    /// How many ready pull requests the strict queue tests together (#1174); kept if absent.
    #[serde(default)]
    batch: Option<u32>,
}

/// Whether automatic merges take turns in a merge queue (`proofkin plans merge-queue`), and
/// how many the strict queue tests together.
async fn merge_queue_setting(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(bad_request)?;
    Ok(Json(json!({
        "mode": profile.config.plan_merge_queue,
        "batch": profile.config.merge_batch(),
    })))
}

async fn change_merge_queue_setting(
    State(s): State<AppState>,
    body: Result<Json<PlanMergeQueueSetting>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(setting) = body.map_err(|error| bad_request(error.body_text()))?;
    if let Some(batch) = setting.batch {
        s.info
            .profile
            .set_plan_merge_queue_batch(batch)
            .map_err(bad_request)?;
    }
    s.info
        .profile
        .set_plan_merge_queue(setting.mode)
        .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    let profile = s.info.profile.reload().map_err(bad_request)?;
    Ok(Json(
        json!({ "mode": setting.mode, "batch": profile.config.merge_batch() }),
    ))
}

async fn cancel_ci_setting(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(bad_request)?;
    Ok(Json(
        json!({ "enabled": !profile.config.plan_cancel_ci_on_conflict_off }),
    ))
}

async fn change_cancel_ci_setting(
    State(s): State<AppState>,
    body: Result<Json<PlanSetting>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(setting) = body.map_err(|error| bad_request(error.body_text()))?;
    s.info
        .profile
        .set_plan_cancel_ci_on_conflict(setting.enabled)
        .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    Ok(Json(json!({ "enabled": setting.enabled })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanChecksSetting {
    mode: crate::profile::PlanChecks,
}

/// Where the checks a folder's pull request CI also runs go (`proofkin plan checks`).
async fn checks_setting(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(bad_request)?;
    Ok(Json(json!({ "mode": profile.config.plan_checks })))
}

async fn change_checks_setting(
    State(s): State<AppState>,
    body: Result<Json<PlanChecksSetting>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(setting) = body.map_err(|error| bad_request(error.body_text()))?;
    s.info
        .profile
        .set_plan_checks(setting.mode)
        .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    Ok(Json(json!({ "mode": setting.mode })))
}

fn automatic_resumes(shared: &AppState) -> crate::resume::automatic::Retrier {
    let (launch, warn) = (Arc::downgrade(shared), Arc::downgrade(shared));
    let changed = Arc::downgrade(shared);
    crate::resume::automatic::Retrier::new(
        shared.agent.clone(),
        shared.info.profile.clone(),
        move |_, ready| {
            let s = launch.upgrade().context("the agent stopped")?;
            start_resumed(&s, ready).map_err(anyhow::Error::msg)?;
            Ok(())
        },
        move |line| {
            if let Some(s) = warn.upgrade() {
                s.system("warn", line);
                // A pending resume the boss gave up on leaves the plan cards.
                s.send(json!({ "type": "runs" }));
            }
        },
    )
    .on_tickets_changed(move || {
        if let Some(s) = changed.upgrade() {
            s.run_lists.changed();
        }
    })
}

/// Shows what is paused of a plan on its steps' cards (see [`StepPauses`]).
fn show_pauses(shared: &Shared, steps: &HashMap<String, u64>, paused: &crate::plan::Paused) {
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

/// Pauses (or with `resume`, resumes) running plan `plan`, or its step `step` (#1035), for
/// `by`: what to tell its owner, or a 404 for a plan that isn't running here or an unknown
/// step, and a 409 for one that already is so or a step that ended.
fn pause_plan(
    shared: &Shared,
    plan: u64,
    step: Option<&str>,
    resume: bool,
    by: &str,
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
    let Some(step) = step else {
        return if resume {
            if pauses.resume_plan() {
                Ok(format!("Resumed plan {plan}."))
            } else {
                Err(conflict(format!("plan {plan} isn't paused")))
            }
        } else if pauses.pause_plan(by) {
            Ok(format!(
                "Paused plan {plan}: no step starts until you resume it; steps already \
                 running finish."
            ))
        } else {
            Err(conflict(format!("plan {plan} is already paused")))
        };
    };
    let task = *control
        .steps
        .get(step)
        .ok_or_else(|| not_found(format!("plan {plan} has no step {step}")))?;
    if resume {
        return if pauses.resume_step(step) {
            Ok(format!("Resumed step {step} of plan {plan}."))
        } else {
            Err(conflict(format!("step {step} isn't paused")))
        };
    }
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
    if ended {
        return Err(conflict(format!("step {step} has already ended")));
    }
    if !pauses.pause_step(step, by) {
        return Err(conflict(format!("step {step} is already paused")));
    }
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

async fn pause_plan_route(
    State(s): State<AppState>,
    Path(id): Path<u64>,
) -> Result<Json<Value>, ApiError> {
    let message = pause_plan(&s, id, None, false, "you")?;
    Ok(Json(json!({ "message": message })))
}

async fn resume_plan_route(
    State(s): State<AppState>,
    Path(id): Path<u64>,
) -> Result<Json<Value>, ApiError> {
    let message = pause_plan(&s, id, None, true, "you")?;
    Ok(Json(json!({ "message": message })))
}

async fn pause_step_route(
    State(s): State<AppState>,
    Path((id, step)): Path<(u64, String)>,
) -> Result<Json<Value>, ApiError> {
    let message = pause_plan(&s, id, Some(&step), false, "you")?;
    Ok(Json(json!({ "message": message })))
}

async fn resume_step_route(
    State(s): State<AppState>,
    Path((id, step)): Path<(u64, String)>,
) -> Result<Json<Value>, ApiError> {
    let message = pause_plan(&s, id, Some(&step), true, "you")?;
    Ok(Json(json!({ "message": message })))
}

/// Holds (or with `release`, releases) the merge of pull request step `step` of running plan
/// `plan` for `by` (#1125), audited and said in the activity: what to tell its owner, or a
/// 404 for a plan that isn't running here or an unknown step, a 400 for a step that isn't a
/// pull request step, and a 409 for one that already is so or a step that ended. `from` is
/// where the ask came from (#1198), as the audit record and the activity say.
fn hold_merge(
    shared: &Shared,
    plan: u64,
    step: &str,
    release: bool,
    by: &str,
    from: MergeHoldFrom,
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
    let (pull_request, ended, run, pull) = shared
        .tasks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.id == task)
        .map(|t| {
            (
                t.pull_request,
                t.finished_ms.is_some(),
                t.run.clone(),
                t.pull.clone(),
            )
        })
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
        if !control.pauses.hold_merge(step, by) {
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
            from: Some(from),
            run,
            step: Some(step.to_owned()),
            pull: pull.map(|pull| pull.url),
        },
    );
    Ok(message)
}

async fn hold_step_route(
    State(s): State<AppState>,
    Path((id, step)): Path<(u64, String)>,
) -> Result<Json<Value>, ApiError> {
    let message = hold_merge(&s, id, &step, false, "you", MergeHoldFrom::WebUi)?;
    Ok(Json(json!({ "message": message })))
}

/// Only a step card's Release hold… and the Merging card's held pull requests ask this.
async fn release_step_route(
    State(s): State<AppState>,
    Path((id, step)): Path<(u64, String)>,
) -> Result<Json<Value>, ApiError> {
    let message = hold_merge(&s, id, &step, true, "you", MergeHoldFrom::WebUi)?;
    Ok(Json(json!({ "message": message })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HoldPullRequest {
    pr: String,
}

/// A hold or release of pull request `pr`: `from` is `command_line` from `proofkin pr`, and
/// left out by other clients of the API (#1198).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HoldPullRequestAsk {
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

async fn hold_pull_request(
    State(s): State<AppState>,
    body: Result<Json<HoldPullRequestAsk>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(ask) = body.map_err(|error| bad_request(error.body_text()))?;
    let (plan, step) = pull_request_step(&s, &ask.pr)?;
    let from = ask.from.unwrap_or(MergeHoldFrom::Api);
    let message = hold_merge(&s, plan, &step, false, "you", from)?;
    Ok(Json(json!({ "message": message })))
}

async fn release_pull_request(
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
async fn pull_request_approvals(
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
/// itself. A 409 if the boss hasn't left that merge to its owner.
async fn merge_pull_request(
    State(s): State<AppState>,
    body: Result<Json<HoldPullRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(ask) = body.map_err(|error| bad_request(error.body_text()))?;
    let (plan, step) = pull_request_step(&s, &ask.pr)?;
    let message = retry_merge(&s, plan, &step)?;
    Ok(Json(json!({ "message": message })))
}

/// Asks the boss to try again the merge of pull request step `step` of running plan `plan`
/// that it left to its owner: what to tell the owner, or a 404 for a plan that isn't running
/// here or an unknown step, and a 409 when the boss hasn't left that merge to its owner.
fn retry_merge(shared: &Shared, plan: u64, step: &str) -> Result<String, ApiError> {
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
    let pull = shared
        .tasks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.id == task && t.pull_request && t.finished_ms.is_none())
        .filter(|t| t.progress.as_ref().is_some_and(|p| p.merge_left))
        .and_then(|t| t.pull.clone());
    let Some(pull) = pull else {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({
                "error": format!("the boss hasn't left the merge of step {step} to you")
            })),
        ));
    };
    control.pauses.retry_merge(step);
    Ok(format!(
        "Asked the boss to check pull request #{} and merge it again.",
        pull.number
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MergeFreezeSetting {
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
async fn merge_freeze_setting(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(bad_request)?;
    Ok(Json(merge_freeze_json(&profile)))
}

/// Holds every merge, or releases that (single holds stay), for `by`: audited and said in
/// the activity; a 409 if it already is so.
async fn change_merge_freeze_setting(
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
fn moved_target(target: &str, to: &crate::plan::Target) -> String {
    match target.split_once(':') {
        Some((_, folder)) => format!("{to}:{folder}"),
        None => to.to_string(),
    }
}

/// Shows where moved steps that haven't started go on their cards (#1050).
fn show_moves(shared: &Shared, steps: &HashMap<String, u64>, moves: &crate::plan::Moves) {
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
            shared.update_task(*id, |t| t.target = target);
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

/// The longest reason the owner may give for moving a step (#1309), in characters.
const MAX_MOVE_WHY: usize = 300;

/// Moves step `step` of running plan `plan` to `to` (`@peer` or `#squad`, #1050), for `why`
/// if its owner said: what to tell its owner, or a 404 for a plan that isn't running here or
/// an unknown step, a 409 for a step that ended, can't move or already goes there, and a 400
/// for a place that can't run it or a reason too long. A step that started stops on its
/// peer first (#1309): its model and checks, and a pull request round's uncommitted work;
/// a pull request step then takes its pull request over where it goes.
fn move_plan_step(
    shared: &Shared,
    plan: u64,
    step: &str,
    to: &str,
    why: Option<&str>,
) -> Result<String, ApiError> {
    let control = running_plan(shared, plan)?;
    let to = crate::plan::parse_move_target(to).map_err(|e| bad_request(format!("{e:#}")))?;
    let why = move_why(why)?;
    move_step_of(shared, plan, &control, step, &to, why).map(|done| done.message)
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
    let why = why
        .map(crate::runs::one_line)
        .filter(|why| !why.trim().is_empty());
    if why
        .as_ref()
        .is_some_and(|why| why.chars().count() > MAX_MOVE_WHY)
    {
        return Err(bad_request(format!(
            "say why in at most {MAX_MOVE_WHY} characters"
        )));
    }
    Ok(why)
}

/// Moves step `step` of running plan `plan` (its `control`) to `to` for `why` (see
/// [`move_plan_step`]): what to tell its owner, or why it doesn't move.
fn move_step_of(
    shared: &Shared,
    plan: u64,
    control: &PlanControl,
    step: &str,
    to: &crate::plan::Target,
    why: Option<String>,
) -> Result<StepMoveDone, ApiError> {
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
    let (ended, started, pull) = shared
        .tasks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.id == task)
        .map_or((false, None, None), |t| {
            let peer = t.target.split(':').next().unwrap_or_default().to_owned();
            (
                t.finished_ms.is_some(),
                step_started(t).then_some(peer),
                t.pull.clone(),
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
    if let (Some(peer), crate::plan::Target::Peer(name)) = (&started, to)
        && peer == name
    {
        return Err(conflict(format!("step {step} already runs on {peer}")));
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
    let goes = control.moves.now().get(step).cloned();
    let same = goes.as_ref().unwrap_or(&defined.target) == to;
    let ask = crate::plan::MoveAsk {
        by: "you".to_owned(),
        why,
    };
    if same || !control.moves.move_step_for(step, to.clone(), ask) {
        return Err(conflict(format!("step {step} already goes to {to}")));
    }
    let message = match (&started, pull.filter(|_| defined.pr)) {
        (Some(peer), Some(pull)) => format!(
            "Moving step {step} of plan {plan} from {peer} to {to}: {peer} stops it now, \
             dropping what a round in progress hasn't committed, and pull request #{} is taken \
             over there, where its next round runs.",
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
fn target_peer(target: &str) -> Option<&str> {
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
        match move_step_of(shared, *plan, control, step, to, why.clone()) {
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
/// see [`move_steps`]; a 404 for a plan that isn't running here.
fn move_all_plan_steps(
    shared: &Shared,
    plan: u64,
    to: &str,
    why: Option<&str>,
) -> Result<Value, ApiError> {
    let control = running_plan(shared, plan)?;
    let to = crate::plan::parse_move_target(to).map_err(|e| bad_request(format!("{e:#}")))?;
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
    let to = crate::plan::parse_move_target(to).map_err(|e| bad_request(format!("{e:#}")))?;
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
struct MoveStep {
    to: String,
    /// Why its owner moves it (#1309): its card and its run record say so.
    #[serde(default)]
    why: Option<String>,
}

async fn move_step_route(
    State(s): State<AppState>,
    Path((id, step)): Path<(u64, String)>,
    body: Result<Json<MoveStep>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(ask) = body.map_err(|error| bad_request(error.body_text()))?;
    let message = move_plan_step(&s, id, &step, &ask.to, ask.why.as_deref())?;
    Ok(Json(json!({ "message": message })))
}

/// Move to… on a plan's card (#1309): every step of it that hasn't ended.
async fn move_plan_steps_route(
    State(s): State<AppState>,
    Path(id): Path<u64>,
    body: Result<Json<MoveStep>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(ask) = body.map_err(|error| bad_request(error.body_text()))?;
    move_all_plan_steps(&s, id, &ask.to, ask.why.as_deref()).map(Json)
}

/// Move its steps to… on a peer's card (#1309): every step of a plan running here that is
/// on the peer with endpoint id `id`.
async fn move_peer_steps_route(
    State(s): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<MoveStep>, axum::extract::rejection::JsonRejection>,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddWait {
    wait: String,
}

/// **Run after it** on a running plan's card (#1094): holds it until what `wait` names is
/// done.
async fn add_wait_route(
    State(s): State<AppState>,
    Path(id): Path<u64>,
    Json(ask): Json<AddWait>,
) -> Result<Json<Value>, ApiError> {
    let message = add_wait(&s, id, &ask.wait)?;
    Ok(Json(json!({ "message": message })))
}

/// **Start without waiting** on a waiting plan's card (#1094).
async fn stop_waiting_route(
    State(s): State<AppState>,
    Path(id): Path<u64>,
) -> Result<Json<Value>, ApiError> {
    let control = running_plan_control(&s, id)?;
    if !control.pauses.stop_waiting() {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({ "error": format!("plan {id} doesn't wait") })),
        ));
    }
    if let Some(control) = s.plans.lock().unwrap().get_mut(&id) {
        control.waits_for.clear();
    }
    s.system("info", format!("Plan {id} starts without waiting"));
    Ok(Json(
        json!({ "message": format!("Plan {id} starts without waiting.") }),
    ))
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
/// check would check that line; a wait that would never end is refused.
fn add_wait(shared: &Shared, plan: u64, text: &str) -> Result<String, ApiError> {
    use crate::plan::{Wait, waits};
    let wait = Wait::parse(text).map_err(|e| bad_request(format!("{e:#}")))?;
    let control = running_plan_control(shared, plan)?;
    if let Wait::Plan(n) = wait {
        if n == plan {
            return Err(bad_request(format!("plan {plan} can't wait for itself")));
        }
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
    let running = running_plans(shared);
    let runs_dir = shared.info.profile.runs_dir();
    let errors = waits::check(
        std::slice::from_ref(&wait),
        control.wait_repo.as_deref(),
        |n| waits::known_plan(&runs_dir, &running, n),
    );
    if let Some(error) = errors.into_iter().next() {
        return Err(bad_request(error));
    }
    if !control.pauses.wait_for(wait.clone()) {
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
    Ok(format!(
        "Plan {plan} waits for {wait}: no step starts until it is done; steps already running \
         finish."
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RetryPullRequest {
    pr: Option<String>,
    // A stopped step's card names its run, even if it failed before opening a PR.
    // Never redirect that request to another step now following the same PR.
    run: Option<String>,
}

async fn retry_pull_request(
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
        match request(&s.profile_now(), pr).map_err(|error| bad_request(format!("{error:#}")))? {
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

/// Resumes evidence run `id`, which stopped (see [`crate::resume`]): a new run of its plan
/// that reuses the steps that finished there and runs the others, each failed step as the
/// body asks. Its steps show up as tasks; it answers as `POST /api/plans` does.
async fn resume_run(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(ask): Json<crate::resume::Ask>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let missing = || {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("there is no run {id}") })),
        )
    };
    crate::profile::validate_name(&id).map_err(|_| missing())?;
    // A run still going has no record yet: it is saved when the run ends.
    let going = |why: String| (StatusCode::CONFLICT, Json(json!({ "error": why })));
    if let Some(why) = crate::resume::still_going(&profile.runs_in_progress_dir(), &id) {
        return Err(going(why));
    }
    if !profile.runs_dir().join(&id).join("run.json").is_file() {
        return Err(missing());
    }
    s.agent.settle_peers().await;
    let squads = s.squads.lock().unwrap().clone();
    let ready = crate::resume::start_with(&s.agent, &profile, squads, &id, &ask).map_err(|e| {
        // Another request may have started resuming it meanwhile.
        match crate::resume::still_going(&profile.runs_in_progress_dir(), &id) {
            Some(why) => going(why),
            None => bad_request(format!("{e:#}")),
        }
    })?;
    let started = start_resumed(&s, ready).map_err(going)?;
    Ok(Json(json!({
        "plan": started.plan,
        "steps": started.steps,
        "run": started.run,
    })))
}

/// Starts the run that resumes a stopped one (`ready`, see [`resume_run`]): its reused steps
/// show as they ended there, the others as they go. Refused if the stopped run is being
/// resumed already.
fn start_resumed(s: &AppState, ready: crate::resume::ReadyResume) -> Result<StartedPlan, String> {
    let active = s
        .agent
        .try_work_in_progress()
        .map_err(|error| error.to_string())?;
    let crate::resume::ReadyResume {
        resumed,
        ready,
        recipients,
        work,
        automatic,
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
        progress
            .keep(&dir)
            .map_err(|e| format!("Could not save the resumed run's checkpoint: {e}"))?;
        if let Err(e) = crate::resume::automatic::clear(profile, &earlier) {
            s.system(
                "warn",
                format!("Could not clear the pending automatic resume of run {earlier}: {e}"),
            );
        }
    }
    let repos = project_repos(s, &resumed.plan);
    for step in &resumed.plan.steps {
        let mut view = step_view(ids[&step.id], plan_id, step, None);
        view.shape = StepShape::in_plan(step, &resumed.plan, &repos);
        view.resumes = Some(earlier.clone());
        if let Some(state) = resumed.finished.get(&step.id) {
            apply_state(s, &mut view, state);
        }
        s.add_task(&view);
    }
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
        done,
    })
}

enum PlanStart {
    New(tokio::sync::OwnedRwLockReadGuard<()>),
    Restarted,
}

struct PlanLaunch {
    cancellation: RunCancellation,
    pauses: crate::plan::RunPauses,
    moves: crate::plan::RunMoves,
    saved: watch::Sender<Option<Result<PlanEnd, String>>>,
    start: PlanStart,
}

/// Registers Cancel for every unfinished step before its runner can finish any of them.
fn spawn_plan(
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
    if let Some(by) = progress.finished.values().find_map(|state| match state {
        StepState::Cancelled { by, .. } => Some(by),
        _ => None,
    }) {
        cancellation.request(by);
    }
    let (saved, wait_for_save) = watch::channel(None);
    // It stays paused as it was before a restart (#1035).
    let pauses = crate::plan::RunPauses::new(progress.paused.clone());
    // And its steps stay where they were moved (#1050).
    let moves = crate::plan::RunMoves::new(progress.moves.clone());
    let repo = {
        let squads = shared.squads.lock().unwrap().clone();
        crate::plan::work_repo(&plan, &shared.agent.peers(), &squads)
            .map(|(_, slug)| slug.to_ascii_lowercase())
    };
    let wait_repo = crate::tracker::plans_repository(&shared.profile_now(), &plan)
        .ok()
        .flatten();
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
            waits_for: plan_waits_for(&plan.waits),
            wait_repo,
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
            saved,
            start,
        },
    ))
}

/// The plans `waits` waits for (its `wait: plan N` lines).
fn plan_waits_for(waits: &[crate::plan::Wait]) -> Vec<u64> {
    waits
        .iter()
        .filter_map(|w| match w {
            crate::plan::Wait::Plan(n) => Some(*n),
            crate::plan::Wait::Issue(_) => None,
        })
        .collect()
}

/// The plans running here as other plans' waits and overlap warnings see them (#1094).
fn running_plans(shared: &Shared) -> Vec<crate::plan::waits::Running> {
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
            let mut pulls: Vec<u64> = Vec::new();
            for (step, id) in &control.steps {
                let pull = tasks
                    .iter()
                    .find(|t| t.id == *id)
                    .and_then(|t| t.pull.as_ref());
                if let Some(pull) = pull {
                    // Its pull request's diff stands for what the step changes.
                    changed.entry(step.clone()).or_default();
                    pulls.push(pull.number);
                }
            }
            pulls.sort_unstable();
            pulls.dedup();
            crate::plan::waits::Running {
                plan,
                run: control.run,
                resumes: control.resumes,
                title: control.title,
                repo: control.repo,
                files: crate::plan::waits::plan_files(&control.written, &changed),
                pulls,
                waits_for: control.waits_for,
            }
        })
        .collect();
    running.sort_by_key(|r| r.plan);
    running
}

/// How often a waiting plan asks GitHub again about the issues it waits for.
const WAIT_POLL: Duration = Duration::from_secs(60);

/// Holds plan `plan_id` while its `wait:` lines aren't met (#1094): looks at what each waits
/// for when the plans here change and every [`WAIT_POLL`], has the card say where each is,
/// and lets the plan start once all are met. `repo` is the plans' tracker repository.
async fn watch_waits(
    shared: AppState,
    plan_id: u64,
    repo: Option<String>,
    pauses: crate::plan::RunPauses,
) {
    use crate::plan::waits::{self, Status};
    let runs_dir = shared.info.profile.runs_dir();
    let mut changes = pauses.subscribe();
    // The titles of the plans waited for that were seen running: one that just ended is
    // saved a moment later.
    let mut seen_running: HashMap<u64, String> = HashMap::new();
    let mut issues: HashMap<String, (std::time::Instant, Status)> = HashMap::new();
    loop {
        // Made before looking, so a change while it looks wakes it.
        let changed_tasks = shared.changed.notified();
        let waiting = changes.borrow_and_update().waits.clone();
        if waiting.is_empty() {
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
        let mut seen = Vec::new();
        for on in &waiting {
            let status = match &on.wait {
                crate::plan::Wait::Plan(n) => waits::plan_status(
                    &runs_dir,
                    &running,
                    *n,
                    seen_running.get(n).map(String::as_str),
                ),
                crate::plan::Wait::Issue(issue) => match issues.get(&on.wait.to_string()) {
                    Some((at, status)) if at.elapsed() < WAIT_POLL => status.clone(),
                    _ => {
                        let status = issue_wait_status(&shared, issue, repo.as_deref()).await;
                        let at = std::time::Instant::now();
                        issues.insert(on.wait.to_string(), (at, status.clone()));
                        status
                    }
                },
            };
            seen.push((on.wait.clone(), status));
        }
        let (met, blocked) = pauses.saw(seen);
        for text in blocked {
            shared.system("warn", format!("Plan {plan_id} isn't started: {text}"));
        }
        if !met.is_empty() && pauses.waits().is_empty() {
            let met: Vec<String> = met.iter().map(ToString::to_string).collect();
            shared.system(
                "info",
                format!("Plan {plan_id} starts: {} is done", met.join(" and ")),
            );
        }
        let follows_plans = pauses
            .waits()
            .iter()
            .any(|w| !w.blocked && matches!(w.wait, crate::plan::Wait::Plan(_)));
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

/// Where a wait for `issue` (in the plans' tracker repository `repo`) is, as GitHub says.
async fn issue_wait_status(
    shared: &Shared,
    issue: &crate::plan::NamedIssue,
    repo: Option<&str>,
) -> crate::plan::waits::Status {
    use crate::plan::waits::{self, Status};
    let Some(repo) = issue.repo().or(repo) else {
        return Status::Blocked(format!(
            "Waiting for you: {issue} needs the plans' tracker repository"
        ));
    };
    let seen = match shared.profile_now().github() {
        Ok(creds) => {
            let api = crate::tracker::GhApi::new(creds);
            waits::read_issue(&api, repo, issue.number()).await
        }
        Err(e) => Err(e),
    };
    waits::issue_status(issue, repo, seen)
}

/// The running plans (not plan `this`) and the open pull requests of its repository (not
/// `this` plan's own) that change the files `plan`'s steps change (#1094, #1171): once
/// running, its steps' commits and its open pull requests' diffs in place of what their text
/// names. The plan can wait for a pull request only in the plans' tracker repository,
/// `tracker_repo`.
async fn plan_overlaps(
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
    let waitable = matches!(
        (&work, tracker_repo),
        (Some((_, slug)), Some(repo)) if slug.eq_ignore_ascii_case(repo)
    );
    crate::plan::waits::overlaps(&files, &plan.waits, &running, &pulls, waitable)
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

/// A plan run in progress, kept in the profile as its steps are sent and end (see
/// [`crate::profile::Profile::runs_in_progress_dir`]), so the run goes on after the
/// agent restarts (see [`resume_plans`]).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PlanProgress {
    run_id: String,
    /// The plan, as started.
    text: String,
    started: u64,
    /// Its task ids here: the plan's, and each step's.
    plan: u64,
    steps: HashMap<String, u64>,
    /// The issues it is tracked on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tracked: Option<crate::tracker::TrackedRun>,
    /// Its steps that ended, as they ended; a done step's patch is kept apart.
    #[serde(default)]
    finished: std::collections::BTreeMap<String, StepState>,
    #[serde(default)]
    patches: std::collections::BTreeMap<String, String>,
    /// The work it waits for (see [`crate::plan::SentStep`]).
    #[serde(default)]
    sent: std::collections::BTreeMap<String, crate::plan::SentStep>,
    /// For a run that resumes a stopped one: that run, and what it reuses and does again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resumes: Option<crate::resume::Resuming>,
    /// What its owner paused of it (#1035), and the merges held (#1125): they stay so
    /// across restarts.
    #[serde(default, skip_serializing_if = "crate::plan::Paused::is_unset")]
    paused: crate::plan::Paused,
    /// Where its steps were moved before they started (#1050): they stay moved.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    moves: crate::plan::Moves,
    /// Its running steps, each with its peer and what that last said it does (without the
    /// model's activity), for `proofkin runs show` (#1109); kept when the text changes.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    running: std::collections::BTreeMap<String, (String, crate::protocol::Progress)>,
}

/// The running steps of run `run_id`, if it is going (`dir` keeps the runs going, see
/// [`crate::profile::Profile::runs_in_progress_dir`]): each step with its peer and what that
/// last said it does, as of when its text last changed.
pub fn running_steps(
    dir: &std::path::Path,
    run_id: &str,
) -> Option<Vec<(String, String, crate::protocol::Progress)>> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|entry| std::fs::read(entry.path()).ok())
        .filter_map(|bytes| serde_json::from_slice::<PlanProgress>(&bytes).ok())
        .find(|kept| kept.run_id == run_id)
        .map(|kept| {
            kept.running
                .into_iter()
                .map(|(step, (peer, progress))| (step, peer, progress))
                .collect()
        })
}

impl PlanProgress {
    fn path(dir: &std::path::Path, plan: u64) -> PathBuf {
        dir.join(format!("{plan}.json"))
    }

    fn keep(&self, dir: &std::path::Path) -> Result<()> {
        std::fs::create_dir_all(dir)?;
        crate::store::write_atomic(&Self::path(dir, self.plan), &serde_json::to_vec(self)?)
    }

    fn save(&self, dir: &std::path::Path) {
        if let Err(e) = self.keep(dir) {
            eprintln!("  plan run {} isn't kept for a restart: {e:#}", self.run_id);
        }
    }

    /// Keeps what step `step` does while `state` runs, and forgets it once it doesn't; true
    /// when that changed: its peer, or its progress apart from the model's activity.
    fn running(&mut self, step: &str, state: &StepState) -> bool {
        match state {
            StepState::Running {
                peer,
                progress: Some(progress),
            } => {
                let now = (
                    peer.clone(),
                    crate::protocol::Progress {
                        activity: None,
                        ..progress.clone()
                    },
                );
                let changed = self.running.get(step) != Some(&now);
                if changed {
                    self.running.insert(step.to_owned(), now);
                }
                changed
            }
            _ => self.running.remove(step).is_some(),
        }
    }

    /// Step `step` is in `state` now.
    fn step(&mut self, step: &str, state: &StepState) {
        if !state.finished() {
            return;
        }
        self.sent.remove(step);
        if let StepState::Done {
            patch: Some(patch), ..
        } = state
        {
            self.patches.insert(step.to_owned(), patch.clone());
        }
        self.finished.insert(step.to_owned(), state.clone());
    }

    /// Where the run goes on from after a restart, or for a run that resumes a stopped one,
    /// from the start.
    fn resume(&self) -> crate::plan::Resume {
        let finished = self
            .finished
            .iter()
            .map(|(step, state)| {
                let mut state = state.clone();
                if let StepState::Done { patch, .. } = &mut state {
                    *patch = self.patches.get(step).cloned();
                }
                (step.clone(), state)
            })
            .collect();
        crate::plan::Resume {
            finished,
            sent: self.sent.clone(),
            pulls: self
                .resumes
                .as_ref()
                .map(|r| r.pulls.clone())
                .unwrap_or_default(),
            avoid: self
                .resumes
                .as_ref()
                .and_then(|r| r.automatic.as_ref())
                .map(|r| r.avoid.clone())
                .unwrap_or_default(),
            redo: self
                .resumes
                .as_ref()
                .map(|r| r.redo.clone())
                .unwrap_or_default(),
        }
    }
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
    ready: Plan,
    recipients: crate::plan::Recipients,
    work: Option<Arc<dyn crate::workiq::context::WorkContext>>,
    progress: PlanProgress,
    launch: PlanLaunch,
) -> crate::schedule::Outcome {
    let PlanLaunch {
        cancellation,
        pauses,
        moves,
        saved,
        start,
    } = launch;
    let (_work, restarted) = match start {
        PlanStart::New(active) => (active, false),
        PlanStart::Restarted => (shared.agent.work_in_progress().await, true),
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
    };
    let mut tracking_problem = None;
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
                    Err(err) => {
                        let problem =
                            format!("The run's issues on GitHub aren't followed any more: {err:#}");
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
                    Err(err) => {
                        let problem =
                            format!("The run's issues on GitHub aren't taken up: {err:#}");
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
            Err(e) => {
                shared.system("warn", format!("The run isn't tracked on GitHub: {e:#}"));
                None
            }
        }
    };
    if let Some(t) = &tracking
        && !restarted
    {
        show_tracked(&shared, &step_ids, &t.tracked, 0);
    }
    // Steps that ended before a restart, or in the run this one resumes, were shown and
    // tracked then: until a sign-off has one done again.
    let mut ended_before: std::collections::HashSet<String> =
        progress.finished.keys().cloned().collect();
    if restarted {
        tokio::select! {
            _ = wait_for_peers(&shared, &ready, &ended_before) => {},
            _ = cancellation.cancelled() => {},
        }
    }
    let resume = progress.resume();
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
    progress.lock().unwrap().save(&dir);
    // Each pause and resume is kept with the run, shown on its steps' cards and told to
    // its plan record (#1035).
    {
        let (kept, dir, steps) = (progress.clone(), dir.clone(), step_ids.clone());
        let notice = tracking.as_ref().map(crate::tracker::Tracking::pauses);
        let weak = Arc::downgrade(&shared);
        let keep = move |paused: &crate::plan::Paused| {
            {
                let mut kept = kept.lock().unwrap();
                kept.paused = paused.clone();
                kept.save(&dir);
            }
            if let Some(shared) = weak.upgrade() {
                show_pauses(&shared, &steps, paused);
            }
            if let Some(notice) = &notice {
                // The plan record says what its owner paused; waits and overlaps are the card's.
                notice.paused(&paused.pauses_only());
            }
        };
        pauses.set_keep(keep);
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
    // What it waits for holds it until met (#1094); the plans and open pull requests that
    // touch its files show on its card as it starts.
    let wait_repo = crate::tracker::plans_repository(&profile, &plan)
        .ok()
        .flatten();
    let watcher = tokio::spawn(watch_waits(
        shared.clone(),
        plan_id,
        wait_repo.clone(),
        pauses.clone(),
    ));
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
                let found =
                    plan_overlaps(&shared, &plan, Some(plan_id), wait_repo.as_deref()).await;
                pauses.set_overlaps(found);
                recheck.notified().await;
            }
        })
    });
    let journal = {
        let (progress, dir) = (progress.clone(), dir.clone());
        crate::plan::Journal(Arc::new(move |step: &str, sent: &crate::plan::SentStep| {
            let mut kept = progress.lock().unwrap();
            kept.sent.insert(step.to_owned(), sent.clone());
            kept.save(&dir);
        }))
    };
    let ctx = crate::plan::RunContext {
        run_id: Some(run_id.clone()),
        plan: Some(plan_id),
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
        cancellation,
        pauses: pauses.clone(),
        moves: moves.clone(),
        fallback_minute: None,
        notices: crate::plan::notices(
            &shared.info.profile,
            &match &resuming {
                Some(r) => crate::resume::running_plan(&plan, &r.reused),
                None => plan.clone(),
            },
        ),
        retro: crate::retro::Trace::new(&plan),
        owner_profile: Some(shared.info.profile.clone()),
        merge_checks: Default::default(),
    };
    let agent = shared.agent.clone();
    // Steps sent since the run (re)started: one its owner stops waits again, and isn't
    // waited for after a restart.
    let mut sent_steps: std::collections::HashSet<String> = std::collections::HashSet::new();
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
                            round, superseded, ..
                        } = &mut sent.work
                    {
                        *round = review.round;
                        *superseded = true;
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
                shared.update_task(id, |t| {
                    apply_state(&shared, t, state);
                    if let Some(to) = &moved {
                        t.target = moved_target(&t.target, to);
                    }
                });
                develop::follow::step_changed(&shared, &run_id, plan_id, step, state);
            }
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
                if resuming.is_some() {
                    shared.runs_changed();
                }
            }
        },
    )
    .await;
    // An ended plan has nothing left to pause, resume or move.
    watcher.abort();
    if let Some(overlaps) = overlaps {
        overlaps.abort();
    }
    pauses.set_keep(|_| {});
    moves.set_keep(|_| {});
    shared.plans.lock().unwrap().remove(&plan_id);
    show_pauses(&shared, &step_ids, &crate::plan::Paused::default());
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
    let saved_run = match run.save(&runs_dir) {
        Ok(_) => {
            let path = PlanProgress::path(&dir, plan_id);
            if let Err(e) = std::fs::remove_file(&path)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                shared.system("warn", format!("Could not remove {}: {e}", path.display()));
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
    if saved_run.is_ok()
        && let Some(retries) = shared.auto_resumes.get()
    {
        retries.saved(&run);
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
    crate::schedule::Outcome {
        verdict: run.verdict_line(),
        run_id: saved_run.ok(),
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
/// [`PlanProgress`]): their steps' tasks are taken up again. How many tasks it took up.
fn resume_plans(shared: &AppState) -> usize {
    let dir = shared.info.profile.runs_in_progress_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return 0;
    };
    let mut taken = 0;
    for path in entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
    {
        let Some(progress) = std::fs::read(&path)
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
        let run_id = progress.run_id.clone();
        match resume_plan(shared, progress) {
            Ok(n) => taken += n,
            Err(e) => {
                shared.system(
                    "warn",
                    format!("Plan run {run_id} doesn't go on after the restart: {e}"),
                );
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    taken
}

/// Goes on with one plan run (see [`resume_plans`]); how many tasks it took up.
fn resume_plan(shared: &AppState, progress: PlanProgress) -> Result<usize, String> {
    let profile = &shared.info.profile;
    let mut plan = Plan::parse(&progress.text).map_err(|e| format!("{e:#}"))?;
    // A run that resumes a stopped one: its steps run where it moved them, and only those
    // that run need Work IQ.
    let running = match &progress.resumes {
        Some(r) => {
            crate::resume::move_steps(&mut plan, &r.moved).map_err(|e| format!("{e:#}"))?;
            crate::resume::running_plan(&plan, &r.reused)
        }
        None => plan.clone(),
    };
    let ready = plan
        .prepare(&profile.knowledge(), &profile.skills())
        .map_err(|e| format!("{e:#}"))?;
    let work = crate::plan::work_context(profile, &running).map_err(|e| format!("{e:#}"))?;
    let recipients = crate::plan::Recipients::of(&shared.agent, profile);
    let mut open = 0;
    for (step, id) in &progress.steps {
        match progress.finished.get(step) {
            // It ended after the tasks were last kept: shown as it ended.
            Some(state) => shared.update_task(*id, |t| {
                if t.output.as_deref() == Some(STOPPED) {
                    apply_state(shared, t, state);
                }
            }),
            None => {
                open += 1;
                shared.update_task(*id, |t| {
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
    spawn_plan(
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
    Ok(open)
}

/// Runs the profile's scheduled plans like plans started here, so their steps show
/// up as tasks. Checks every 30 seconds (`PROOFKIN_SCHEDULE_TICK_SECS` overrides it).
fn start_scheduler(shared: &AppState) {
    use crate::schedule::{Launch, Outcome, Schedule, Scheduler};
    let weak = Arc::downgrade(shared);
    let launch: Launch = Arc::new(move |schedule: Schedule| {
        let s = weak.upgrade().context("the agent stopped")?;
        let started = start_plan(&s, schedule.plan.clone(), None).map_err(|e| anyhow!(e))?;
        s.system(
            "task",
            format!(
                "Scheduled plan '{}' started ({})",
                schedule.name, schedule.when
            ),
        );
        Ok(Box::pin(async move {
            started.done.await.unwrap_or_else(|_| Outcome {
                verdict: "cancelled: the run was stopped".to_owned(),
                run_id: None,
            })
        }))
    });
    let weak = Arc::downgrade(shared);
    let scheduler = Scheduler::new(shared.info.profile.schedules_path(), launch).on_change(
        Arc::new(move || {
            if let Some(s) = weak.upgrade() {
                s.send(json!({ "type": "schedules" }));
            }
        }),
    );
    let tick = crate::profile::env_setting("SCHEDULE_TICK_SECS")
        .and_then(|v| v.parse().ok())
        .unwrap_or(30);
    scheduler.spawn(Duration::from_secs(tick));
    let _ = shared.scheduler.set(scheduler);
}

fn schedules_json(s: &Shared) -> Result<Value, ApiError> {
    let store = crate::schedule::ScheduleStore::load(&s.info.profile.schedules_path())
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let running = |name: &str| s.scheduler.get().is_some_and(|x| x.is_running(name));
    Ok(json!(
        store
            .schedules
            .iter()
            .map(|sch| {
                let running = running(&sch.name);
                // A run recorded as running that isn't (the agent stopped mid-run).
                let status = match sch.last_status() {
                    _ if running => Some("running"),
                    Some("running") => Some("cancelled"),
                    status => status,
                };
                json!({
                    "name": sch.name,
                    "when": sch.when,
                    "when_parts": crate::schedule::when_parts(&sch.when),
                    "source": sch.source,
                    "enabled": sch.enabled,
                    "running": running,
                    "steps": crate::plan::Plan::parse(&sch.plan).map(|p| p.steps.len()).unwrap_or(0),
                    "plan": sch.plan,
                    "next_unix": sch.next_run().map(|t| t.timestamp()),
                    "next_runs": sch.next_runs(3).iter().map(|t| t.timestamp()).collect::<Vec<_>>(),
                    "retry_unix": sch.retry_unix,
                    "last_run_unix": sch.last_run_unix,
                    "last_result": sch.last_result,
                    "last_status": status,
                    "last_run_id": sch.last_run_id,
                })
            })
            .collect::<Vec<_>>()
    ))
}

async fn list_schedules(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({ "schedules": schedules_json(&s)? })))
}

/// Changes the profile's schedules under their lock, then tells the page.
fn change_schedules<T>(
    s: &Shared,
    change: impl FnOnce(&mut crate::schedule::ScheduleStore) -> anyhow::Result<T>,
) -> Result<T, ApiError> {
    let out = crate::schedule::ScheduleStore::update(&s.info.profile.schedules_path(), change)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    s.send(json!({ "type": "schedules" }));
    Ok(out)
}

#[derive(Deserialize)]
struct ScheduleBody {
    name: String,
    when: String,
    plan: String,
    #[serde(default)]
    source: String,
}

async fn add_schedule(
    State(s): State<AppState>,
    Json(body): Json<ScheduleBody>,
) -> Result<Json<Value>, ApiError> {
    let source = if body.source.trim().is_empty() {
        "web UI".to_owned()
    } else {
        body.source
    };
    let schedule = crate::schedule::Schedule::new(&body.name, &body.when, &body.plan, &source)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let next = schedule.next_run();
    change_schedules(&s, |store| {
        if store.get(&schedule.name).is_some() {
            bail!(
                "a schedule named '{}' already exists: edit it, or pick another name",
                schedule.name
            );
        }
        store.add(schedule);
        Ok(())
    })?;
    s.system(
        "info",
        format!(
            "Scheduled plan '{}' ({}); next run {}",
            body.name,
            body.when.trim(),
            next.map(|t| t.format("%a %Y-%m-%d %H:%M").to_string())
                .unwrap_or_default()
        ),
    );
    Ok(Json(json!({ "schedules": schedules_json(&s)? })))
}

#[derive(Deserialize)]
struct ScheduleEdit {
    #[serde(default)]
    when: Option<String>,
    #[serde(default)]
    plan: Option<String>,
}

/// Changes when a schedule runs (counting from now) and/or the plan it runs.
async fn edit_schedule(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<ScheduleEdit>,
) -> Result<Json<Value>, ApiError> {
    change_schedules(&s, |store| {
        let schedule = store
            .get_mut(&name)
            .with_context(|| format!("no schedule named '{name}'"))?;
        if let Some(plan) = &body.plan {
            schedule.set_plan(plan)?;
        }
        if let Some(when) = body.when.as_deref().filter(|w| w.trim() != schedule.when) {
            schedule.set_when(when)?;
        }
        Ok(())
    })?;
    Ok(Json(json!({ "schedules": schedules_json(&s)? })))
}

#[derive(Deserialize)]
struct WhenBody {
    when: String,
}

/// What `when` means: its parts and its next three run times, or why it's invalid.
async fn preview_when(Json(body): Json<WhenBody>) -> Json<Value> {
    Json(
        match crate::schedule::upcoming(&body.when, &chrono::Local::now(), 3) {
            Ok(next) => json!({
                "ok": true,
                "parts": crate::schedule::when_parts(&body.when),
                "next": next.iter().map(|t| t.timestamp()).collect::<Vec<_>>(),
            }),
            Err(e) => json!({ "ok": false, "error": format!("{e:#}") }),
        },
    )
}

#[derive(Deserialize)]
struct ToggleBody {
    enabled: bool,
}

/// Pauses a schedule, or resumes it counting from now (paused runs are not caught up).
async fn toggle_schedule(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<ToggleBody>,
) -> Result<Json<Value>, ApiError> {
    change_schedules(&s, |store| {
        store
            .get_mut(&name)
            .with_context(|| format!("no schedule named '{name}'"))?
            .set_enabled(body.enabled);
        Ok(())
    })?;
    Ok(Json(json!({ "schedules": schedules_json(&s)? })))
}

async fn run_schedule(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let scheduler = s
        .scheduler
        .get()
        .ok_or_else(|| bad_request("schedules are not running"))?;
    scheduler
        .trigger(&name)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!({ "schedules": schedules_json(&s)? })))
}

async fn remove_schedule(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    change_schedules(&s, |store| {
        if !store.remove(&name) {
            bail!("no schedule named '{name}'");
        }
        Ok(())
    })?;
    Ok(Json(json!({ "schedules": schedules_json(&s)? })))
}

#[derive(Deserialize)]
struct SquadBody {
    name: String,
    members: Vec<String>,
}

async fn save_squad(
    State(s): State<AppState>,
    Json(body): Json<SquadBody>,
) -> Result<Json<Value>, ApiError> {
    SquadStore::check_name(body.name.trim()).map_err(|e| bad_request(format!("{e:#}")))?;
    let trusted = s.agent.trusted();
    if let Some(unknown) = body
        .members
        .iter()
        .find(|m| trusted.get_by_name(m).is_none())
    {
        return Err(bad_request(format!("'{unknown}' is not on the allowlist")));
    }
    let saved = {
        let mut squads = s.squads.lock().unwrap();
        squads
            .set(body.name.trim(), body.members)
            .map_err(|e| bad_request(format!("{e:#}")))?;
        squads.save(&s.info.profile.squads_path())
    };
    saved.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    s.system("info", format!("Squad {} saved", body.name.trim()));
    s.broadcast_peers();
    Ok(Json(json!({ "name": body.name.trim() })))
}

async fn remove_squad(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let saved = {
        let mut squads = s.squads.lock().unwrap();
        if !squads.remove(&name) {
            return Err(bad_request(format!("there is no squad {name}")));
        }
        squads.save(&s.info.profile.squads_path())
    };
    saved.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    s.broadcast_peers();
    Ok(Json(json!({ "removed": name })))
}

#[derive(Deserialize)]
struct ProjectBody {
    name: String,
    /// Its repositories, in the order their changes land unless `order` says.
    repos: Vec<String>,
    #[serde(default)]
    order: Vec<String>,
    #[serde(default)]
    tracker: Option<String>,
}

/// `POST /api/projects`: creates or replaces a project of several repositories (see
/// [`crate::project`]).
async fn save_project(
    State(s): State<AppState>,
    Json(body): Json<ProjectBody>,
) -> Result<Json<Value>, ApiError> {
    let project = crate::project::Project::new(
        &body.name,
        &body.repos,
        &body.order,
        body.tracker.as_deref(),
    )
    .map_err(|e| bad_request(format!("{e:#}")))?;
    crate::project::ProjectStore::update(&s.info.profile.projects_path(), |store| {
        store.set(project.clone());
        Ok(())
    })
    .map_err(|e| internal(format!("{e:#}")))?;
    s.system("info", format!("Project {} saved", project.name));
    s.broadcast_peers();
    Ok(Json(json!({ "name": project.name })))
}

/// `DELETE /api/projects/{name}`: plans that name it no longer check out.
async fn remove_project(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let path = s.info.profile.projects_path();
    let removed = crate::project::ProjectStore::update(&path, |store| Ok(store.remove(&name)))
        .map_err(|e| internal(format!("{e:#}")))?;
    if !removed {
        return Err(bad_request(format!("there is no project {name}")));
    }
    s.broadcast_peers();
    Ok(Json(json!({ "removed": name })))
}

fn internal(e: impl std::fmt::Display) -> ApiError {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": e.to_string() })),
    )
}

/// The health dashboard: monitors against their SLOs (last 24 hours), incident
/// events, peer task statistics, evidence runs and the knowledge base topics.
async fn ops_state(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    use crate::ops::{MonitorStore, monitor_stats, task_stats};
    let profile = &s.info.profile;
    let since = crate::runs::unix_now().saturating_sub(24 * 3600);
    let monitors = MonitorStore::load(&profile.monitors_path())
        .map_err(internal)?
        .monitors;
    let store = profile.ops_store();
    let incidents = store.incidents(since);
    // The whole log: an incident opened days ago may still be open.
    let stats = monitor_stats(
        &monitors,
        &store.samples(since),
        &store.incidents(0),
        &s.agent.shares(),
    );
    let audit: Vec<_> = AuditLog::read(&profile.audit_path(), 10_000)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.ts_ms >= since * 1000)
        .collect();
    let runs: Vec<_> = RunRecord::list(&profile.runs_dir())
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.started_unix >= since)
        .collect();
    let recent: Vec<_> = incidents.iter().rev().take(30).cloned().collect();
    // Other people whose peers acted with this owner's accounts (#1210).
    let workiq: Vec<_> = crate::workiq::audit::read(&profile.dir.join(crate::workiq::audit::FILE))
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.ts_ms >= since as i64 * 1000)
        .collect();
    let people = crate::audit::people_as_you(&audit, &workiq);
    // Folders with checks: what a new monitor can run.
    let checks: Vec<Value> = s
        .agent
        .shares()
        .shares
        .iter()
        .filter(|share| !share.checks.is_empty())
        .map(|share| json!({ "folder": share.name, "checks": share.checks }))
        .collect();
    // Each monitor's health, and what it checks how often.
    let listed: Vec<Value> = stats
        .iter()
        .map(|stat| {
            let mut v = json!(stat);
            if let Some(m) = monitors.iter().find(|m| m.name == stat.name) {
                v["share"] = json!(m.share);
                v["check"] = json!(m.check);
                v["every_secs"] = json!(m.every_secs);
                v["fail_after"] = json!(m.fail_after);
            }
            v
        })
        .collect();
    // Monitors with an open incident (one ongoing problem each), and factory agents whose
    // drift watch has one.
    let open: std::collections::BTreeSet<String> = crate::ops::open_incidents(&store.incidents(0))
        .into_values()
        .filter(|m| m.starts_with("factory:") || monitors.iter().any(|x| &x.name == m))
        .collect();
    Ok(Json(json!({
        "open_incidents": open.len(),
        "monitors": listed,
        "checks": checks,
        "incidents": recent,
        "tasks": task_stats(&audit),
        "people": people,
        // A run without claims proves nothing, so it neither passed nor failed.
        "runs": {
            "total": runs.len(),
            "passed": runs.iter().filter(|r| r.passed).count(),
            "failed": runs.iter().filter(|r| !r.passed && r.claims > 0).count(),
            "unclaimed": runs.iter().filter(|r| r.claims == 0).count(),
        },
        "knowledge": profile.knowledge().list(),
        // Requesters that delegated well above their usual in the last day, newest first.
        "unusual_delegation": s.agent.unusual_delegations(),
    })))
}

/// Adds a monitor of one of this agent's folders' checks; the agent starts checking it
/// within seconds.
async fn add_monitor(
    State(s): State<AppState>,
    Json(monitor): Json<crate::ops::Monitor>,
) -> Result<Json<Value>, ApiError> {
    let name = monitor.name.clone();
    let every = monitor.every_secs;
    let shares = s.agent.shares();
    crate::ops::MonitorStore::update(&s.info.profile.monitors_path(), |store| {
        if store.monitors.iter().any(|m| m.name == monitor.name) {
            bail!(
                "there is already a monitor '{}': pick another name, or remove that one first",
                monitor.name
            );
        }
        store.set(monitor, &shares)
    })
    .map_err(|e| bad_request(format!("{e:#}")))?;
    s.system(
        "info",
        format!(
            "Monitor {name} added: checked every {} while this agent runs",
            interval(every)
        ),
    );
    s.send(json!({ "type": "ops" }));
    Ok(Json(json!({ "added": name })))
}

/// How often, in words ("minute", "5 minutes").
fn interval(secs: u64) -> String {
    match secs {
        60 => "minute".to_owned(),
        3600 => "hour".to_owned(),
        s if s % 3600 == 0 => format!("{} hours", s / 3600),
        s if s % 60 == 0 => format!("{} minutes", s / 60),
        s => format!("{s} seconds"),
    }
}

/// Removes a monitor (its history stays; its open incidents are closed).
async fn delete_monitor(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = &s.info.profile;
    let removed = crate::ops::remove_monitor(&profile.monitors_path(), &profile.ops_store(), &name)
        .map_err(|e| internal(format!("{e:#}")))?;
    if !removed {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("there is no monitor '{name}'") })),
        ));
    }
    s.system("info", format!("Monitor {name} removed"));
    s.send(json!({ "type": "ops" }));
    Ok(Json(json!({ "removed": name })))
}

/// Parses a plan and checks it against the connected peers, their folders and
/// checks, squads, knowledge and skills, without running it.
async fn check_plan(State(s): State<AppState>, Json(body): Json<PlanBody>) -> Json<Value> {
    s.agent.settle_peers().await;
    Json(plan_check(&s, &body.text).await)
}

/// What's wrong with plan `text` before it runs: its syntax, and the peers, folders,
/// checks, squads, skills and knowledge it uses.
async fn plan_check(s: &Shared, text: &str) -> Value {
    let plan = match Plan::parse(text) {
        Ok(plan) => plan,
        Err(e) => {
            return json!({
                "ok": false,
                "problems": [{ "step": null, "error": true, "message": format!("{e:#}") }],
            });
        }
    };
    let squads = s.squads.lock().unwrap().clone();
    let profile = s.profile_now();
    let recipients = crate::plan::Recipients::of(&s.agent, &profile);
    let peers = s.agent.peers();
    let mut problems = crate::plan::preflight(
        &plan,
        &peers,
        &squads,
        &profile.knowledge(),
        &profile.skills(),
        &recipients,
    );
    problems.extend(tracker::check(&profile, &plan).await);
    problems.extend(tracker::work_repo_warning(&profile, &plan, &peers, &squads));
    // Where a project's plan works, and whether its pull requests merge in its order (#1158).
    if let Ok(Some(project)) = crate::project::of_plan(&profile, &plan) {
        problems.extend(crate::project::warnings(&project, &plan, &peers, &squads));
    }
    // Its waits, and the running plans and open pull requests that touch its files (#1094).
    problems.extend(
        wait_problems(s, &profile, &plan)
            .into_iter()
            .map(|message| crate::plan::Problem {
                step: None,
                claim: None,
                code: Some("plan_wait"),
                error: true,
                message,
                fixes: Vec::new(),
            }),
    );
    let tracker_repo = tracker::plans_repository(&profile, &plan).ok().flatten();
    problems.extend(
        plan_overlaps(s, &plan, None, tracker_repo.as_deref())
            .await
            .iter()
            .map(crate::plan::Overlap::problem),
    );
    json!({
        "ok": !problems.iter().any(|p| p.error),
        "problems": problems,
        "steps": plan.steps.len(),
        "claims": plan.claims.len(),
    })
}

#[derive(Serialize)]
struct PlanDraftOptions {
    providers: Vec<Value>,
    tracker: Option<String>,
    github_signed_in: bool,
    max_goal: usize,
    #[serde(flatten)]
    model_lists: crate::agent::OfferListStatus,
}

/// What the Plan editor's Describe view offers: the providers the profile is signed in
/// to, each with its default model, the tracker's repository and any lists still loading.
async fn plan_draft_options(State(shared): State<AppState>) -> Json<PlanDraftOptions> {
    let profile = shared.profile_now();
    let signed_in = crate::plan_draft::signed_in(&profile);
    let model_lists = models::list_in_background(&shared, &profile, &signed_in);
    let models = profile.models();
    let providers = signed_in
        .into_iter()
        .map(|p| {
            let model = crate::models::choice(&models, p).pick(None).ok().flatten();
            json!({ "provider": p, "model": model })
        })
        .collect();
    let tracker = crate::tracker::TrackerConfig::load(&profile.tracker_path())
        .ok()
        .flatten()
        .map(|c| c.repo);
    Json(PlanDraftOptions {
        providers,
        tracker,
        github_signed_in: profile.github_user().is_some(),
        max_goal: crate::plan_draft::MAX_GOAL,
        model_lists,
    })
}

async fn draft_plan_route(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<crate::plan_draft::Drafted>, ApiError> {
    let ask = serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    let by = factory::owner(&s);
    draft_plan(&s, ask, &by).await.map(Json)
}

/// The plan `ask` asks for, which `by` asked for: drafted by the profile's own model (see
/// [`crate::plan_draft`]), checked as Run plan checks it, and recorded in the activity and
/// the audit. Its progress goes out as `plan-draft` events. It runs nothing.
async fn draft_plan(
    s: &Shared,
    ask: crate::plan_draft::Ask,
    by: &str,
) -> Result<crate::plan_draft::Drafted, ApiError> {
    use crate::plan_draft;
    let started = SystemTime::now();
    ask.validate().map_err(|e| bad_request(format!("{e:#}")))?;
    let profile = s.profile_now();
    let project = ask
        .project(&profile)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let provider = plan_draft::provider_for(&profile, ask.provider).map_err(|e| {
        (
            StatusCode::CONFLICT,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    let model = ask
        .pick_model(&profile, provider)
        .map_err(|error| bad_request(format!("{error:#}")))?;
    let issue = match &ask.issue {
        Some(n) => Some(
            plan_draft::read_issue(&profile, n)
                .await
                .map_err(|e| bad_request(format!("{e:#}")))?,
        ),
        None => None,
    };
    s.agent.settle_peers().await;
    let squads = s.squads.lock().unwrap().clone();
    let recipients = crate::plan::Recipients::of(&s.agent, &profile);
    let available = plan_draft::Available::of(&profile, s.agent.peers(), squads, recipients).await;
    let (executor, own) = factory::executor_for(s, provider).await?;
    let progress = |line: String| s.send(json!({ "type": "plan-draft", "progress": line }));
    let drafted = plan_draft::write(
        executor.as_ref(),
        model,
        &plan_draft::Request {
            project,
            ..ask.request(issue)
        },
        &available,
        &progress,
    )
    .await;
    if let Some(own) = own {
        own.stop().await;
    }
    let drafted = drafted.map_err(|e| internal(format!("{e:#}")))?;
    plan_draft::record(&profile, &drafted, by, &s.agent.id().to_string(), started);
    s.system("info", plan_draft::activity(&drafted, by));
    Ok(drafted)
}

/// Changes the profile's own model suggests to a plan (see [`crate::plan_improve`]), having
/// read its last run's results and timings if it ran: the run asked for, or else the newest
/// saved run of this very plan. Its progress goes out as `plan-draft` events. It changes
/// nothing: the owner accepts or rejects each suggestion on the page.
async fn improve_plan(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<crate::plan_improve::Improved>, ApiError> {
    use crate::{plan_draft, plan_improve};
    let ask: plan_improve::Ask =
        serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    ask.validate().map_err(|e| bad_request(format!("{e:#}")))?;
    let profile = s.profile_now();
    let provider = plan_draft::provider_for(&profile, ask.provider).map_err(|e| {
        (
            StatusCode::CONFLICT,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    let model = crate::factory::draft::DraftModel::pick(
        &profile.models(),
        provider,
        ask.model.as_deref(),
        ask.effort.as_deref(),
    )
    .map_err(|e| bad_request(format!("{e:#}")))?;
    let runs_dir = profile.runs_dir();
    let (asked, plan) = (ask.run.clone(), ask.plan.clone());
    let run = tokio::task::spawn_blocking(move || match asked {
        Some(id) => crate::runs::RunRecord::load(&runs_dir, &id).map(Some),
        None => Ok(plan_improve::last_run(&runs_dir, &plan)),
    })
    .await
    .map_err(internal)?
    .map_err(|e| bad_request(format!("{e:#}")))?;
    s.agent.settle_peers().await;
    let squads = s.squads.lock().unwrap().clone();
    let recipients = crate::plan::Recipients::of(&s.agent, &profile);
    let available = plan_draft::Available::of(&profile, s.agent.peers(), squads, recipients).await;
    let (executor, own) = factory::executor_for(&s, provider).await?;
    let progress = |line: String| s.send(json!({ "type": "plan-draft", "progress": line }));
    let improved = plan_improve::improve(
        executor.as_ref(),
        model,
        &ask.plan,
        run.as_ref(),
        &available,
        &progress,
    )
    .await;
    if let Some(own) = own {
        own.stop().await;
    }
    let improved = improved.map_err(|e| internal(format!("{e:#}")))?;
    s.system(
        "info",
        plan_improve::activity(&improved, &factory::owner(&s)),
    );
    Ok(Json(improved))
}

/// GitHub: the profile's account, the GitHub CLI accounts it could use, and the
/// linked repositories with the branches agents' tasks made.
async fn github_state(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    use crate::github::{RepoStore, gh_accounts, task_branches};
    let profile = s.info.profile.reload().map_err(internal)?;
    let account = match &profile.config.github {
        Some(crate::profile::GithubAuth::Gh { user, host }) => {
            json!({ "user": user, "host": host })
        }
        None if profile.config.owner.is_some() => json!({ "owner": profile.config.owner }),
        None => Value::Null,
    };
    let accounts = tokio::task::spawn_blocking(gh_accounts)
        .await
        .unwrap_or_default();
    let mut repos = Vec::new();
    let shares = profile.shares().ok();
    for repo in RepoStore::load(&profile.repos_path())
        .map_err(internal)?
        .repos
    {
        let branches = task_branches(&repo).await.unwrap_or_default();
        // Learn this repository: whether its owner saved a skill for it, or has a draft to
        // review.
        let skill = shares
            .as_ref()
            .and_then(|shares| shares.get(&repo.name))
            .is_some_and(|share| share.skill.is_some());
        let skill_draft = crate::repo_skill::has_draft(&profile.dir, &repo.name);
        repos.push(json!({
            "name": repo.name, "slug": repo.slug, "host": repo.host, "branch": repo.branch,
            "path": repo.path.display().to_string(), "branches": branches,
            "skill": skill, "skill_draft": skill_draft,
            "no_ci": !crate::add_ci::has_workflows(&repo.path),
        }));
    }
    Ok(Json(json!({
        "account": account,
        "accounts": accounts,
        "repos": repos,
        "serving": s.info.serving,
        "copilot_review": profile.config.copilot_review,
        // A sign-in that waits for its code to be entered on GitHub, or the last one.
        "flow": s.gh.current(),
    })))
}

async fn github_copilot_review(
    State(s): State<AppState>,
    Json(body): Json<ToggleBody>,
) -> Result<Json<Value>, ApiError> {
    s.info
        .profile
        .set_copilot_review(body.enabled)
        .map_err(|error| bad_request(format!("{error:#}")))?;
    Ok(Json(json!({ "copilot_review": body.enabled })))
}

#[derive(Deserialize)]
struct GrantBody {
    /// Default: `project`, which the tracker's board needs.
    #[serde(default)]
    scopes: Vec<String>,
}

/// Gives the profile's GitHub account more scopes: gh is switched to it for the
/// refresh and back afterwards (see [`crate::gh_auth`]). Answers once gh shows its code.
async fn github_grant(
    State(s): State<AppState>,
    Json(body): Json<GrantBody>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    if profile.config.owner.is_some() {
        return Err(bad_request(
            "a digital worker uses its owner's GitHub account: grant the scope on the owner's agent",
        ));
    }
    let Some(crate::profile::GithubAuth::Gh { user, host }) = profile.config.github.clone() else {
        return Err(bad_request("sign in to GitHub first"));
    };
    let scopes = if body.scopes.is_empty() {
        vec!["project".to_owned()]
    } else {
        body.scopes
    };
    crate::gh_auth::check_scopes(&scopes).map_err(|e| bad_request(format!("{e:#}")))?;
    let kind = crate::gh_auth::Kind::Grant {
        login: user,
        scopes,
    };
    let shared = s.clone();
    let flow =
        s.gh.start(kind, &host, move |flow| report_flow(&shared, &flow))
            .await
            .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!({ "flow": flow })))
}

#[derive(Deserialize)]
struct NewLoginBody {
    #[serde(default)]
    host: Option<String>,
    /// Scopes for the new account's token on top of gh's own (e.g. `project`, `workflow`).
    #[serde(default)]
    scopes: Vec<String>,
}

/// Signs another account in to the GitHub CLI and makes the profile use it; gh's active
/// account is switched back afterwards. Answers once gh shows its code.
async fn github_sign_in_new(
    State(s): State<AppState>,
    Json(body): Json<NewLoginBody>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    if profile.config.owner.is_some() {
        return Err(bad_request(
            "digital workers use their owner's GitHub account",
        ));
    }
    let host = body
        .host
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| crate::profile::DEFAULT_GITHUB_HOST.to_owned());
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    {
        return Err(bad_request(format!("{host:?} isn't a GitHub host name")));
    }
    crate::gh_auth::check_scopes(&body.scopes).map_err(|e| bad_request(format!("{e:#}")))?;
    let kind = crate::gh_auth::Kind::SignIn {
        scopes: body.scopes,
    };
    let shared = s.clone();
    let flow =
        s.gh.start(kind, &host, move |flow| {
            let crate::gh_auth::State::Done { login } = &flow.state else {
                report_flow(&shared, &flow);
                return;
            };
            // The profile uses the new account, once GitHub accepts its token.
            let (login, host) = (login.clone(), flow.host.clone());
            tokio::spawn(async move {
                let profile = shared.info.profile.clone();
                let used = tokio::task::spawn_blocking(move || {
                    profile.reload()?.github_login(&login, &host)
                })
                .await;
                match used {
                    Ok(Ok(_)) => report_flow(&shared, &flow),
                    Ok(Err(e)) => shared.system(
                        "warn",
                        format!(
                            "Signed in to GitHub, but the profile can't use the account: {e:#}"
                        ),
                    ),
                    Err(e) => shared.system("warn", format!("{e:#}")),
                }
            });
        })
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!({ "flow": flow })))
}

/// Says in the activity feed how a GitHub CLI sign-in ended.
fn report_flow(s: &Shared, flow: &crate::gh_auth::Flow) {
    use crate::gh_auth::State;
    let back = flow
        .active_before
        .as_deref()
        .map(|a| format!("; the GitHub CLI's active account is {a} again"))
        .unwrap_or_default();
    let who = flow.login.as_deref().unwrap_or("the account");
    let (level, text) = match &flow.state {
        State::Done { login } if flow.kind == "grant" => (
            "info",
            format!(
                "GitHub: {login}'s token now has the {} scope{}{back}",
                flow.scopes.join(", "),
                if flow.scopes.len() == 1 { "" } else { "s" }
            ),
        ),
        State::Done { login } => (
            "info",
            format!("Signed in to GitHub as {login}@{}{back}", flow.host),
        ),
        State::Failed { reason } if flow.kind == "grant" => (
            "warn",
            format!("Granting GitHub access to {who} failed: {reason}"),
        ),
        State::Failed { reason } => ("warn", format!("GitHub sign-in failed: {reason}")),
        State::Cancelled if flow.kind == "grant" => (
            "info",
            format!("Granting GitHub access to {who} cancelled{back}"),
        ),
        State::Cancelled => ("info", format!("GitHub sign-in cancelled{back}")),
        State::Waiting => return,
    };
    s.system(level, text);
    if let Some(note) = &flow.note {
        s.system("warn", note.clone());
    }
}

async fn github_flow(State(s): State<AppState>) -> Json<Value> {
    Json(json!({ "flow": s.gh.current() }))
}

async fn cancel_github_flow(State(s): State<AppState>) -> Json<Value> {
    Json(json!({ "cancelled": s.gh.cancel() }))
}

#[derive(Deserialize)]
struct GithubLoginBody {
    user: String,
    host: String,
}

#[derive(Serialize)]
struct TrackerDetails {
    #[serde(flatten)]
    info: Value,
    waiting: Vec<WaitingRun>,
    waiting_error: Option<String>,
    error: Option<String>,
}

async fn tracker_details(
    profile: &Profile,
    slot: Slot,
) -> Result<Option<TrackerDetails>, ApiError> {
    let Some(config) = TrackerConfig::load(&slot.path(profile)).map_err(internal)? else {
        return Ok(None);
    };
    Ok(Some(match config.clone().connect(profile).await {
        Ok(tracker) => {
            let (waiting, waiting_error) = match tracker.waiting().await {
                Ok(waiting) => (waiting, None),
                Err(err) => (Vec::new(), Some(format!("{err:#}"))),
            };
            TrackerDetails {
                info: json!(tracker.info()),
                waiting,
                waiting_error,
                error: None,
            }
        }
        Err(err) => TrackerDetails {
            info: json!({ "repo": config.repo, "host": config.host, "project": config.project, "open_runs": config.open_runs }),
            waiting: Vec::new(),
            waiting_error: None,
            error: Some(format!("{err:#}")),
        },
    }))
}

async fn tracker_state(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let signed_in = profile.github().is_ok();
    let (main, tasks, other) = tokio::try_join!(
        tracker_details(&profile, Slot::Main),
        tracker_details(&profile, Slot::Tasks),
        async { tracker::waiting_other(&profile).await.map_err(internal) },
    )?;
    let mut state =
        json!({ "linked": main.is_some(), "signed_in": signed_in, "tasks": tasks, "other": other });
    if let Some(main) = main {
        state["tracker"] = main.info;
        state["waiting"] = json!(main.waiting);
        state["waiting_error"] = json!(main.waiting_error);
        state["error"] = json!(main.error);
    }
    Ok(Json(state))
}

#[derive(Deserialize)]
struct TrackerLink {
    repo: Option<String>,
    project: Option<String>,
}

impl TrackerLink {
    async fn prepare(self, profile: &Profile, slot: Slot) -> Result<Option<Tracker>, ApiError> {
        let Some(repo) = self.repo.filter(|repo| !repo.trim().is_empty()) else {
            if self
                .project
                .is_some_and(|project| !project.trim().is_empty())
            {
                return Err(bad_request(format!(
                    "give a repository for the {}'s board",
                    slot.label()
                )));
            }
            return Ok(None);
        };
        tracker::prepare_link(profile, &repo, self.project.as_deref())
            .await
            .map(Some)
            .map_err(|err| bad_request(format!("{}: {err:#}", slot.label())))
    }
}

#[derive(Deserialize)]
struct TrackerBody {
    #[serde(flatten)]
    main: TrackerLink,
    tasks: Option<TrackerLink>,
}

#[derive(Deserialize)]
struct TrackerQuery {
    #[serde(default, rename = "for")]
    slot: Slot,
}

#[derive(Deserialize)]
struct TrackerRepoQuery {
    name: String,
    #[serde(default, rename = "for")]
    slot: Slot,
}

async fn tracker_repo(
    State(s): State<AppState>,
    Query(query): Query<TrackerRepoQuery>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let tracker = tracker::open_repo(&profile, &query.name, query.slot)
        .await
        .map_err(|err| bad_request(format!("{err:#}")))?;
    Ok(Json(json!(tracker.info())))
}

#[derive(Deserialize)]
struct TrackerIssueQuery {
    repo: Option<String>,
    #[serde(default, rename = "for")]
    slot: Slot,
}

/// Issue `number` in the selected or linked repository (null when it doesn't exist).
async fn tracker_issue(
    State(s): State<AppState>,
    Path(number): Path<u64>,
    Query(query): Query<TrackerIssueQuery>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let tracker = match query.repo {
        Some(repo) => tracker::open_repo(&profile, &repo, query.slot).await,
        None => tracker::open(&profile, query.slot)
            .await
            .and_then(|linked| {
                linked.context("no tracker is linked: add tracker: owner/repo to the plan")
            }),
    }
    .map_err(|err| bad_request(format!("{err:#}")))?;
    let issue = tracker
        .issue_summary(number)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!({ "repo": tracker.config.repo, "issue": issue })))
}

async fn link_tracker(
    State(s): State<AppState>,
    Json(body): Json<TrackerBody>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let mut main = body.main.prepare(&profile, Slot::Main).await?;
    let mut tasks = match body.tasks {
        Some(tasks) => tasks.prepare(&profile, Slot::Tasks).await?,
        None => None,
    };
    if main.is_none() && tasks.is_none() {
        return Err(bad_request(
            "give a repository for the tracker or for tasks",
        ));
    }
    for (slot, tracker) in [(Slot::Main, &mut main), (Slot::Tasks, &mut tasks)] {
        if let Some(tracker) = tracker {
            tracker.save_link(&profile, slot, None).map_err(internal)?;
            let work = if slot == Slot::Tasks {
                "Task plans"
            } else {
                "Plan runs"
            };
            s.system(
                "info",
                format!(
                    "{work} are tracked as issues of {}{}",
                    tracker.config.repo,
                    match (&tracker.board, &tracker.board_problem) {
                        (Some(board), _) => format!(" on the board {}", board.title),
                        (None, Some(_)) =>
                            " (the board isn't updated yet: see Settings)".to_owned(),
                        (None, None) => String::new(),
                    }
                ),
            );
        }
    }
    Ok(Json(json!({
        "linked": Slot::Main.path(&profile).is_file(),
        "signed_in": true,
        "tracker": main.map(|tracker| tracker.info()),
        "tasks": tasks.map(|tracker| tracker.info()),
    })))
}

async fn unlink_tracker(
    State(s): State<AppState>,
    Query(query): Query<TrackerQuery>,
) -> Result<Json<Value>, ApiError> {
    if tracker::unlink(&s.info.profile, query.slot).map_err(internal)? {
        let message = if query.slot == Slot::Tasks {
            "The tasks tracker was unlinked (its issues stay on GitHub)"
        } else {
            "The main tracker was unlinked (its issues stay on GitHub)"
        };
        s.system("info", message);
    }
    Ok(Json(json!({ "linked": false })))
}

/// The tracker board's items (or the repository's open issues, without a board), with
/// their sub-issues and what they need, and notes on what couldn't be read.
async fn tracker_items(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let tracker = tracker::open(&profile, Slot::Main)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?
        .ok_or_else(|| bad_request("this agent has no tracker"))?;
    let found = tracker
        .items()
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!({
        "items": found.items,
        "notes": found.notes,
        "board": tracker.board.as_ref().map(|b| json!({ "title": b.title, "url": b.url })),
        "repo": tracker.config.repo,
    })))
}

/// Puts the repository's issues and pull requests on the tracker's board.
async fn add_to_board(
    State(s): State<AppState>,
    Json(body): Json<crate::tracker::AddItems>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let tracker = tracker::open(&profile, Slot::Main)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?
        .ok_or_else(|| bad_request("this agent has no tracker"))?;
    let result = tracker
        .add_to_board(&body)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let new = result.added.iter().filter(|a| !a.already).count();
    s.system(
        "info",
        format!(
            "Put {new} issue{} and pull request{} on the board ({} on it already)",
            if new == 1 { "" } else { "s" },
            if new == 1 { "" } else { "s" },
            result.added.len() - new
        ),
    );
    for problem in &result.problems {
        s.system("warn", format!("Tracker: {problem}"));
    }
    Ok(Json(json!(result)))
}

/// Closes the run issues whose sub-issues are all closed, and says what the rest wait for.
async fn sync_tracker(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let synced = tracker::sync(&profile)
        .await
        .map_err(|err| bad_request(format!("{err:#}")))?;
    report_closed(&s, Slot::Main, &synced.main.closed);
    if let Some(tasks) = &synced.tasks {
        report_closed(&s, Slot::Tasks, &tasks.closed);
    }
    for repo in &synced.other {
        report_repository_runs(&s, repo);
    }
    Ok(Json(json!(synced)))
}

fn report_closed(shared: &AppState, slot: Slot, numbers: &[u64]) {
    for num in numbers {
        shared.system(
            "info",
            format!(
                "Run issue #{num} on the {} is closed: all its sub-issues are",
                slot.label()
            ),
        );
    }
    if numbers.is_empty() {
        return;
    }
    if let Ok(Some(tracker)) = tracker::TrackerConfig::load(&slot.path(&shared.profile_now())) {
        develop::follow::issues_closed(shared, &tracker.repo, numbers, ": all its sub-issues are");
    }
}

fn report_repository_runs(shared: &AppState, repo: &tracker::RepositoryRuns) {
    for num in &repo.runs.closed {
        shared.system(
            "info",
            format!(
                "Run issue {}#{num} is closed: all its sub-issues are",
                repo.repo
            ),
        );
    }
    develop::follow::issues_closed(
        shared,
        &repo.repo,
        &repo.runs.closed,
        ": all its sub-issues are",
    );
    if let Some(err) = &repo.error {
        eprintln!("checking the open runs in {}: {err}", repo.repo);
    }
}

/// Every 10 minutes (`PROOFKIN_TRACKER_SETTLE_SECS`; 0: never), closes the tracked run
/// issues whose pull requests have all merged (see [`crate::tracker::settle`]).
fn settle_tracked_runs(shared: &AppState) {
    let secs = crate::profile::env_setting("TRACKER_SETTLE_SECS")
        .and_then(|v| v.parse().ok())
        .unwrap_or(600);
    if secs == 0 {
        return;
    }
    let weak = Arc::downgrade(shared);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(secs));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let Some(s) = weak.upgrade() else { break };
            let profile = s.profile_now();
            let (linked, other) =
                tokio::join!(tracker::settle(&profile), tracker::settle_other(&profile));
            for (slot, closed) in linked {
                match closed {
                    Ok(closed) => report_closed(&s, slot, &closed),
                    Err(err) => eprintln!("settling the {}: {err:#}", slot.label()),
                }
            }
            match other {
                Ok(repos) => {
                    for repo in &repos {
                        report_repository_runs(&s, repo);
                    }
                }
                Err(err) => eprintln!("settling run issues in other repositories: {err:#}"),
            }
        }
    });
}

async fn github_sign_in(
    State(s): State<AppState>,
    Json(body): Json<GithubLoginBody>,
) -> Result<Json<Value>, ApiError> {
    let mut profile = s.info.profile.reload().map_err(internal)?;
    let login = tokio::task::spawn_blocking(move || {
        profile
            .github_login(&body.user, &body.host)
            .map(|l| (l, body.host))
    })
    .await
    .map_err(internal)?
    .map_err(|e| bad_request(format!("{e:#}")))?;
    s.system(
        "info",
        format!("Signed in to GitHub as {}@{}", login.0, login.1),
    );
    Ok(Json(json!({ "login": login.0 })))
}

#[derive(Deserialize)]
struct LinkBody {
    repo: String,
    name: Option<String>,
    #[serde(default)]
    access: Access,
    /// `name=command` lines.
    #[serde(default)]
    checks: Vec<String>,
    /// Allowlisted peers to grant the folder to.
    #[serde(default)]
    grant: Vec<String>,
}

async fn link_repo(
    State(s): State<AppState>,
    Json(body): Json<LinkBody>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let checks: Vec<String> = body
        .checks
        .into_iter()
        .filter(|c| !c.trim().is_empty())
        .collect();
    let checks = crate::shares::parse_checks(&checks).map_err(|e| bad_request(format!("{e:#}")))?;
    let name = body.name.filter(|n| !n.trim().is_empty());
    let repo_notes =
        check_link_grant(&s, &profile, &body.repo, name.as_deref(), &body.grant).await?;
    let (repo, shares) =
        crate::github::link(&profile, &body.repo, name.as_deref(), body.access, checks)
            .await
            .map_err(|e| bad_request(format!("{e:#}")))?;
    s.agent.set_shares(shares);
    grant_folder(&s, &repo.name, &body.grant)?;
    s.system(
        "info",
        format!(
            "Linked {} as folder {} (a worktree per task){}",
            repo.slug,
            repo.name,
            repo_notes
                .iter()
                .map(|note| format!("; {note}"))
                .collect::<String>()
        ),
    );
    s.broadcast_peers();
    Ok(Json(json!({ "name": repo.name, "branch": repo.branch })))
}

/// Grants folder `folder` to the allowlisted peers named in `grant`.
fn grant_folder(s: &Shared, folder: &str, grant: &[String]) -> Result<(), ApiError> {
    if grant.is_empty() {
        return Ok(());
    }
    s.edit_trust(
        |trust| {
            let mut granted = Vec::new();
            for peer in &mut trust.peers {
                if grant.contains(&peer.name) && !peer.shares.iter().any(|f| f == folder) {
                    peer.shares.push(folder.to_owned());
                    granted.push(peer.id);
                }
            }
            Ok(granted)
        },
        |agent, granted| {
            let live = agent.trusted();
            for id in granted {
                if let Some(mut peer) = live.unheld(id)
                    && !peer.shares.iter().any(|f| f == folder)
                {
                    peer.shares.push(folder.to_owned());
                    agent.allow(peer);
                }
            }
        },
    )
    .map(drop)
    .map_err(trust_edit_error)
}

#[derive(Deserialize)]
struct NewRepoBody {
    #[serde(flatten)]
    repo: crate::repo_new::NewRepo,
    /// The access peers get to the folder on this agent.
    #[serde(default)]
    access: Access,
    /// A digital worker of this profile to link it on, instead of this agent.
    #[serde(default)]
    peer: Option<String>,
    /// Allowlisted peers to grant the folder on this agent to.
    #[serde(default)]
    grant: Vec<String>,
    /// The owner confirmed the name, the visibility and the owner: without it, only what
    /// would be made is said, and nothing is.
    #[serde(default)]
    confirm: bool,
}

/// `POST /api/new-repo` (#1155): a new GitHub repository from a starter, linked as a folder
/// with the starter's checks, on this agent or a digital worker of its profile. Without
/// `confirm`, it says what it would make and makes nothing.
async fn new_repo(
    State(s): State<AppState>,
    Json(body): Json<NewRepoBody>,
) -> Result<Json<Value>, ApiError> {
    let me = s.info.profile.reload().map_err(internal)?;
    let refused = |e: anyhow::Error| bad_request(format!("{e:#}"));
    let peer = body
        .peer
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned);
    if !body.confirm {
        let target = match &peer {
            Some(name) => crate::workers::worker_of(&me, name).map_err(|_| {
                bad_request(format!(
                    "'{name}' isn't a digital worker of yours: link the repository on its agent"
                ))
            })?,
            None => me.clone(),
        };
        let planned = crate::repo_new::plan(&target, &body.repo)
            .await
            .map_err(refused)?;
        let message = format!("{} Nothing is created until you confirm.", planned.summary);
        return Ok(Json(json!({ "plan": planned, "message": message })));
    }
    let (made, on, note) = match &peer {
        Some(name) => {
            let (worker, made) =
                crate::repo_new::create_for_worker(&me, s.agent.id(), name, &body.repo)
                    .await
                    .map_err(refused)?;
            let note = if worker.is_running() {
                format!(" Restart {name} so it lets you use the folder.")
            } else {
                format!(" Start {name} to work in it.")
            };
            (made, name.clone(), note)
        }
        None => {
            let made = crate::repo_new::create(&me, &body.repo, body.access, None)
                .await
                .map_err(refused)?;
            s.agent.set_shares(me.shares().map_err(internal)?);
            let (granted, said) = new_repo_grant(&s, &me, &made.folder, &body.grant).await?;
            grant_folder(&s, &made.folder, &granted)?;
            s.broadcast_peers();
            let note: String = said.iter().map(|words| format!(" {words}.")).collect();
            (made, "this agent".to_owned(), note)
        }
    };
    let message = format!("{}{note}", crate::repo_new::made_text(&made, &on));
    s.system("info", message.clone());
    Ok(Json(
        json!({ "made": made, "peer": peer, "message": message }),
    ))
}

/// Of the allowlisted peers named `grant`, those that may have folder `folder`, which holds
/// a repository just made on GitHub: when this agent checks other people's peers' GitHub
/// access (see [`crate::repo_access`]), each one that may delegate tasks only if the GitHub
/// account it proved may read the repository. Returns their names, and what to say about
/// those that don't get it and those that get it read-only.
async fn new_repo_grant(
    s: &AppState,
    profile: &crate::Profile,
    folder: &str,
    grant: &[String],
) -> Result<(Vec<String>, Vec<String>), ApiError> {
    let Some(access) = s.agent.repo_access().filter(|_| !grant.is_empty()) else {
        return Ok((grant.to_vec(), Vec::new()));
    };
    let trust = profile.trust().map_err(internal)?;
    let repos = crate::github::RepoStore::load(&profile.repos_path()).map_err(internal)?;
    let shares = s.agent.shares();
    let folders = [folder.to_owned()];
    let (mut granted, mut said) = (Vec::new(), Vec::new());
    for name in grant {
        // Folders only matter to peers that may delegate tasks (see `check_repo_grant`).
        let Some(peer) = trust.get_by_name(name).filter(|p| p.can_delegate) else {
            granted.push(name.clone());
            continue;
        };
        match access
            .check_grant(&trust, &peer.id, name, &[], &folders, &shares, &repos.repos)
            .await
        {
            Ok(notes) => {
                granted.push(name.clone());
                said.extend(notes);
            }
            Err(why) => said.push(why),
        }
    }
    Ok((granted, said))
}

/// Before linking repository `input` as folder `name` and sharing it with the peers named
/// `grant`: when this agent checks other people's peers' GitHub access (see
/// [`crate::repo_access`]), that the GitHub account each of them that may delegate tasks
/// proved may read it. Ok: notes on those that get it read-only; Err: why one can't have it.
async fn check_link_grant(
    s: &AppState,
    profile: &crate::Profile,
    input: &str,
    name: Option<&str>,
    grant: &[String],
) -> Result<Vec<String>, ApiError> {
    let Some(access) = s.agent.repo_access().filter(|_| !grant.is_empty()) else {
        return Ok(Vec::new());
    };
    let trust = profile.trust().map_err(internal)?;
    let peers: Vec<&TrustedPeer> = trust
        .peers
        .iter()
        .filter(|p| p.can_delegate && grant.contains(&p.name) && !access.owns(&trust, &p.id))
        .collect();
    if peers.is_empty() {
        return Ok(Vec::new());
    }
    let creds = profile
        .github()
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let (host, slug) =
        crate::github::parse_repo(input, &creds.host).map_err(|e| bad_request(format!("{e:#}")))?;
    let folder = match name {
        Some(name) => name.to_owned(),
        None => crate::github::default_name(&slug).map_err(|e| bad_request(format!("{e:#}")))?,
    };
    let repo = crate::github::Repo {
        name: folder.clone(),
        slug,
        host,
        path: std::path::PathBuf::new(),
        branch: String::new(),
    };
    let mut notes = Vec::new();
    for peer in peers {
        let note = access
            .check_folder(&trust, &peer.id, &peer.name, &folder, &repo)
            .await
            .map_err(bad_request)?;
        notes.extend(note);
    }
    Ok(notes)
}

async fn unlink_repo(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let shares =
        crate::github::unlink(&profile, &name, false).map_err(|e| bad_request(format!("{e:#}")))?;
    s.agent.set_shares(shares);
    s.system("info", format!("Unlinked {name} (the clone stays on disk)"));
    Ok(Json(json!({ "unlinked": name })))
}

fn linked(
    s: &Shared,
    name: &str,
) -> Result<(crate::github::Repo, crate::github::GithubCredentials), ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let repo = crate::github::RepoStore::load(&profile.repos_path())
        .map_err(internal)?
        .get(name)
        .map_err(|e| bad_request(format!("{e:#}")))?
        .clone();
    let creds = profile
        .github()
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok((repo, creds))
}

async fn sync_repo(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (repo, creds) = linked(&s, &name)?;
    let head = creds
        .sync(&repo)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!({ "head": head, "branch": repo.branch })))
}

#[derive(Deserialize)]
struct PrBody {
    branch: String,
    title: String,
    #[serde(default)]
    body: String,
    /// Append the proof the branch's commit carries, if it has one (default: yes).
    #[serde(default = "yes")]
    proof: bool,
}

fn yes() -> bool {
    true
}

async fn open_pr(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<PrBody>,
) -> Result<Json<Value>, ApiError> {
    let (repo, creds) = linked(&s, &name)?;
    if body.title.trim().is_empty() {
        return Err(bad_request("the pull request needs a title"));
    }
    let mut text = body.body;
    let mut proven = false;
    creds
        .push(&repo, &body.branch)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    if body.proof {
        let profile = s.info.profile.reload().map_err(internal)?;
        if let Ok(Some(proof)) = creds.pr_proof(&repo, &body.branch, &profile).await {
            text += &proof.markdown;
            proven = true;
        }
    }
    let url = creds
        .create_pr(&repo, &body.branch, body.title.trim(), &text)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    s.system(
        "info",
        format!(
            "Opened pull request {url}{}",
            if proven { " with its proof" } else { "" }
        ),
    );
    Ok(Json(json!({ "url": url, "proof": proven })))
}

/// Add CI (#1153): what it offers linked repository `name`, as its clone has it: the
/// workflow, its runner, toolchains and checks, and what the owner confirms (`offer` is null
/// when the repository has a workflow).
async fn add_ci_offer(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let offer =
        crate::add_ci::offer_for(&profile, &name).map_err(|e| bad_request(format!("{e:#}")))?;
    let summary = offer.as_ref().map(|offer| offer.summary(&name));
    Ok(Json(json!({ "offer": offer, "summary": summary })))
}

/// Add CI: opens the pull request that adds the workflow to linked repository `name`.
async fn add_ci_open(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let (offer, url) = crate::add_ci::open_pull_request(&profile, &name)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    s.system(
        "info",
        format!(
            "Opened pull request {url}: it adds CI to {name} ({})",
            offer.path
        ),
    );
    Ok(Json(json!({ "url": url, "offer": offer })))
}

#[derive(Deserialize)]
struct ProofQuery {
    branch: String,
}

/// Where the work of each of a linked repository's task branches is (see
/// [`crate::github::branch_states`]), asked of GitHub with the profile's account, against
/// the repository's branch as GitHub has it now (fetched when the last fetch is a few
/// minutes old); what went wrong instead, if GitHub can't say.
async fn repo_branches(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (repo, creds) = linked(&s, &name)?;
    // Offline, the clone's own copy is used: the states are as of its last fetch.
    let stale = creds
        .refresh_base(&repo, Duration::from_secs(300))
        .await
        .err()
        .map(|e| format!("{e:#}"));
    let branches = crate::github::task_branches(&repo)
        .await
        .unwrap_or_default();
    let api = crate::tracker::GhApi::new(creds);
    Ok(Json(
        match crate::github::branch_states(&api, &repo, &branches).await {
            Ok(states) => json!({ "states": states, "fetch_error": stale }),
            Err(e) => json!({ "states": {}, "error": format!("{e:#}"), "fetch_error": stale }),
        },
    ))
}

/// What a pull request from a task branch would carry: its commits, files and diff
/// (see [`crate::github::branch_changes`]), to review before opening it or deleting it.
async fn branch_changes(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<ProofQuery>,
) -> Result<Json<Value>, ApiError> {
    let (repo, _) = linked(&s, &name)?;
    crate::github::branch_changes(&repo, &q.branch)
        .await
        .map(|c| Json(json!(c)))
        .map_err(|e| bad_request(format!("{e:#}")))
}

/// Deletes a task branch of a linked repository, on GitHub and in the clone.
async fn delete_task_branch(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<ProofQuery>,
) -> Result<Json<Value>, ApiError> {
    let (repo, creds) = linked(&s, &name)?;
    creds
        .delete_branch(&repo, &q.branch)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    s.system(
        "info",
        format!("Deleted task branch {} of {}", q.branch, repo.slug),
    );
    Ok(Json(json!({ "deleted": q.branch })))
}

/// The proof a pull request from task branch `branch` would carry (see
/// [`crate::github::branch_proof`]), for the pull request form.
async fn branch_proof(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<ProofQuery>,
) -> Result<Json<Value>, ApiError> {
    let (repo, _) = linked(&s, &name)?;
    let profile = s.info.profile.reload().map_err(internal)?;
    Ok(Json(
        // The preview assumes the notes ref will reach the repository.
        match crate::github::branch_proof(&repo.path, &q.branch, &profile, true).await {
            Ok(Some(proof)) => json!({ "proof": proof }),
            Ok(None) => json!({
                "proof": null,
                "reason": "Its commit has no signed record (not made by a task of this version).",
            }),
            Err(e) => json!({ "proof": null, "reason": format!("{e:#}") }),
        },
    ))
}

async fn list_skills(State(s): State<AppState>) -> Json<Value> {
    let skills = s.info.profile.skills();
    Json(json!({ "skills": skills.list(), "agents": skills.agents() }))
}

async fn agent_def(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let agent = s.info.profile.skills().agent(&name).map_err(|e| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    Ok(Json(json!(agent)))
}

async fn skill_text(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let text = s.info.profile.skills().text(&name).map_err(|e| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    Ok(Json(json!({ "name": name, "text": text })))
}

async fn list_playbooks(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let texts: HashMap<&str, &str> = crate::playbooks::templates()
        .into_iter()
        .map(|(name, _, text)| (name, text))
        .collect();
    let mut list = Vec::new();
    for (name, description) in crate::playbooks::list() {
        let vars: Vec<Value> = crate::playbooks::variables(name)
            .map_err(internal)?
            .into_iter()
            .map(|(v, d)| json!({ "name": v, "default": d }))
            .collect();
        list.push(json!({
            "name": name,
            "description": description,
            "vars": vars,
            "outline": crate::playbooks::outline(name).map_err(internal)?,
            // Its plan with {{var}} where a value goes: the page draws its graph from it.
            "text": texts.get(name).copied().unwrap_or_default(),
        }));
    }
    let path = s.info.profile.playbooks_path();
    let saved = tokio::task::spawn_blocking(move || crate::playbooks::saved(&path))
        .await
        .map_err(internal)?
        .map_err(internal)?;
    for playbook in saved {
        let (name, text) = (&playbook.name, &playbook.text);
        let vars: Vec<Value> = crate::playbooks::variables_in(name, text)
            .into_iter()
            .map(|(v, d)| json!({ "name": v, "default": d }))
            .collect();
        // A playbook saved before a change to the plan format may no longer read: it is
        // still listed, to be replaced or removed.
        let outline = crate::playbooks::outline_of(name, text, &Default::default()).ok();
        list.push(json!({
            "name": playbook.name,
            "description": playbook.description,
            "vars": vars,
            "outline": outline,
            "text": playbook.text,
            "saved": true,
        }));
    }
    Ok(Json(json!({ "playbooks": list })))
}

#[derive(Deserialize)]
struct SavePlaybookBody {
    name: String,
    description: String,
    text: String,
    /// Replace the playbook already saved under the name.
    #[serde(default)]
    replace: bool,
}

/// Saves a plan as one of the profile's playbooks, offered with the built-in ones; a name
/// already saved is a conflict (409) unless `replace`.
async fn save_playbook(
    State(s): State<AppState>,
    Json(body): Json<SavePlaybookBody>,
) -> Result<Json<Value>, ApiError> {
    let path = s.info.profile.playbooks_path();
    let name = body.name.trim().to_owned();
    let playbook = crate::playbooks::Saved {
        name: name.clone(),
        description: body.description,
        text: body.text,
    };
    let replace = body.replace;
    let saving = move || crate::playbooks::save(&path, playbook, replace);
    let replaced = tokio::task::spawn_blocking(saving)
        .await
        .map_err(internal)?
        .map_err(|e| {
            let status = if e.is::<crate::playbooks::AlreadySaved>() {
                StatusCode::CONFLICT
            } else {
                StatusCode::BAD_REQUEST
            };
            (status, Json(json!({ "error": format!("{e:#}") })))
        })?;
    let verb = if replaced { "Replaced" } else { "Saved" };
    s.system("info", format!("{verb} the playbook {name}"));
    Ok(Json(json!({ "name": name, "replaced": replaced })))
}

/// Removes a playbook the profile saved; built-in ones stay.
async fn delete_playbook(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if crate::playbooks::list().iter().any(|(n, _)| *n == name) {
        let error = format!("'{name}' is a built-in playbook: it can't be removed");
        return Err(bad_request(error));
    }
    let path = s.info.profile.playbooks_path();
    let gone = name.clone();
    let removed = tokio::task::spawn_blocking(move || crate::playbooks::remove_saved(&path, &gone))
        .await
        .map_err(internal)?
        .map_err(internal)?;
    if !removed {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("there is no saved playbook '{name}'") })),
        ));
    }
    s.system("info", format!("Removed the playbook {name}"));
    Ok(Json(json!({ "removed": name })))
}

#[derive(Deserialize)]
struct PlaybookBody {
    #[serde(default)]
    vars: std::collections::BTreeMap<String, String>,
}

/// Fills in a playbook. The implement-speckit playbook also saves the spec it imports
/// as knowledge; a folder with several specs lists them (`candidates`) to pick from, and a
/// document's link is read through Work IQ.
async fn render_playbook(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<PlaybookBody>,
) -> Result<Json<Value>, ApiError> {
    let vars: std::collections::BTreeMap<String, String> = body
        .vars
        .into_iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .collect();
    if !crate::playbooks::list().iter().any(|(n, _)| *n == name) {
        let path = s.info.profile.playbooks_path();
        let text = tokio::task::spawn_blocking(move || {
            let Some(saved) = crate::playbooks::find_saved(&path, &name)? else {
                anyhow::bail!("there is no playbook '{name}'");
            };
            crate::playbooks::render_text(&saved.name, &saved.text, &vars)
        })
        .await
        .map_err(internal)?
        .map_err(|e| bad_request(format!("{e:#}")))?;
        return Ok(Json(json!({ "text": text, "notes": [], "knowledge": [] })));
    }
    let kb = s.info.profile.knowledge();
    let done = if crate::playbooks::reads_document(&name, &vars) {
        render_document(&s, &vars, &kb).await
    } else {
        // An imported spec's files are read (and a project searched for one): that blocks.
        tokio::task::spawn_blocking(move || {
            let rendered = crate::playbooks::render_full(&name, &vars)?;
            let saved = rendered.save_knowledge(&kb)?;
            anyhow::Ok((rendered, saved))
        })
        .await
        .map_err(internal)?
    };
    let (rendered, saved) = done.map_err(|e| {
        let mut body = json!({ "error": format!("{e:#}") });
        if let Some(several) = e.downcast_ref::<crate::spec_import::SeveralSpecs>() {
            body["candidates"] = json!(several.0);
        }
        (StatusCode::BAD_REQUEST, Json(body))
    })?;
    if !saved.is_empty() {
        // The knowledge list is part of the ops view.
        s.send(json!({ "type": "ops" }));
    }
    Ok(Json(
        json!({ "text": rendered.text, "notes": rendered.notes, "knowledge": saved }),
    ))
}

/// The implement-speckit playbook filled in from a spec document on SharePoint or OneDrive,
/// read through Work IQ with the profile's sign-in, and its spec saved as knowledge. A link
/// that isn't one is refused before anything else.
async fn render_document(
    s: &AppState,
    vars: &std::collections::BTreeMap<String, String>,
    kb: &crate::knowledge::KnowledgeBase,
) -> anyhow::Result<(crate::playbooks::Rendered, Vec<String>)> {
    let link = vars.get("spec").map(String::as_str).unwrap_or_default();
    crate::workiq::document::share_path(link)?;
    let work: Arc<dyn crate::workiq::context::WorkContext> = match &s.work {
        Some(work) => work.clone(),
        None => Arc::new(crate::workiq::context::ClientWork::for_profile(
            &s.profile_now(),
        )?),
    };
    let rendered = crate::playbooks::render_document(vars, work.as_ref()).await?;
    let saved = rendered.save_knowledge(kb)?;
    Ok((rendered, saved))
}

#[derive(Deserialize)]
struct ImportWorkiq {
    topic: String,
    query: String,
    /// Sources as a step's `workiq=` takes them; none: all.
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    replace: bool,
    /// Characters of result text to keep (none: the default, 16,000).
    #[serde(default)]
    max_chars: Option<usize>,
    /// Results to keep, the most relevant ones (none: all).
    #[serde(default)]
    max_results: Option<usize>,
}

/// Imports what Work IQ cites for a query as a marked topic (`kb import workiq`).
async fn import_workiq(
    State(s): State<AppState>,
    Json(body): Json<ImportWorkiq>,
) -> Result<Json<Value>, ApiError> {
    let from = body
        .from
        .as_deref()
        .map(str::trim)
        .filter(|f| !f.is_empty());
    let keep = crate::workiq::import::Keep {
        chars: body
            .max_chars
            .unwrap_or(crate::workiq::content::DEFAULT_CAP),
        results: body.max_results,
    };
    keep.check().map_err(|e| bad_request(format!("{e:#}")))?;
    let work: Arc<dyn crate::workiq::context::WorkContext> = match &s.work {
        Some(work) => work.clone(),
        None => Arc::new(
            crate::workiq::context::ClientWork::for_profile(&s.profile_now())
                .map_err(|e| bad_request(format!("{e:#}")))?,
        ),
    };
    let done = crate::workiq::import::import_knowledge_keeping(
        work.as_ref(),
        &s.info.profile.knowledge(),
        body.topic.trim(),
        &body.query,
        from,
        body.replace,
        keep,
    )
    .await
    .map_err(|e| bad_request(format!("{e:#}")))?;
    // The knowledge list is part of the ops view.
    s.send(json!({ "type": "ops" }));
    let mut result = json!({
        "topic": done.topic,
        "kept": done.kept,
        "withheld": done.withheld,
        "labels": done.labels,
    });
    if let Some(note) = done.fallback_note {
        result["fallback_note"] = json!(note);
    }
    if let Some(cut) = done.cut {
        result["cut"] = json!(cut);
    }
    if done.not_asked > 0 {
        result["not_asked"] = json!(done.not_asked);
    }
    Ok(Json(result))
}

/// A knowledge base topic: its text, its size in characters, and the stand-in topics that
/// answer from it (see [`add_standin_users`]); plan-lessons also gets its lessons.
async fn kb_topic(
    State(s): State<AppState>,
    Path(topic): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let text = s.info.profile.knowledge().read(&topic).map_err(|e| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    let mut result = retro::topic_json(&topic, &text);
    result["chars"] = json!(text.chars().count());
    add_standin_users(&mut result, &s.info.profile, &topic);
    Ok(Json(result))
}

/// Deletes the knowledge base topic `topic`, as `proofkin kb remove` does, and answers the
/// stand-in topics that answered from it (see [`add_standin_users`]).
async fn delete_topic(
    State(s): State<AppState>,
    Path(topic): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let removed = s
        .info
        .profile
        .knowledge()
        .remove(&topic)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    if !removed {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("There is no topic '{topic}' any more.") })),
        ));
    }
    // The knowledge list is part of the ops view.
    s.send(json!({ "type": "ops" }));
    let mut result = json!({ "removed": topic });
    add_standin_users(&mut result, &s.info.profile, &topic);
    Ok(Json(result))
}

/// Adds to `answer` the stand-in topics that answer from the knowledge base topic `topic`
/// (`standin`: each one's `name`, and `takes_messages`, whether it only takes messages
/// without the topic, until it is changed), or why the stand-in's settings couldn't be read
/// (`standin_error`).
fn add_standin_users(answer: &mut Value, profile: &Profile, topic: &str) {
    let kb = profile.knowledge();
    match crate::standin::StandIn::load(&profile.standin_path()) {
        Ok(standin) => {
            let users: Vec<Value> = standin
                .topics_answering_from(topic, &kb)
                .into_iter()
                .map(|(used, takes_messages)| {
                    json!({ "name": used.name, "takes_messages": takes_messages })
                })
                .collect();
            answer["standin"] = json!(users);
        }
        Err(e) => {
            answer["standin"] = json!([]);
            answer["standin_error"] = json!(format!("{e:#}"));
        }
    }
}

#[derive(Deserialize)]
struct AuditQuery {
    limit: Option<usize>,
}

#[derive(Serialize)]
struct ResumingRun {
    id: String,
    resumes: String,
    plan: u64,
    step_outcomes: BTreeMap<String, String>,
}

/// Saved evidence runs, newest first, and the runs resuming them now.
async fn list_runs(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = &s.info.profile;
    let saved = || {
        RunRecord::list(&profile.runs_dir()).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("{e:#}") })),
            )
        })
    };
    // If a checkpoint disappears during the read, its saved run follows.
    let mut resuming: Vec<_> = std::fs::read_dir(profile.runs_in_progress_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "json") {
                return None;
            }
            let kept: PlanProgress = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
            let earlier = kept.resumes?;
            let plan = Plan::parse(&kept.text).ok()?;
            let step_outcomes: BTreeMap<_, _> = plan
                .steps
                .iter()
                .filter_map(|s| {
                    let state = kept.finished.get(&s.id)?;
                    let outcome = crate::runs::step_outcome(state, s.pr)?;
                    Some((s.id.clone(), outcome))
                })
                .collect();
            Some(ResumingRun {
                id: kept.run_id,
                resumes: earlier.run,
                plan: kept.plan,
                step_outcomes,
            })
        })
        .collect();
    let runs = saved()?;
    resuming.retain(|active| !runs.iter().any(|r| r.id == active.id));
    // With the links and the pending automatic resumes `GET /api/state` has, so the page
    // keeps them as runs change.
    let (links, auto_resumes) = s.run_lists(&s.profile_now());
    Ok(Json(json!({
        "runs": runs,
        "resuming": resuming,
        "run_links": links,
        "auto_resumes": auto_resumes,
    })))
}

/// Each run, saved or still going, that resumes another or is resumed (see
/// [`crate::runs::RunLinks`]).
fn run_links(profile: &Profile) -> Vec<crate::runs::RunLinks> {
    // If a checkpoint disappears during the read, its saved run follows.
    let going: Vec<_> = std::fs::read_dir(profile.runs_in_progress_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "json") {
                return None;
            }
            let kept: PlanProgress = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
            let resumes = kept.resumes;
            Some(crate::runs::RunResume {
                id: kept.run_id,
                automatic_try: resumes
                    .as_ref()
                    .and_then(|r| r.automatic.as_ref())
                    .map(|a| a.try_number),
                resumes: resumes.map(|resuming| resuming.run),
            })
        })
        .collect();
    let saved = RunRecord::saved_resumes(&profile.runs_dir());
    crate::runs::RunLinks::of(saved.into_iter().chain(going))
}

/// One run: its summary, the Markdown report and a fresh signature check.
async fn get_run(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    run_details(&s, &id).map(Json).map_err(|e| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })
}

/// Saved run `id`'s run.json as it is, to download: anyone can re-check its
/// signatures with `proofkin runs verify --file`.
async fn run_file(State(s): State<AppState>, Path(id): Path<String>) -> Result<Response, ApiError> {
    let missing = || {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("there is no run {id}") })),
        )
    };
    crate::profile::validate_name(&id).map_err(|_| missing())?;
    let path = s.info.profile.runs_dir().join(&id).join("run.json");
    let bytes = tokio::fs::read(&path).await.map_err(|_| missing())?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{id}.json\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        ],
        bytes,
    )
        .into_response())
}

/// Saved run `id`: its summary, verdict, Markdown report, re-checked signatures, the steps
/// with something to preview and where the steps' Microsoft 365 work context came from.
fn run_details(s: &Shared, id: &str) -> Result<Value> {
    let dir = s.info.profile.runs_dir();
    let run = RunRecord::load(&dir, id)?;
    let (run, checks) = run.reverified(Some(&dir.join(&run.id)));
    let checks: Vec<Value> = checks
        .into_iter()
        .map(|(step, r)| match r {
            Ok(text) => json!({ "step": step, "ok": true, "text": text }),
            Err(e) => json!({ "step": step, "ok": false, "text": format!("{e:#}") }),
        })
        .collect();
    // Steps whose patch created something to preview (POST /api/previews opens it).
    let patches: Vec<(&str, String)> = run
        .steps
        .iter()
        .filter_map(|s| {
            let step = s.step.id.as_str();
            let patch =
                std::fs::read_to_string(dir.join(&run.id).join(format!("{step}.patch"))).ok()?;
            Some((step, patch))
        })
        .collect();
    let previews: Vec<Value> = patches
        .iter()
        .filter_map(|(step, patch)| {
            let label = crate::preview::label(&crate::preview::sources_from_patch(patch))?;
            Some(json!({ "step": step, "label": label }))
        })
        .collect();
    // How many documents its steps created (POST /api/documents shows them).
    let documents = crate::docs::from_patches(patches.iter().map(|(_, p)| p.as_str())).len();
    let mut summary = run.summary();
    // Only the list sees the runs that resume this one.
    summary.resumed_by = RunRecord::list(&dir)
        .unwrap_or_default()
        .into_iter()
        .find(|r| r.id == run.id)
        .map(|r| r.resumed_by)
        .unwrap_or_default();
    Ok(json!({
        "summary": summary,
        "verdict": run.verdict_line(),
        "report": run.render_markdown(),
        "graph": run.graph(),
        "signatures": checks,
        "previews": previews,
        "documents": documents,
        "tracked": run.tracked,
        "pull_requests": run_pulls_json(s, &run),
        "workiq": run_workiq_json(&run),
        "resume": run_resume_json(s, id),
        // End-to-end test reports: GET /api/runs/{id}/e2e shows them.
        "e2e": run.e2e_reports().count(),
        // Performance reports: GET /api/runs/{id}/perf shows them.
        "perf": run.perf_reports().count(),
    }))
}

/// What resuming run `id` would reuse and run, where each failed step's work could be sent
/// back to and the other peers and folders it could run on that the plan check accepts (see
/// [`crate::resume::Resumed::preview`]), or why it can't be resumed.
fn run_resume_json(s: &Shared, id: &str) -> Value {
    let profile = &s.info.profile;
    if let Some(why) = crate::resume::still_going(&profile.runs_in_progress_dir(), id) {
        return json!({ "refused": why });
    }
    match crate::resume::prepare_profile(
        profile,
        id,
        &s.agent.id().to_string(),
        &crate::resume::Ask::default(),
    ) {
        Ok(resumed) => {
            let peers = s.agent.peers();
            let squads = s.squads.lock().unwrap().clone();
            let profile = s.profile_now();
            let (kb, skills) = (profile.knowledge(), profile.skills());
            let recipients = crate::plan::Recipients::of(&s.agent, &profile);
            resumed.preview(&peers, &squads, |plan| {
                crate::plan::preflight(plan, &peers, &squads, &kb, &skills, &recipients)
            })
        }
        Err(e) => json!({ "refused": format!("{e:#}") }),
    }
}

/// What Work IQ found for each step that used it (its `workiq=` search, or a `@workiq` step's
/// answer), in step order: its sources, their labels and how many results were kept and
/// withheld (see [`crate::plan::WorkRecord`]). Never the context itself (`text`): the page
/// learns where a step's work context came from, not what it said.
fn run_workiq_json(run: &RunRecord) -> Vec<Value> {
    run.steps
        .iter()
        .filter_map(|s| {
            let work = run.workiq.get(&s.step.id)?;
            let mut entry = json!({
                "step": s.step.id,
                "sources": work.sources,
                "labels": work.labels,
                "kept": work.kept,
                "withheld": work.withheld,
            });
            if let Some(note) = work.fallback_note() {
                entry["fallback_note"] = json!(note);
            }
            Some(entry)
        })
        .collect()
}

/// The work of `run` a pull request can be opened from (see [`crate::plan::run_work`]),
/// each with why it can't be now (its peer is offline, or its folder doesn't take pull
/// requests from you) and whether the folder's owner approves each one first.
fn run_pulls_json(s: &Shared, run: &RunRecord) -> Vec<Value> {
    let peers = s.agent.peers();
    crate::plan::run_work(run)
        .into_iter()
        .map(|w| {
            let peer = peers.iter().find(|p| p.name == w.peer);
            let why = match peer {
                None => Some(format!("{} isn't connected", w.peer)),
                Some(p) => crate::plan::pull_request_refusal(p, &w.folder),
            };
            let approval = peer
                .and_then(|p| p.shares.iter().find(|f| f.name == w.folder))
                .is_some_and(|f| f.pull_request_approval);
            json!({
                "step": w.step,
                "peer": w.peer,
                "folder": w.folder,
                "branch": w.branch,
                "commit": w.commit.chars().take(12).collect::<String>(),
                "title": w.title,
                "why": why,
                "approval": approval,
            })
        })
        .collect()
}

#[derive(Deserialize)]
struct RunPullBody {
    /// The step whose work it opens (see [`crate::plan::run_work`]).
    step: String,
    /// Its title (default: that of the work).
    #[serde(default)]
    title: Option<String>,
    /// Who is asked to review it, as `reviewers=` names them (default: those who signed
    /// off on the work).
    #[serde(default)]
    reviewers: Option<String>,
}

/// Asks the agent that holds the clone to open a pull request with the work of a step of
/// finished run `id` (see [`crate::plan::run_pull_request`]): it shows up as a task,
/// followed until the pull request is merged or closed.
async fn open_run_pull_request(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<RunPullBody>,
) -> Result<Json<Value>, ApiError> {
    let missing = || {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("there is no run {id}") })),
        )
    };
    crate::profile::validate_name(&id).map_err(|_| missing())?;
    let dir = s.info.profile.runs_dir();
    let run = RunRecord::load(&dir, &id).map_err(|_| missing())?;
    // Only work whose records still check out, as the run's card lists it.
    let (run, _) = run.reverified(Some(&dir.join(&run.id)));
    let reviewers = body
        .reviewers
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(crate::plan::parse_reviewers)
        .transpose()
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let recipients = crate::plan::Recipients::of(&s.agent, &s.info.profile);
    let (work, ask) = crate::plan::run_pull_request(
        &run,
        &body.step,
        body.title.as_deref(),
        reviewers.as_deref(),
        &s.agent.id(),
        &recipients,
    )
    .map_err(|e| bad_request(format!("{e:#}")))?;
    let peer = s
        .agent
        .peers()
        .into_iter()
        .find(|p| p.name == work.peer)
        .ok_or_else(|| {
            bad_request(format!(
                "{} isn't connected: its agent holds the clone of '{}' with the work",
                work.peer, work.folder
            ))
        })?;
    if let Some(why) = crate::plan::pull_request_refusal(&peer, &work.folder) {
        return Err(bad_request(why));
    }
    let approval = peer
        .shares
        .iter()
        .any(|f| f.name == work.folder && f.pull_request_approval);
    let prompt = format!("Open a pull request from {}: {}", ask.branch, ask.title);
    let mut task = LlmTask::new(Provider::Copilot, prompt.clone()).in_share(work.folder.clone());
    task.title = Some(ask.title.clone());
    let reviewers = ask.reviewers.clone();
    task.pull_request = Some(Box::new(ask));
    let task_id = s.next_task_id.fetch_add(1, Ordering::Relaxed);
    let view = TaskView {
        id: task_id,
        provider: Provider::Copilot,
        model: None,
        usage: None,
        prompt,
        target: peer.name.clone(),
        status: "running",
        output: None,
        started_ms: now_ms(),
        finished_ms: None,
        plan: None,
        step: None,
        after: Vec::new(),
        approval: false,
        owner_approval: false,
        team_step: false,
        availability: None,
        pull_request: true,
        pull: None,
        workiq: false,
        workiq_ask: None,
        evidence: None,
        preview: None,
        preview_label: None,
        via: None,
        run: None,
        progress: None,
        waiting_since_ms: None,
        last_round: None,
        redo: None,
        approval_wait: None,
        team: None,
        for_peer: None,
        issue: None,
        plan_issue: None,
        squad: None,
        note: None,
        resumes: None,
        shape: StepShape::default(),
        paused: StepPauses::default(),
    };
    s.add_task(&view);
    s.system(
        "info",
        format!(
            "Asked {} to open a pull request with the work of step {} of run {}{}",
            peer.name,
            work.step,
            run.id,
            if approval {
                ", once its owner approves it"
            } else {
                ""
            }
        ),
    );
    let origin = crate::protocol::Origin {
        run: Some(run.id.clone()),
        plan: run.plan,
        step: None,
        task: Some(task_id),
    };
    let shared = s.clone();
    let handle = tokio::spawn(async move {
        let started = crate::runs::unix_now();
        let delivered = deliver_with(&shared, task_id, peer.id, &task, origin).await;
        let settled = settle(&shared, &peer.name, &task, delivered, started);
        finish_task(&shared, task_id, settled);
    });
    {
        let mut running = s.running.lock().unwrap();
        if !handle.is_finished() {
            running.insert(task_id, TaskControl::Standalone(handle.abort_handle()));
        }
    }
    Ok(Json(
        json!({ "task": view, "reviewers": reviewers, "approval": approval }),
    ))
}

async fn approval_changes(
    State(shared): State<AppState>,
    Path(id): Path<u64>,
) -> Result<Json<crate::signoff_changes::Changes>, ApiError> {
    use crate::signoff_changes::{Changes, step_changes};

    let steps = shared.agent.approval_steps(id).ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("there is no open plan sign-off {id} of your own") })),
        )
    })?;
    Ok(Json(Changes {
        steps: steps
            .iter()
            .filter_map(|(id, state)| step_changes(id, state))
            .collect(),
    }))
}

fn approvals_json(s: &Shared) -> Value {
    json!(s.agent.approvals())
}

#[derive(Deserialize)]
struct ApprovalBody {
    approved: bool,
    #[serde(default)]
    note: String,
    /// Not approved yet: the work is done again with the note, then you are asked again
    /// (only for a request that offers it).
    #[serde(default)]
    changes: bool,
}

async fn answer_approval(
    State(s): State<AppState>,
    Path(id): Path<u64>,
    Json(body): Json<ApprovalBody>,
) -> Result<Json<Value>, ApiError> {
    use crate::agent::Answer;
    let answer = match (body.approved, body.changes) {
        (true, _) => Answer::Approve,
        (false, true) => Answer::Changes,
        (false, false) => Answer::Reject,
    };
    if answer != Answer::Approve
        && body.note.trim().is_empty()
        && !(answer == Answer::Reject && s.agent.is_pull_approval(id))
    {
        return Err(bad_request(if answer == Answer::Changes {
            "say what to change"
        } else {
            "say why you reject it"
        }));
    }
    s.agent
        .answer(id, answer, &body.note)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    s.system(
        "info",
        match answer {
            Answer::Approve => format!("You approved request #{id}"),
            Answer::Reject => format!("You rejected request #{id}"),
            Answer::Changes => format!(
                "You asked for changes on request #{id}: the work is done again, then you are asked again"
            ),
        },
    );
    Ok(Json(json!({ "answered": id })))
}

/// The audit log of tasks peers ran on this agent, newest first.
async fn audit(
    State(s): State<AppState>,
    Query(q): Query<AuditQuery>,
) -> Result<Json<Value>, ApiError> {
    let path = s.info.profile.audit_path();
    if !s.info.serving && !path.is_file() {
        return Ok(Json(json!({ "enabled": false, "entries": [] })));
    }
    let mut entries =
        AuditLog::read_records(&path, q.limit.unwrap_or(100).min(1000)).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("reading the audit log: {e}") })),
            )
        })?;
    entries.reverse();
    // Who changed this agent's limits reads as the CLI's `proofkin audit` says it.
    let entries: Vec<Value> = entries
        .into_iter()
        .map(|record| {
            let text = match &record {
                crate::audit::AuditRecord::Limits(limits) => {
                    Some(("limits_text", limits.describe()))
                }
                crate::audit::AuditRecord::PeerReview(review) => {
                    Some(("peer_review_text", review.describe()))
                }
                crate::audit::AuditRecord::PeerApproval(approval) => {
                    Some(("peer_approval_text", approval.describe()))
                }
                crate::audit::AuditRecord::PeerAccount(account) => {
                    Some(("peer_account_text", account.describe()))
                }
                _ => None,
            };
            let mut value = serde_json::to_value(&record).unwrap_or(Value::Null);
            if let (Some((key, text)), Some(object)) = (text, value.as_object_mut()) {
                object.insert(key.into(), text.into());
            }
            value
        })
        .collect();
    Ok(Json(json!({ "enabled": true, "entries": entries })))
}

#[derive(Deserialize)]
struct AllowBody {
    ticket: String,
    name: Option<String>,
    #[serde(default)]
    delegate: bool,
    /// Absent: the default for whose peer it is (see [`DefaultGrant`]), as for `access`.
    tasks_per_hour: Option<u32>,
    access: Option<Access>,
    /// Whether it is another person's peer; absent keeps what the entry this replaces had.
    other_person: Option<bool>,
    /// Whether another person's peer gets this machine's readings (#1214); absent keeps what
    /// the entry this replaces had.
    machine_readings: Option<bool>,
    /// The owner's explicit choice that another person's peer may run shell commands here,
    /// which its full access needs.
    #[serde(default)]
    allow_shell: bool,
    /// Folders the peer's tasks may use (default: the `data` share).
    shares: Option<Vec<String>>,
    /// The peer's Microsoft 365 grant; absent keeps the one of the entry this replaces,
    /// null gives none.
    #[serde(default, deserialize_with = "nullable")]
    m365: Option<Option<M365Body>>,
    /// The peer's GitHub account; absent keeps the one set, empty forgets it.
    github: Option<String>,
    /// Whether this is one of the owner's own peers; absent keeps the saved mark.
    own: Option<bool>,
    /// The owner confirmed what another person's peer gets as them (see [`ConfirmAsYou`]).
    #[serde(default)]
    confirm: bool,
}

/// A peer's Microsoft 365 grant as the allowlist dialog sends it: the sensitivity labels it
/// may receive (as `--m365` gives them, but never `off`) and `--m365-tools`.
#[derive(Deserialize)]
struct M365Body {
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    tools: bool,
}

/// Reads a field that may be left out (`None`, with `#[serde(default)]`), `null`
/// (`Some(None)`) or given (`Some(Some(_))`).
fn nullable<'de, T, D>(de: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Option::<T>::deserialize(de).map(Some)
}

/// The grant `m365` gives (null: none) by the CLI's rules, through
/// [`M365Grant::from_labels`]: label names only, at least one, never `unknown` or `off` (null
/// is how a peer gets no grant), each once whatever its case. What it refuses it says in the
/// dialog's words, without the CLI's flags.
fn m365_grant(given: Option<M365Body>) -> Result<Option<M365Grant>, ApiError> {
    let Some(body) = given else {
        return Ok(None);
    };
    // A label with commas in it is several, as `--m365` and the dialog's field read them.
    let labels = body.labels.iter().flat_map(|label| label.split(','));
    M365Grant::from_labels(labels, body.tools)
        .map(Some)
        .map_err(bad_request)
}

fn github_account(given: &str) -> Result<Option<String>, ApiError> {
    let login = given.trim().trim_start_matches('@');
    if login.is_empty() {
        Ok(None)
    } else if crate::github::login_ok(login) {
        Ok(Some(login.to_owned()))
    } else {
        Err(bad_request(format!("{login:?} isn't a GitHub login")))
    }
}

#[derive(Debug)]
struct PeerNotAllowed;

impl std::fmt::Display for PeerNotAllowed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("not on the allowlist")
    }
}

impl std::error::Error for PeerNotAllowed {}

/// A change that would let other people's peers act with the owner's accounts, waiting for
/// the owner to confirm it: what each would get, one sentence each. Answered with 409 and
/// the sentences as `confirm`, until the request comes again with `confirm: true`.
#[derive(Debug)]
pub(crate) struct ConfirmAsYou(pub(crate) Vec<String>);

impl std::fmt::Display for ConfirmAsYou {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "Confirm what other people's peers get as you: {}",
            self.0.join("; ")
        )
    }
}

impl std::error::Error for ConfirmAsYou {}

impl ConfirmAsYou {
    pub(crate) fn answer(&self) -> ApiError {
        (
            StatusCode::CONFLICT,
            Json(json!({ "error": self.to_string(), "confirm": self.0 })),
        )
    }
}

/// Full access for another person's peer without the choice that allows shell commands.
#[derive(Debug)]
struct ShellConsentNeeded;

impl std::fmt::Display for ShellConsentNeeded {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(SHELL_CONSENT)
    }
}

impl std::error::Error for ShellConsentNeeded {}

fn trust_edit_error(error: anyhow::Error) -> ApiError {
    if let Some(confirm) = error.downcast_ref::<ConfirmAsYou>() {
        return confirm.answer();
    }
    if error.is::<PeerNotAllowed>() {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": error.to_string() })),
        )
    } else if error.is::<ShellConsentNeeded>() {
        bad_request(error)
    } else {
        internal(format!("{error:#}"))
    }
}

async fn allow_peer(
    State(s): State<AppState>,
    Json(body): Json<AllowBody>,
) -> Result<Json<Value>, ApiError> {
    let ticket = Ticket::parse(&body.ticket).map_err(bad_request)?;
    let name = body
        .name
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
        .or_else(|| Some(ticket.name.clone()).filter(|n| !n.is_empty()))
        .ok_or_else(|| bad_request("a bare endpoint id has no name; enter a name"))?;
    validate_name(&name)
        .map_err(|_| bad_request("name may only use letters, digits, '-', '_' and '.'"))?;
    if ticket.addr.id == s.agent.id() {
        return Err(bad_request("that is this agent's own ticket"));
    }
    let shares = granted_shares(&s, body.delegate, body.shares)?;
    let other_person = other_person_of_change(body.own, body.other_person)?;
    let repo_notes = check_repo_grant(
        &s,
        &ticket.addr.id,
        Some(name.as_str()),
        other_person,
        body.own,
        body.delegate,
        &shares,
    )
    .await?;
    let m365 = body.m365.map(m365_grant).transpose()?;
    let github = body.github.as_deref().map(github_account).transpose()?;
    let owners = crate::trust::Own::of(&s.profile_now());
    let confirmed = body.confirm;
    let (peer, other, readings) = s
        .edit_trust(
            |trust| {
                let other =
                    other_person.unwrap_or_else(|| trust.other_person_of(&ticket.addr.id, &name));
                let readings = other
                    && body
                        .machine_readings
                        .unwrap_or_else(|| trust.machine_readings_of(&ticket.addr.id, &name));
                // Another person's peer gets least privilege unless chosen otherwise.
                let defaults = DefaultGrant::for_peer(other);
                let access = body.access.unwrap_or(defaults.access);
                if body.delegate && needs_shell_consent(access, other) && !body.allow_shell {
                    return Err(ShellConsentNeeded.into());
                }
                let peer = TrustedPeer {
                    name: name.clone(),
                    id: ticket.addr.id,
                    addrs: ticket.addr.addrs,
                    can_delegate: body.delegate,
                    can_upgrade: trust.get(&ticket.addr.id).is_some_and(|p| p.can_upgrade),
                    can_control: trust.get(&ticket.addr.id).is_some_and(|p| p.can_control),
                    paused: false,
                    tasks_per_hour: body.tasks_per_hour.unwrap_or(defaults.tasks_per_hour),
                    access: if body.delegate {
                        access
                    } else {
                        Access::ReadOnly
                    },
                    shares,
                    m365: m365.unwrap_or_else(|| trust.m365_of(&ticket.addr.id, &name)),
                    own: body
                        .own
                        .unwrap_or_else(|| trust.own_of(&ticket.addr.id, &name)),
                    github: github.unwrap_or_else(|| trust.github_of(&ticket.addr.id, &name)),
                    agents: trust.agents_of(&ticket.addr.id, &name),
                };
                let before = trust
                    .replaced(&ticket.addr.id, &name)
                    .map(|b| (b, trust.owns(&owners, &b.id)));
                let owned = trust.owns_entry(&owners, &peer, other);
                if let Some(sentence) = peer.m365_as_you(owned, before)
                    && !confirmed
                {
                    return Err(ConfirmAsYou(vec![sentence]).into());
                }
                trust.allow(peer.clone());
                trust.set_other_person(peer.id, other);
                trust.set_machine_readings(peer.id, readings);
                Ok((peer, other, readings))
            },
            |agent, (peer, other, readings)| {
                agent.allow(peer.clone());
                agent.set_other_person(peer.id, *other);
                agent.set_machine_readings(peer.id, *readings);
            },
        )
        .map_err(trust_edit_error)?;
    let mut words = grant_words(&peer);
    if other {
        words.insert(0, "another person's peer".to_owned());
        if readings {
            words.insert(1, "gets this machine's readings".to_owned());
        }
    }
    words.extend(repo_notes);
    s.system(
        "info",
        if words.is_empty() {
            format!("Allowlisted {name}")
        } else {
            format!("Allowlisted {name} ({})", words.join("; "))
        },
    );
    s.broadcast_peers();
    Ok(Json(json!({ "name": name })))
}

async fn ignore_peer(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id = id
        .parse::<iroh::EndpointId>()
        .map_err(|_| bad_request("give the peer's full endpoint id"))?;
    if id == s.agent.id() {
        return Err(bad_request("that is this agent's own endpoint id"));
    }
    s.edit_trust(
        |trust| {
            trust.ignore(id);
            Ok(id)
        },
        |agent, id| agent.ignore_peer(*id),
    )
    .map_err(trust_edit_error)?;
    s.broadcast_peers();
    Ok(Json(json!({ "ignored": true })))
}

/// The folders a peer's grant names (default: the `data` share), each one this agent
/// shares if the peer may delegate tasks (they only matter then).
fn granted_shares(
    s: &AppState,
    delegate: bool,
    shares: Option<Vec<String>>,
) -> Result<Vec<String>, ApiError> {
    let shares = shares.unwrap_or_else(|| vec![crate::shares::DATA_SHARE.to_owned()]);
    let known = s.agent.shares();
    if delegate && let Some(missing) = shares.iter().find(|n| known.get(n).is_none()) {
        return Err(bad_request(format!(
            "this agent shares no folder named '{missing}'"
        )));
    }
    Ok(shares)
}

/// Whether a change makes the peer another person's: marking it as the owner's own says it
/// isn't. A change that says both is refused.
fn other_person_of_change(
    own: Option<bool>,
    other_person: Option<bool>,
) -> Result<Option<bool>, ApiError> {
    match (own, other_person) {
        (Some(true), Some(true)) => Err(bad_request(
            "a peer can't be both one of your own and another person's: untick one",
        )),
        (Some(true), _) => Ok(Some(false)),
        (_, other) => Ok(other),
    }
}

/// Before peer `peer` (named `name`, or as the allowlist names it) may delegate tasks in
/// `folders`: when this agent checks other people's peers' GitHub access (see
/// [`crate::repo_access`]), that the GitHub account it proved may read each linked
/// repository they hold. `other_person` is whether the change marks it as another person's
/// peer (absent: as marked now), which is checked whoever it is, and `own` whether it marks
/// it as the owner's own (absent: as marked now), which isn't checked. Ok: notes on the
/// folders it gets read-only; Err: why it can't have one.
async fn check_repo_grant(
    s: &AppState,
    peer: &iroh::EndpointId,
    name: Option<&str>,
    other_person: Option<bool>,
    own: Option<bool>,
    delegate: bool,
    folders: &[String],
) -> Result<Vec<String>, ApiError> {
    let Some(access) = s.agent.repo_access().filter(|_| delegate) else {
        return Ok(Vec::new());
    };
    if own == Some(true) {
        return Ok(Vec::new());
    }
    let profile = s.info.profile.reload().map_err(internal)?;
    let mut trust = profile.trust().map_err(internal)?;
    if own == Some(false) {
        trust.set_own(peer, false);
    }
    let known = trust.get(peer);
    let Some(name) = name
        .map(str::to_owned)
        .or_else(|| known.map(|p| p.name.clone()))
    else {
        return Ok(Vec::new());
    };
    let before = known
        .filter(|p| p.can_delegate)
        .map(|p| p.shares.clone())
        .unwrap_or_default();
    let other = other_person.unwrap_or_else(|| trust.other_person_of(peer, &name));
    trust.set_other_person(*peer, other);
    let repos = crate::github::RepoStore::load(&profile.repos_path()).map_err(internal)?;
    let shares = s.agent.shares();
    access
        .check_grant(&trust, peer, &name, &before, folders, &shares, &repos.repos)
        .await
        .map_err(bad_request)
}

/// What a peer's grant lets it do, for the activity feed: "may delegate tasks, full access,
/// folders: data, repo" if it may delegate, and "Microsoft 365: General, Public (and its
/// tasks may use Work IQ)" if it may receive Microsoft 365 content.
fn grant_words(peer: &TrustedPeer) -> Vec<String> {
    let mut words = Vec::new();
    if peer.own {
        words.push("one of your own peers".to_owned());
    }
    if peer.can_delegate {
        words.push(format!(
            "may delegate tasks, {} access, folders: {}",
            peer.access,
            peer.shares.join(", ")
        ));
    }
    if let Some(grant) = &peer.m365 {
        words.push(format!(
            "Microsoft 365: {}{}",
            grant.labels.join(", "),
            if grant.tools {
                " (and its tasks may use Work IQ)"
            } else {
                ""
            }
        ));
    }
    if peer.can_upgrade {
        words.push("may upgrade this agent".to_owned());
    }
    if peer.can_control {
        words.push("may set this agent's availability".to_owned());
    }
    words
}

/// What an allowlisted peer may do, as the allowlist's Change… sets it.
#[derive(Deserialize)]
struct PeerGrantBody {
    #[serde(default)]
    delegate: bool,
    tasks_per_hour: Option<u32>,
    #[serde(default)]
    access: Access,
    shares: Option<Vec<String>>,
    /// Omitted settings keep their saved values.
    can_upgrade: Option<bool>,
    can_control: Option<bool>,
    /// What its control grant covers; absent keeps what is set.
    control_scope: Option<crate::protocol::ControlScope>,
    /// The peer's Microsoft 365 grant; absent keeps the one set, null removes it.
    #[serde(default, deserialize_with = "nullable")]
    m365: Option<Option<M365Body>>,
    /// The peer's GitHub account; absent keeps the one set, empty forgets it.
    github: Option<String>,
    /// Whether this is one of the owner's own peers; absent keeps the saved mark.
    own: Option<bool>,
    /// The owner confirmed what another person's peer gets as them (see [`ConfirmAsYou`]).
    #[serde(default)]
    confirm: bool,
    /// Whether it is another person's peer; absent keeps what is set.
    other_person: Option<bool>,
    /// Whether another person's peer gets this machine's readings (#1214); absent keeps what
    /// is set.
    machine_readings: Option<bool>,
    /// The owner's explicit choice that another person's peer may run shell commands here.
    #[serde(default)]
    allow_shell: bool,
}

/// Changes what an allowlisted peer may do (with its Microsoft 365 grant and GitHub
/// account, unless the change leaves them out), keeping its name and addresses: a
/// connected peer stays connected and learns its folders at once.
async fn change_peer(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<PeerGrantBody>,
) -> Result<Json<Value>, ApiError> {
    let shares = granted_shares(&s, body.delegate, body.shares)?;
    if body
        .control_scope
        .is_some_and(|scope| !scope.availability && !scope.limits)
        && body.can_control == Some(true)
    {
        return Err(bad_request(
            "choose what control covers: its availability, its limits or both",
        ));
    }
    let m365 = body.m365.map(m365_grant).transpose()?;
    let github = body.github.as_deref().map(github_account).transpose()?;
    let owners = crate::trust::Own::of(&s.profile_now());
    let other_person = other_person_of_change(body.own, body.other_person)?;
    // Unknown peers are refused below, as not on the allowlist.
    let repo_notes = match id.parse::<iroh::EndpointId>() {
        Ok(peer) => {
            let (own, delegate) = (body.own, body.delegate);
            check_repo_grant(&s, &peer, None, other_person, own, delegate, &shares).await?
        }
        Err(_) => Vec::new(),
    };
    let (peer, scope, other, readings) = s
        .edit_trust(
            |trust| {
                let found = trust
                    .peers
                    .iter()
                    .find(|peer| peer.id.to_string() == id)
                    .ok_or(PeerNotAllowed)?
                    .id;
                let other = other_person.unwrap_or_else(|| trust.is_other_person(&found));
                // Whether it was the owner's own before the change (see `TrustStore::owns`).
                let owned_before = trust.owns(&owners, &found);
                let readings = other
                    && body
                        .machine_readings
                        .unwrap_or_else(|| trust.machine_readings.contains(&found));
                if body.delegate && needs_shell_consent(body.access, other) && !body.allow_shell {
                    return Err(ShellConsentNeeded.into());
                }
                if let Some(scope) = body.control_scope {
                    trust.set_control_scope(&found, scope);
                }
                trust.set_other_person(found, other);
                trust.set_machine_readings(found, readings);
                if body.own == Some(false) {
                    trust.set_own(&found, false);
                }
                let index = trust
                    .peers
                    .iter()
                    .position(|peer| peer.id == found)
                    .ok_or(PeerNotAllowed)?;
                let before = trust.peers[index].clone();
                let mut changed = before.clone();
                if let Some(given) = m365 {
                    changed.m365 = given;
                }
                if let Some(given) = github {
                    changed.github = given;
                }
                if let Some(own) = body.own {
                    changed.own = own;
                }
                let owned = trust.owns_entry(&owners, &changed, other);
                if let Some(sentence) = changed.m365_as_you(owned, Some((&before, owned_before)))
                    && !body.confirm
                {
                    return Err(ConfirmAsYou(vec![sentence]).into());
                }
                let peer = &mut trust.peers[index];
                *peer = changed;
                if let Some(allowed) = body.can_upgrade {
                    peer.can_upgrade = allowed;
                }
                if let Some(allowed) = body.can_control {
                    peer.can_control = allowed;
                }
                peer.can_delegate = body.delegate;
                peer.tasks_per_hour = body
                    .tasks_per_hour
                    .unwrap_or(DefaultGrant::for_peer(other).tasks_per_hour);
                peer.access = if body.delegate {
                    body.access
                } else {
                    Access::ReadOnly
                };
                peer.shares = shares;
                let peer = peer.clone();
                let scope = trust.control_scope(&peer.id);
                Ok((peer, scope, other, readings))
            },
            |agent, (peer, _, other, readings)| {
                agent.allow(peer.clone());
                agent.set_other_person(peer.id, *other);
                agent.set_machine_readings(peer.id, *readings);
            },
        )
        .map_err(trust_edit_error)?;
    if body.can_control == Some(true) {
        // Like `peers control … on`, let controllers change an explicit Online choice.
        s.info.profile.release_online_choice().map_err(|error| {
            internal(format!(
                "permissions saved, but could not release this agent's online choice: {error:#}"
            ))
        })?;
    }
    let name = peer.name.clone();
    let mut words = grant_words(&peer);
    if peer.can_control && !scope.is_all() {
        let control = words
            .iter_mut()
            .find(|word| word.as_str() == "may set this agent's availability");
        if let Some(word) = control {
            *word = if scope.limits && !scope.availability {
                "may change this agent's limits within your ranges".to_owned()
            } else {
                "may set this agent's availability, not its limits".to_owned()
            };
        }
    }
    if !peer.can_delegate {
        let tasks = if peer.can_upgrade || peer.can_control {
            "may not delegate tasks"
        } else {
            "chat only (it may not delegate tasks)"
        };
        words.insert(0, tasks.to_owned());
    }
    if other {
        words.insert(0, "another person's peer".to_owned());
        if readings {
            words.insert(1, "gets this machine's readings".to_owned());
        }
    }
    words.extend(repo_notes);
    s.system(
        "info",
        format!("Changed what {name} may do: {}", words.join("; ")),
    );
    s.broadcast_peers();
    Ok(Json(json!({ "name": name })))
}

async fn remove_peer(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let matching = |trust: &TrustStore| {
        trust
            .peers
            .iter()
            .find(|peer| peer.id.to_string() == id || peer.name == id)
            .map(|peer| peer.name.clone())
    };
    let name = s
        .edit_trust(
            |trust| {
                let name = matching(trust)
                    .or_else(|| matching(&s.agent.trusted()))
                    .ok_or(PeerNotAllowed)?;
                trust.remove(&id);
                Ok(name)
            },
            |agent, _| {
                agent.remove_trusted(&id);
            },
        )
        .map_err(trust_edit_error)?;
    s.system("info", format!("Removed {name} from the allowlist"));
    s.broadcast_peers();
    Ok(Json(json!({ "removed": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A running run's checkpoint keeps each running step's peer and what it last said it
    /// does, written when that changes (not for the model's activity alone) and dropped once
    /// the step ends, so `proofkin runs show` can say how long its check has run (#1109).
    #[test]
    fn a_running_runs_checkpoint_keeps_its_running_steps_for_runs_show() {
        use crate::protocol::{Activity, Phase, Progress};
        let dir = tempfile::tempdir().unwrap();
        let mut kept = PlanProgress {
            run_id: "run-1".into(),
            plan: 4,
            ..PlanProgress::default()
        };
        let running = |text: &str, idle_secs| StepState::Running {
            peer: "w1".into(),
            progress: Some(Progress {
                since_ms: Some(1_000),
                activity: Some(Activity {
                    idle_secs,
                    ..Activity::default()
                }),
                ..Progress::new(Phase::Checking, text)
            }),
        };
        assert!(kept.running("check", &running("running check claims", 1)));
        assert!(
            !kept.running("check", &running("running check claims", 9)),
            "the model's activity alone isn't kept"
        );
        kept.save(dir.path());
        let steps = running_steps(dir.path(), "run-1").unwrap();
        let [(step, peer, progress)] = &steps[..] else {
            panic!("one running step: {steps:?}");
        };
        assert_eq!((step.as_str(), peer.as_str()), ("check", "w1"));
        assert_eq!(progress.text, "running check claims");
        assert_eq!(progress.since_ms, Some(1_000));
        assert_eq!(progress.activity, None);
        assert_eq!(running_steps(dir.path(), "run-2"), None, "not going");

        assert!(kept.running("check", &StepState::Waiting));
        kept.save(dir.path());
        assert_eq!(running_steps(dir.path(), "run-1"), Some(Vec::new()));
    }

    #[test]
    fn a_web_ui_listening_beyond_loopback_takes_only_loopback_peers_as_this_computer() {
        let peer = |addr: &str| Some(addr.parse::<SocketAddr>().unwrap());
        // On loopback alone, as before: every request that reaches it is this computer's.
        assert!(from_this_computer(false, peer("127.0.0.1:50000")));
        assert!(from_this_computer(false, None));
        // With --ui-listen: the container itself (its health check), never its neighbours.
        for local in [
            "127.0.0.1:50000",
            "127.9.9.9:1",
            "[::1]:50000",
            "[::ffff:127.0.0.1]:1",
        ] {
            assert!(from_this_computer(true, peer(local)), "{local}");
        }
        for other in [
            "172.18.0.3:41000",
            "10.0.0.7:1",
            "[fd00::3]:1",
            "[::ffff:172.18.0.3]:1",
        ] {
            assert!(!from_this_computer(true, peer(other)), "{other}");
        }
        assert!(!from_this_computer(true, None));
    }

    #[tokio::test]
    async fn the_feed_and_notice_warn_once_on_battery_and_again_after_holding() {
        use crate::agent::AgentConfig;
        use crate::keep_awake::Status;
        use crate::profile::{WorkIqAccount, WorkIqConnection, WorkIqNotices};
        use crate::workiq::{Client, FixedToken, Incoming, Outgoing, Transport, WorkIqError};

        struct Mail {
            calls: mpsc::UnboundedSender<Value>,
            reply: Arc<tokio::sync::Semaphore>,
        }

        #[async_trait::async_trait]
        impl Transport for Mail {
            async fn send(&self, outgoing: Outgoing) -> Result<Incoming, WorkIqError> {
                match outgoing.message["method"].as_str().unwrap() {
                    "initialize" | "notifications/initialized" => {}
                    "tools/call" => {
                        self.calls.send(outgoing.message["params"].clone()).unwrap();
                        self.reply.acquire().await.unwrap().forget();
                    }
                    method => panic!("unexpected method: {method}"),
                }
                Ok(Incoming {
                    body: outgoing
                        .expect_id
                        .map(|id| json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
                    session_id: None,
                    ids: Default::default(),
                })
            }
        }

        let root = tempfile::tempdir().unwrap();
        let mut profile = Profile::open_in(root.path(), "boss").unwrap();
        profile.config.workiq = Some(WorkIqAccount {
            connection: WorkIqConnection::Cli {
                account: None,
                program: None,
            },
            upn: "boss@contoso.example".to_owned(),
            display_name: "Boss".to_owned(),
            tenant_id: String::new(),
            added: 0,
        });
        profile.config.workiq_notices = Some(WorkIqNotices::Mail);
        profile.save().unwrap();
        let mut config = AgentConfig::new("boss", profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, events) = Agent::bind(config).await.unwrap();
        let server = start(
            agent.clone(),
            events,
            UiInfo {
                profile,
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

        let (calls, mut mail) = mpsc::unbounded_channel();
        let reply = Arc::new(tokio::sync::Semaphore::new(0));
        let transport = Arc::new(Mail {
            calls,
            reply: reply.clone(),
        });
        let client = Arc::new(Client::with_transport(
            transport,
            Arc::new(FixedToken("test".into())),
        ));
        let (tx, updates) = mpsc::unbounded_channel();
        let battery = Snapshot {
            mode: KeepAwake::PluggedIn,
            status: Status::Battery,
            plans: 3,
            peer_tasks: 0,
        };
        let holding = Snapshot {
            status: Status::Holding,
            ..battery
        };
        for snapshot in [
            holding,
            battery,
            Snapshot {
                plans: 2,
                ..battery
            },
            holding,
            battery,
        ] {
            tx.send(snapshot).unwrap();
        }
        drop(tx);
        let mut lookups = 0;
        let timeout = Duration::from_secs(10);
        // The feed watcher must finish without waiting for Work IQ to answer either notice.
        tokio::time::timeout(
            timeout,
            forward_keep_awake(Arc::downgrade(&server.shared), updates, |profile| {
                lookups += 1;
                Notifier::with_client(profile, client.clone())
            }),
        )
        .await
        .expect("the notices do not hold up the feed");

        let Json(state) = state(State(server.shared.clone())).await;
        let warnings: Vec<_> = state["feed"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["action"] == "keep-awake-on-battery")
            .collect();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert_eq!(lookups, warnings.len());
        for warning in warnings {
            assert_eq!(warning["kind"], "system");
            assert_eq!(warning["level"], "warn");
            assert_eq!(
                warning["text"],
                concat!(
                    "This machine runs on battery with 3 plans running; it may sleep and stop them. ",
                    "Plug it in, or keep it awake on battery."
                )
            );
            let call = tokio::time::timeout(timeout, mail.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(call["name"], "do_action");
            assert_eq!(call["arguments"]["actionUrl"], "/me/sendMail");
            assert_eq!(
                call["arguments"]["jsonBody"]["message"]["body"],
                json!({ "contentType": "Text", "content": warning["text"] })
            );
            reply.add_permits(1);
        }
        assert!(mail.try_recv().is_err());
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Cancels plan step `task` once a sign-off is open; the id of the run saved.
    async fn cancel_at_signoff(s: &AppState, task: &Value) -> String {
        tokio::time::timeout(Duration::from_secs(10), async {
            while s.agent.approvals().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("an open sign-off");
        let task = task.as_u64().unwrap();
        let Json(cancelled) = cancel_task(State(s.clone()), Path(task)).await.unwrap();
        cancelled["run"].as_str().unwrap().to_owned()
    }

    /// `GET /api/state` keeps the run links and pending automatic resumes (#1003): two calls
    /// with no run change between them read the runs once, and a run resumed, then saved,
    /// between calls is in the next call's links, which `GET /api/runs` answers too.
    #[tokio::test]
    async fn the_state_reads_the_runs_once_until_a_run_is_resumed_or_saved() {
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
        let reads = || s.run_lists.reads.load(Ordering::Relaxed);
        let lists = || {
            let s = s.clone();
            async move {
                let Json(state) = state(State(s)).await;
                (state["run_links"].clone(), state["auto_resumes"].clone())
            }
        };

        let text = "retro: off\nwork approve @me Do it".to_owned();
        let Json(plan) = create_plan(State(s.clone()), Json(PlanBody { text }))
            .await
            .unwrap();
        let first = cancel_at_signoff(&s, &plan["steps"]["work"]).await;
        let before = reads();
        assert_eq!(lists().await, (json!([]), json!([])));
        assert_eq!(lists().await, (json!([]), json!([])));
        assert_eq!(reads(), before + 1, "the second call reads no run");

        let Json(resumed) = resume_run(
            State(s.clone()),
            Path(first.clone()),
            Json(crate::resume::Ask::default()),
        )
        .await
        .unwrap();
        let next = resumed["run"].as_str().unwrap().to_owned();
        let links = json!([
            { "id": next, "resumes": first },
            { "id": first, "resumed_by": [next] },
        ]);
        assert_eq!(lists().await, (links.clone(), json!([])), "resumed");
        assert_eq!(reads(), before + 2);

        assert_eq!(cancel_at_signoff(&s, &resumed["steps"]["work"]).await, next);
        let going = std::fs::read_dir(profile.runs_in_progress_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
            .count();
        assert_eq!(going, 0, "the links come from the saved run");
        assert_eq!(lists().await, (links.clone(), json!([])), "saved");
        let Json(runs) = list_runs(State(s.clone())).await.unwrap();
        assert_eq!(runs["run_links"], links);
        assert_eq!(runs["auto_resumes"], json!([]));
        assert_eq!(reads(), before + 3);
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #1309: through the API, Move to… refuses a pull request step until its pull
    /// request is open, then moves it only to a place that can take it over; it refuses a
    /// running step's own peer and a reason that is too long. Pause step on a pull request
    /// step whose round runs says its peer stops that round and drops what it hasn't
    /// committed.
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
            (409, json!("step build already runs on worker"))
        );
        let long = "x".repeat(MAX_MOVE_WHY + 1);
        assert_eq!(
            move_to("build", "@other", Some(&long)).await.0,
            400,
            "a reason too long"
        );
        assert!(moves.now().is_empty(), "nothing moved");

        // Its peer works on a round: pausing it says that round stops.
        let round = "conflict update with main at `abc1234` · attempt 1 of 2: the model is \
                     resolving conflicts";
        for t in s.tasks.lock().unwrap().iter_mut().filter(|t| t.id == 77) {
            t.progress = Some(Progress::new(Phase::Running, round));
        }
        let Json(paused) = pause_step_route(State(s.clone()), Path((5, "ship".to_owned())))
            .await
            .unwrap();
        assert_eq!(
            paused["message"],
            format!(
                "Paused step ship of plan 5: its peer stops the round in progress ({round}) and \
                 drops what it changed and hasn't committed; no review, conflict or CI round and \
                 no merge until you resume it."
            )
        );
        assert!(pauses.step_paused("ship"));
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
        let long = "x".repeat(MAX_MOVE_WHY + 1);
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
        let ask = |pr: &str| {
            let s = s.clone();
            let pr = pr.to_owned();
            async move {
                match merge_pull_request(State(s), Ok(Json(HoldPullRequest { pr }))).await {
                    Ok(Json(answer)) => (200, answer),
                    Err((status, Json(error))) => (status.as_u16(), error),
                }
            }
        };

        let (status, answer) = ask(url).await;
        assert_eq!(status, 409, "{answer}");
        assert_eq!(
            answer["error"],
            "the boss hasn't left the merge of step ship to you"
        );
        assert!(!pauses.take_merge_retry("ship"));
        assert_eq!(ask("1116").await.0, 404);
        assert_eq!(ask("nope").await.0, 400);

        for t in s.tasks.lock().unwrap().iter_mut().filter(|t| t.id == 77) {
            t.progress.as_mut().unwrap().merge_left = true;
        }
        let (status, answer) = ask("1115").await;
        assert_eq!(status, 200, "{answer}");
        assert_eq!(
            answer["message"],
            "Asked the boss to check pull request #1115 and merge it again."
        );
        assert!(pauses.take_merge_retry("ship"), "the boss takes the ask");
        assert!(!pauses.take_merge_retry("ship"), "once");
        // `proofkin pr merge` asks the running web UI the same.
        let said = merge_pull_in_running_ui(&profile, url).await.unwrap();
        assert_eq!(
            said.as_deref(),
            Some("Asked the boss to check pull request #1115 and merge it again.")
        );
        assert!(pauses.take_merge_retry("ship"));
        for t in s.tasks.lock().unwrap().iter_mut().filter(|t| t.id == 77) {
            t.progress.as_mut().unwrap().merge_left = false;
        }
        let refused = merge_pull_in_running_ui(&profile, "1115")
            .await
            .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "the boss hasn't left the merge of step ship to you"
        );
        agent.shutdown().await;
        server.stopped().await.unwrap();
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

    /// Everything a live stream sends, once it has ended.
    pub(super) async fn sent_until_it_ends(stream: impl IntoResponse) -> String {
        let mut sent = Vec::new();
        let mut frames = stream.into_response().into_body().into_data_stream();
        let read = async {
            while let Some(frame) = frames.next().await {
                sent.extend_from_slice(&frame.unwrap());
            }
        };
        tokio::time::timeout(Duration::from_secs(10), read)
            .await
            .expect("the stream ends once its channel closes");
        String::from_utf8(sent).unwrap()
    }

    /// A page's live stream goes on past what a page too slow to keep up missed, and ends once
    /// its channel closes rather than trying it again (#855), with the `reopen` that tells the
    /// page to open it again and reload what it shows (#1080).
    #[tokio::test]
    async fn the_live_stream_skips_what_a_slow_page_missed_and_ends_when_its_channel_closes() {
        let (tx, rx) = broadcast::channel(2);
        for message in ["one", "two", "three"] {
            tx.send(message.to_owned()).unwrap();
        }
        drop(tx);
        assert_eq!(
            sent_until_it_ends(live_events(rx)).await,
            ": open\nretry: 3000\n\ndata: two\n\ndata: three\n\nevent: reopen\ndata: {\"type\":\"reopen\"}\n\n"
        );
    }

    fn task(id: u64, status: &'static str, plan: Option<u64>) -> TaskView {
        TaskView {
            id,
            provider: Provider::Copilot,
            model: None,
            usage: None,
            prompt: String::new(),
            target: String::new(),
            status,
            output: None,
            started_ms: 0,
            finished_ms: None,
            plan,
            step: None,
            after: Vec::new(),
            approval: false,
            owner_approval: false,
            team_step: false,
            availability: None,
            pull_request: false,
            pull: None,
            workiq: false,
            workiq_ask: None,
            evidence: None,
            preview: None,
            preview_label: None,
            via: None,
            run: None,
            progress: None,
            waiting_since_ms: None,
            last_round: None,
            redo: None,
            approval_wait: None,
            team: None,
            for_peer: None,
            issue: None,
            plan_issue: None,
            squad: None,
            note: None,
            resumes: None,
            shape: StepShape::default(),
            paused: StepPauses::default(),
        }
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

    #[test]
    fn the_oldest_finished_tasks_go_first_and_a_plans_steps_together() {
        let mut tasks = vec![
            task(1, "running", None),
            task(2, "done", Some(10)),
            task(3, "failed", Some(10)),
            task(4, "done", None),
            task(5, "done", Some(20)),
            task(6, "running", Some(20)),
            task(7, "cancelled", None),
            task(8, "done", Some(30)),
            task(9, "skipped", Some(30)),
        ];
        prune_tasks(&mut tasks, 5);
        let ids: Vec<u64> = tasks.iter().map(|t| t.id).collect();
        // Task 4, task 7 and plan 30 (both its steps) go; failed plan 10 waits, though older,
        // and plan 20 still runs.
        assert_eq!(ids, [1, 2, 3, 5, 6]);
        prune_tasks(&mut tasks, 1);
        let ids: Vec<u64> = tasks.iter().map(|t| t.id).collect();
        assert_eq!(ids, [1, 5, 6], "running tasks and running plans stay");
    }

    fn resume_step(
        id: u64,
        status: &'static str,
        plan: u64,
        run: Option<&str>,
        resumes: Option<&str>,
    ) -> TaskView {
        TaskView {
            run: run.map(str::to_owned),
            resumes: resumes.map(str::to_owned),
            ..task(id, status, Some(plan))
        }
    }

    #[test]
    fn prune_tasks_lets_done_and_cancelled_work_go_before_older_failed_work() {
        let mut tasks = vec![
            // Plan 10, the oldest, failed.
            task(1, "done", Some(10)),
            task(2, "failed", Some(10)),
            task(3, "failed", None),
            // Plan 40 failed, but plan 50 resumed it and is done: the family ended done.
            resume_step(4, "failed", 40, Some("r4"), None),
            task(5, "done", None),
            resume_step(6, "done", 50, Some("r5"), Some("r4")),
            task(7, "cancelled", None),
            task(8, "running", None),
        ];
        prune_tasks(&mut tasks, 4);
        let ids: Vec<u64> = tasks.iter().map(|t| t.id).collect();
        assert_eq!(ids, [1, 2, 3, 8], "done and cancelled work goes first");
        prune_tasks(&mut tasks, 3);
        let ids: Vec<u64> = tasks.iter().map(|t| t.id).collect();
        assert_eq!(ids, [3, 8], "then the oldest failed plan");
    }

    #[test]
    fn clear_finished_keeps_failed_work_and_lets_done_and_cancelled_work_go() {
        let tasks = vec![
            // Failed plan 10 and failed task 3 stay.
            task(1, "done", Some(10)),
            task(2, "failed", Some(10)),
            task(3, "failed", None),
            // Plan 30 resumed plan 20 and failed too: the family stays whole.
            resume_step(4, "failed", 20, Some("r2"), None),
            resume_step(5, "done", 30, Some("r3"), Some("r2")),
            resume_step(6, "failed", 30, Some("r3"), Some("r2")),
            // A done plan with a skipped step, a cancelled task and a cancelled plan go.
            task(7, "done", Some(40)),
            task(8, "skipped", Some(40)),
            task(9, "cancelled", None),
            task(10, "cancelled", Some(70)),
            // Plan 60 resumed failed plan 50 and is done: the family goes whole.
            resume_step(11, "failed", 50, Some("r5"), None),
            resume_step(12, "done", 60, Some("r6"), Some("r5")),
            task(13, "done", None),
            task(14, "running", None),
        ];
        let mut gone: Vec<u64> = finished_tasks(&tasks).into_iter().collect();
        gone.sort_unstable();
        assert_eq!(gone, [7, 8, 9, 10, 11, 12, 13]);

        // Chosen by name, failed ones go.
        let chosen = ClearTasksBody {
            plans: vec![10, 20, 30],
            tasks: vec![3],
        };
        let mut gone: Vec<u64> = chosen_tasks(&tasks, &chosen).unwrap().into_iter().collect();
        gone.sort_unstable();
        assert_eq!(gone, [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn clear_finished_keeps_a_plan_while_a_resume_of_it_goes_on() {
        let step = resume_step;
        let tasks = vec![
            // Plan 10 stopped; plan 20 resumed it and stopped; plan 30 resumes that and goes on.
            step(1, "done", 10, Some("r1"), None),
            step(2, "failed", 10, Some("r1"), None),
            step(3, "done", 20, Some("r2"), Some("r1")),
            step(4, "failed", 20, Some("r2"), Some("r1")),
            step(5, "done", 30, None, Some("r2")),
            step(6, "running", 30, None, Some("r2")),
            // Plan 40 stopped and plan 50, which resumed it, has ended: they go.
            step(7, "failed", 40, Some("r4"), None),
            step(8, "done", 50, Some("r5"), Some("r4")),
            task(9, "done", None),
        ];
        let mut gone: Vec<u64> = finished_tasks(&tasks).into_iter().collect();
        gone.sort_unstable();
        assert_eq!(gone, [7, 8, 9]);
    }
}
