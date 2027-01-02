//! Local web UI (`proofkin --name me --ui`): a single-page app served on
//! 127.0.0.1 only (or, in a container, on the address --ui-listen names, behind a reverse
//! proxy), guarded by a random access token and a Host check, with live
//! updates over Server-Sent Events.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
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
use crate::approval_messages::settings::ApprovalMessages;
use crate::audit::{AuditLog, MergeHoldFrom, Outcome};
use crate::keep_awake::{SleepWarnings, Snapshot};
use crate::llm::{Access, Executor, LlmTask, Provider, TaskContext, Usage};
use crate::plan::{
    ANY_SQUAD, AvailabilityStep, Plan, RunCancellation, SquadStore, StepState, TimedOut,
};
use crate::profile::{KeepAwake, Profile, validate_name};
use crate::runs::RunRecord;
use crate::status::Status;
use crate::tracker::{self, Slot, Tracker, TrackerConfig, WaitingRun};
use crate::trust::{
    DefaultGrant, M365Grant, SHELL_CONSENT, Ticket, TrustStore, TrustedPeer, needs_shell_consent,
};
use crate::workiq::notice::Notifier;

mod approval_messages;
mod attach;
mod backlog;
mod bundle;
mod cached;
mod caching;
mod capacity;
mod chat;
mod chat_actions;
mod chat_memory;
mod chat_recall;
mod chat_tools;
mod chats;
mod checks;
mod cleared_tasks;
mod clock;
mod compress;
mod connect;
mod decisions;
mod develop;
mod documents;
mod factory;
mod factory_work;
mod feed;
mod fix_main;
mod folder_defaults;
mod github;
mod github_sign_in;
pub mod hosts;
mod idea_check;
mod idea_preview;
mod ideas;
mod idempotency;
mod images;
mod inbox;
mod inbox_changes;
mod inbox_pages;
mod invites;
mod kept_tasks;
mod knowledge;
mod knowledge_shares;
mod live;
mod models;
mod ops;
#[cfg(test)]
mod page_load;
mod pages;
mod peer_names;
mod peers;
#[cfg(any(test, feature = "test-peers"))]
mod perf_hooks;
mod plan_agents;
mod plan_controls;
mod plan_images;
mod plan_overlaps;
mod plan_priority;
mod plan_runs;
mod plan_start;
mod plan_view;
mod playbooks;
mod profile_name;
mod proxy;
mod queued_resume;
mod release_flow;
mod releases;
mod repo_connect;
mod repo_deps;
mod repo_lessons;
mod repo_links;
mod repo_settings;
mod repo_skill;
mod retro;
mod running_ui;
mod runs;
mod schedules;
mod scopes;
mod sessions;
mod settings;
mod settings_history;
mod sharing;
mod standin;
mod standin_choices;
mod standin_learning;
mod standin_listening;
mod standin_pages;
mod standin_setup;
mod standin_sources;
mod standin_versions;
mod start;
mod tasks;
mod tools;
mod tunnel;
// The Inbox and stand-in collections use it; some of its helpers are not wired up yet (#3181).
#[allow(dead_code)]
mod versioned;
mod watchers;
mod workers;
mod workiq;

pub use compress::MIN_COMPRESS_BYTES;
use documents::{
    create_preview, docs_sandbox_file, is_capability, open_document, open_documents, preview_file,
    preview_index, preview_root,
};
use github::{
    GithubLoginBody, add_to_board, board_add_state, cancel_github_flow, github_copilot_review,
    github_flow, github_grant, github_sign_in_new, github_state, link_tracker, preview_board_add,
    settle_tracked_runs, stop_board_add, sync_tracker, tracker_close, tracker_issue,
    tracker_item_tree, tracker_items, tracker_repo, tracker_state, tracker_suggest, unlink_tracker,
};
use kept_tasks::{first_task_id, keep_tasks, load_tasks};
use live::{events_stream, live_stream, page_keep_alive, page_stream, state};
use ops::{
    add_monitor, apply_plan_conventions, cancel_plan_draft, check_plan, delete_monitor, draft_plan,
    draft_plan_route, improve_plan, ops_state, plan_check, plan_draft_defaults, plan_draft_options,
    set_plan_draft_defaults,
};
use peers::{ConfirmAsYou, allow_peer, change_peer, ignore_peer, remove_peer, trust_edit_error};
use plan_controls::{
    add_wait_route, audit_changes_left, audit_pauses_at_end, change_merge_freeze_setting,
    hold_pull_request, hold_step_route, mark_kept_overlaps, merge_anyway_pull_request,
    merge_as_owner_route, merge_freeze_setting, merge_pull_request, move_peer_steps_route,
    move_plan_steps_route, move_step_route, moved_target, not_overlap_route, pause_plan,
    pause_plan_route, pause_step_route, pull_request_approvals, release_pull_request,
    release_step_route, resume_plan_route, resume_step_route, show_moves, show_pauses,
    step_so_far_route, stop_waiting_route,
};
use plan_runs::{
    PlanStart, address_pull_request_reviews, plan_overlaps, resume_plans, resume_run,
    resume_run_for, retry_pull_request, run_pull_request_ci, running_plans, spawn_plan,
    start_resumed, start_scheduler,
};
#[cfg(test)]
use plan_start::step_view;
use plan_start::{
    PlanBody, StartedPlan, apply_state, create_plan_route, owner_approval, show_review_round,
    show_tracked, start_plan, start_plan_for, start_plan_with_images, start_scheduled_plan,
    step_view_at, wait_problems,
};
use plan_view::{PlanRunView, StepCard};
use playbooks::{
    agent_def, delete_playbook, delete_topic, import_workiq, kb_topic, list_playbooks, list_skills,
    render_playbook, save_playbook, skill_text,
};
use repo_links::{
    add_ci_offer, add_ci_open, branch_changes, branch_proof, delete_task_branch, github_sign_in,
    keep_clones_current, link_repo, linked_clones, new_repo, open_pr, plan_clones, repo_branches,
    repo_fit, sync_repo, tell_kept_clones, unlink_repo, yes,
};
pub(crate) use running_ui::{approval_ask_in_running_ui, approval_confirm_in_running_ui};
pub use running_ui::{
    approval_connections_in_running_ui, approvals_in_running_ui, backlog_plan_in_running_ui,
    backlog_status_in_running_ui, check_health, check_schedule_plan, deps_take_in_running_ui,
    freeze_merges_in_running_ui, hold_pull_in_running_ui, idea_in_running_ui,
    merge_pull_in_running_ui, move_step_in_running_ui, pause_plan_in_running_ui,
    repo_connect_member_in_running_ui, retry_pull_in_running_ui, running_link, schedule_listing,
};
use runs::{
    answer_approval, approval_changes, approvals_json, audit, get_run, going_resumes, list_runs,
    open_run_pull_request, resume_placements, resume_preview, run_details, run_file, run_links,
    runs_stats,
};
pub use schedules::{ScheduleListing, ScheduleMessages};
use schedules::{
    ToggleBody, add_schedule, edit_schedule, list_schedules, preview_when, remove_project,
    remove_schedule, remove_squad, run_schedule, save_project, save_squad, toggle_schedule,
};
pub use sessions::sign_out_sessions;
use settings::{
    ControlBody, apply_limit_proposal, auto_limits_setting, auto_resume_setting, automatic_resumes,
    cancel_ci_setting, change_auto_limits_setting, change_auto_resume_setting,
    change_cancel_ci_setting, change_checks_setting, change_delegate_setting,
    change_fix_main_first_setting, change_install_releases_setting, change_keep_awake_setting,
    change_merge_queue_setting, change_merge_setting, change_own_limits, change_pause,
    change_peer_caps, change_peer_pause, change_upgrade_peers_setting, change_work_off_setting,
    checks_setting, delegate_setting, dismiss_limit_proposal, fix_main_first_json, get_own_limits,
    get_setting, github_events_setting, install_releases_setting, keep_awake_setting,
    merge_queue_setting, merge_setting, plan_settings, request_peer_control, request_peer_limits,
    request_peer_upgrade, reset_boss_limits, reset_checks_setting, upgrade_peers_setting,
    work_off_setting,
};
use tasks::{
    Settled, TaskBody, cancel_running, cancel_task, cancelled_by, clear_tasks, create_task,
    deliver_with, finish_task, forget_images, forget_images_of_others, prune_tasks, settle,
    standalone_task, start_task, start_task_with,
};
pub use tunnel::{TunnelAction, tunnel_command};
use watchers::{watch_keep_awake, watch_workers};

#[cfg(test)]
use plan_start::{CreatePlanBody, create_plan};

const INDEX_HTML: &str = include_str!("../ui/index.html");
const APP_CSS: &str = include_str!("../ui/app.css");
/// The page's one classic script (/app.js): the parts in ui/app/, in their names' order.
const APP_JS: &str = concat!(
    include_str!("../ui/app/10-core.js"),
    include_str!("../ui/app/12-status.js"),
    include_str!("../ui/app/14-redraws.js"),
    include_str!("../ui/app/15-rendering.js"),
    include_str!("../ui/app/20-chats.js"),
    include_str!("../ui/app/21-chat-context.js"),
    include_str!("../ui/app/22-chat-actions.js"),
    include_str!("../ui/app/23-chat-memory.js"),
    include_str!("../ui/app/25-first-steps.js"),
    include_str!("../ui/app/27-needs-you.js"),
    include_str!("../ui/app/30-squads.js"),
    include_str!("../ui/app/35-plan-settings.js"),
    include_str!("../ui/app/40-schedules.js"),
    include_str!("../ui/app/45-playbooks.js"),
    include_str!("../ui/app/46-plan-editor-page.js"),
    include_str!("../ui/app/47-plan-keep.js"),
    include_str!("../ui/app/48-plan-agents.js"),
    include_str!("../ui/app/50-health.js"),
    include_str!("../ui/app/52-sharing.js"),
    include_str!("../ui/app/55-github.js"),
    include_str!("../ui/app/56-repo-accounts.js"),
    include_str!("../ui/app/60-workiq.js"),
    include_str!("../ui/app/61-backlog.js"),
    include_str!("../ui/app/62-images.js"),
    include_str!("../ui/app/63-attach.js"),
    include_str!("../ui/app/65-composer.js"),
    include_str!("../ui/app/70-live.js"),
);
const TOOLS_JS: &str = include_str!("../ui/tools.js");
const PLAN_TEXT_JS: &str = include_str!("../ui/plan-text.js");
const PLAN_COLORS_JS: &str = include_str!("../ui/plan-colors.js");
const PLAN_SUGGEST_JS: &str = include_str!("../ui/plan-suggest.js");
const PLAN_TREE_JS: &str = include_str!("../ui/plan-tree.js");
const PLAN_LAYOUT_JS: &str = include_str!("../ui/plan-layout.js");
const PLAN_SUMMARY_JS: &str = include_str!("../ui/plan-summary.js");
const PLAN_TIMELINE_JS: &str = include_str!("../ui/plan-timeline.js");
const PLAN_GRAPH_JS: &str = include_str!("../ui/plan-graph.js");
const PLAN_DESIGNER_JS: &str = include_str!("../ui/plan-designer.js");
const CHAT_AUDIENCE_JS: &str = include_str!("../ui/chat-audience.js");
const MARKDOWN_JS: &str = include_str!("../ui/markdown.js");
const MD_PREVIEW_JS: &str = include_str!("../ui/md-preview.js");
const MODELS_JS: &str = include_str!("../ui/models.js");
const BRANCHES_JS: &str = include_str!("../ui/branches.js");
const RESUME_JS: &str = include_str!("../ui/resume.js");
const TASK_CLEAR_JS: &str = include_str!("../ui/task-clear.js");
const TASK_ASK_AGAIN_JS: &str = include_str!("../ui/task-ask-again.js");
/// The filter-and-sort toolbar a pane's sections share (#2497).
const PANE_FILTER_JS: &str = include_str!("../ui/pane-filter.js");
/// The Tasks pane's find bar, with its qualifiers and a count per section (#2497).
const PANE_FIND_JS: &str = include_str!("../ui/pane-find.js");
/// Evidence runs and the Audit log, searched and paged by the server, with Load older (#2499).
const PANE_PAGES_JS: &str = include_str!("../ui/pane-pages.js");
/// The toolbars of approvals, Waiting to start, the Inbox and From an idea (#2500).
const PANE_SECTIONS_JS: &str = include_str!("../ui/pane-sections.js");
const TASK_GROUPS_JS: &str = include_str!("../ui/task-groups.js");
const PLAN_FAMILY_JS: &str = include_str!("../ui/plan-family.js");
const PLAN_PRIORITY_JS: &str = include_str!("../ui/plan-priority.js");
const PLANS_GRAPH_JS: &str = include_str!("../ui/plans-graph.js");
const PLANS_VIEW_JS: &str = include_str!("../ui/plans-view.js");
const M365_JS: &str = include_str!("../ui/m365.js");
const LINK_JS: &str = include_str!("../ui/link.js");
const MENU_JS: &str = include_str!("../ui/menu.js");
const AVATARS_JS: &str = include_str!("../ui/avatars.js");
const LAYOUT_JS: &str = include_str!("../ui/layout.js");
const PLAN_BUILDER_JS: &str = include_str!("../ui/plan-builder.js");
const WORKERS_JS: &str = include_str!("../ui/workers.js");
const CONNECT_JS: &str = include_str!("../ui/connect.js");
const STANDIN_JS: &str = include_str!("../ui/standin.js");
/// Set up answering here: the Stand-in's guided flow for a place it listens in (#1847).
const STANDIN_SETUP_JS: &str = include_str!("../ui/standin-setup.js");
/// The Inbox's panel and each connected repository's Inbox settings (#2192).
const INBOX_JS: &str = include_str!("../ui/inbox.js");
const SETTINGS_JS: &str = include_str!("../ui/settings.js");
const SETTINGS_HISTORY_JS: &str = include_str!("../ui/settings-history.js");
const APPROVAL_MESSAGES_JS: &str = include_str!("../ui/approval-messages.js");
const START_JS: &str = include_str!("../ui/start.js");
const DEVELOP_JS: &str = include_str!("../ui/develop.js");
const DEVELOP_FACTORY_JS: &str = include_str!("../ui/develop-factory.js");
const FACTORY_JS: &str = include_str!("../ui/factory.js");
const FACTORY_SHARE_JS: &str = include_str!("../ui/factory-share.js");
const FACTORY_WORK_JS: &str = include_str!("../ui/factory-work.js");
const TUNNEL_JS: &str = include_str!("../ui/tunnel.js");
const DEVICES_JS: &str = include_str!("../ui/devices.js");
const DOCS_JS: &str = include_str!("../ui/docs.js");
const IDEA_JS: &str = include_str!("../ui/idea.js");
const REPO_SKILL_JS: &str = include_str!("../ui/repo-skill.js");
const REPO_CONNECT_JS: &str = include_str!("../ui/repo-connect.js");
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
#[serde(remote = "Self")]
struct TaskView {
    id: u64,
    provider: Provider,
    /// The model that did the work, as its provider (or peer) said.
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    /// What the work used, as its provider (or peer) reported it.
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<Usage>,
    #[serde(skip)]
    prompt: String,
    target: String,
    /// A standalone task's share. A plan step already names it in `target`.
    #[serde(skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
    status: &'static str,
    #[serde(skip)]
    output: Option<String>,
    started_ms: u128,
    finished_ms: Option<u128>,
    /// For a task the agent stopped in the middle: when it was restored, cancelled, after the
    /// restart. Apart from `finished_ms`, as how long it took isn't known.
    #[serde(skip_serializing_if = "Option::is_none")]
    stopped_ms: Option<u128>,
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
    #[serde(skip)]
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
    #[serde(skip)]
    last_round: Option<String>,
    /// For a pull request step: the CI jobs re-run since that round, and why, while it runs.
    #[serde(skip)]
    rerun: Option<Box<str>>,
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
    /// Only for reused steps: where the step ran, even across several resumes.
    #[serde(skip_serializing_if = "Option::is_none")]
    carried_from: Option<crate::resume::CarriedFrom>,
    /// For a plan step: what its node in the plan's graph shows beyond its card.
    #[serde(skip_serializing_if = "StepShape::is_empty")]
    shape: StepShape,
    /// For a step of a running plan: whether its owner paused the plan or the step (#1035).
    #[serde(skip)]
    paused: StepPauses,
    /// For a plan step: what the plan view's step card, Timeline and table show of it beyond
    /// the fields above (#1399, see [`plan_view`]).
    #[serde(skip)]
    card: StepCard,
    /// For a plan step: its plan as a whole, as the plan view shows it: when it started and
    /// ended, and its `wait:` lines (#1399).
    #[serde(skip_serializing_if = "PlanRunView::is_empty")]
    plan_run: PlanRunView,
    /// The images sent with it (Run task, Chat), each with the link that serves it (see
    /// [`images`]).
    #[serde(skip)]
    images: Vec<crate::images::ShownImage>,
    /// What is told of the documents, topics and links attached to it (Run task, Chat, a step
    /// of a plan From an idea, see [`crate::attachments`]): never their text.
    #[serde(skip)]
    attachments: Vec<crate::attachments::Told>,
    /// For a question sent through Chat: what it asked, so Tasks can ask it again (#1808).
    #[serde(skip_serializing_if = "Option::is_none")]
    chat: Option<chat::ChatAsk>,
    /// The task that asked this question again (#1808).
    #[serde(skip_serializing_if = "Option::is_none")]
    asked_again: Option<u64>,
    /// For a plan step its run waited for at a peer when this agent restarted: whether the run
    /// sent it again, to which peer, and what became of it (#1991).
    #[serde(skip_serializing_if = "Option::is_none")]
    restart: Option<crate::plan::StepRestart>,
    /// For a failed step of a plan still running: what happens next to it once its run stops
    /// (#2961, see [`crate::resume::retries`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    retry: Option<crate::resume::retries::Retry>,
    /// How it ended where `status` says only "failed": Timed out or Lost contact apart from
    /// Failed, as its step's state or its error said (#2620).
    #[serde(skip)]
    outcome: Option<Status>,
    /// A cancel of its plan was asked for, and the peers haven't all confirmed it yet (#2620).
    #[serde(skip)]
    cancelling: bool,
}

/// The fields common to the state snapshot and a single task. Don't clone or serialize
/// prompts, results or activity logs just to build the list (#3505).
#[derive(Serialize)]
struct TaskFields<'a> {
    #[serde(flatten, with = "TaskView")]
    task: &'a TaskView,
    #[serde(skip_serializing_if = "StepPauses::is_empty")]
    paused: Cow<'a, StepPauses>,
    state: Status,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    clear_keeps: bool,
}

impl TaskView {
    fn wait_work(&self, wait: &crate::plan::Wait) -> Option<&crate::plan::waits::WaitWork> {
        self.plan_run
            .waits
            .iter()
            .find(|line| &line.wait == wait)?
            .work
            .as_deref()
    }

    fn fields(&self) -> TaskFields<'_> {
        let state = self.state();
        // Show the same live work on the card's active waits without writing
        // another plan's progress into its pause controls or checkpoint.
        let mut paused = Cow::Borrowed(&self.paused);
        for (i, on) in self.paused.waits.iter().enumerate() {
            if let Some(work) = self.wait_work(&on.wait) {
                paused.to_mut().waits[i].work = Some(Box::new(work.clone()));
            }
        }
        TaskFields {
            task: self,
            paused,
            state,
            clear_keeps: Self::keeps(self.finished(), state),
        }
    }
}

/// The full task, including the fields read on open, as also sent on live updates.
impl Serialize for TaskView {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Shown<'a> {
            #[serde(flatten)]
            fields: TaskFields<'a>,
            prompt: &'a str,
            output: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            workiq_ask: Option<&'a chat::WorkIqAnswer>,
            #[serde(skip_serializing_if = "Option::is_none")]
            last_round: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            rerun: Option<&'a str>,
            #[serde(skip_serializing_if = "StepCard::is_empty")]
            card: &'a StepCard,
            #[serde(skip_serializing_if = "<[_]>::is_empty")]
            images: &'a [crate::images::ShownImage],
            #[serde(skip_serializing_if = "<[_]>::is_empty")]
            attachments: &'a [crate::attachments::Told],
        }
        Shown {
            fields: self.fields(),
            prompt: &self.prompt,
            output: self.output.as_deref(),
            workiq_ask: self.workiq_ask.as_ref(),
            last_round: self.last_round.as_deref(),
            rerun: self.rerun.as_deref(),
            card: &self.card,
            images: &self.images,
            attachments: &self.attachments,
        }
        .serialize(serializer)
    }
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
    /// What the plan's `wait:` lines still hold it for (#1094), but those its owner cleared as
    /// not a real overlap (#2346).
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
    /// Where a plan's or a step's pause came from, in words ready to show, such as "from the web
    /// UI, Tasks page" (#4359); none for a lead session, which `by` names already, for a merge
    /// hold, and for a pause kept without it.
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<String>,
}

impl From<&crate::plan::Pause> for PauseView {
    fn from(pause: &crate::plan::Pause) -> Self {
        Self {
            by: pause.by.clone(),
            at_ms: u128::from(pause.at) * 1000,
            from: None,
        }
    }
}

impl PauseView {
    /// A plan's or a step's pause, with where it came from.
    fn with_source(pause: &crate::plan::Pause) -> Self {
        Self {
            from: pause
                .from
                .map(|from| crate::audit::pause_source(from, pause.place.as_ref(), &pause.by))
                .filter(|source| *source != pause.by)
                .map(|source| format!("from {source}")),
            ..Self::from(pause)
        }
    }
}

impl StepPauses {
    fn of(paused: &crate::plan::Paused, step: &str) -> Self {
        Self {
            plan: paused.plan.as_ref().map(PauseView::with_source),
            step: paused.steps.get(step).map(PauseView::with_source),
            merge: paused.merge_holds.get(step).map(PauseView::from),
            waits: paused
                .waits
                .iter()
                .filter(|on| !paused.cleared(&on.wait))
                .cloned()
                .collect(),
            overlaps: paused.overlaps.clone(),
        }
    }

    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// What a plan step's node in the page's graph (ui/plan-graph.js) shows beyond its card:
/// the steps whose work it applies (one step's name, or a list for a fan-in that applies
/// several, #2309), the checks it asks for and the model it asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct StepShape {
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "crate::plan::applied"
    )]
    apply: Vec<String>,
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
    /// The host `repo` is on (#4183): none when it isn't known, as when a squad's members share
    /// it from several.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repo_host: Option<String>,
    /// The earlier run's work the step starts from (`base=RUN:STEP`, as Build on it… writes
    /// it), by which Tasks links the run's card and this plan's (#2534).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<String>,
    /// A review told to change nothing that checks other steps' work (`apply=`): failed, its
    /// card offers Fix with these findings beside Try again (#2531).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    changes_nothing: bool,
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
            repo_host: None,
            base: step.base.clone(),
            changes_nothing: !step.apply.is_empty() && crate::plan::changes_nothing(step),
        }
    }

    /// Step `step` of `plan`'s, with the project the plan is in and the repository `repos`
    /// says the step works in (see [`project_repos`]).
    fn in_plan(
        step: &crate::plan::Step,
        plan: &Plan,
        repos: &BTreeMap<String, crate::project::StepRepo>,
    ) -> Self {
        let repo = repos.get(&step.id);
        Self {
            project: plan.project.clone(),
            repo: repo.map(|repo| repo.slug.clone()),
            repo_host: repo.and_then(|repo| repo.host.clone()),
            ..Self::of(step, plan.model.as_deref())
        }
    }

    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The repository each step of `plan` works in, when the plan is in a project of several
/// repositories (see [`crate::project::plan_repos`]); empty otherwise.
fn project_repos(s: &Shared, plan: &Plan) -> BTreeMap<String, crate::project::StepRepo> {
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

    /// Whether Clear finished keeps it (#3118): it ended Failed, Timed out or Lost contact in
    /// the closed set, all alike. A plan family stays whole while a step of its newest run is
    /// kept (see `failed_work` in src/ui/tasks.rs). The page gets it as `clear_keeps`.
    fn clear_keeps(&self) -> bool {
        Self::keeps(self.finished(), self.state())
    }

    /// [`TaskView::clear_keeps`] of a task `finished` or not, in `state`.
    fn keeps(finished: bool, state: Status) -> bool {
        finished
            && matches!(
                state,
                Status::Failed | Status::TimedOut | Status::LostContact
            )
    }

    /// Its status in the closed set (#2620): how it ended, else what it does now. A stop asked
    /// for says Cancelling until it ends; an approval its owner gives needs them; a step that
    /// waits while its owner paused it or its plan is Paused; and what its peer last said
    /// tells a wait, a person needed or a lost connection apart from running.
    fn state(&self) -> Status {
        match self.status {
            "done" => return Status::Done,
            "skipped" => return Status::Skipped,
            "cancelled" => return Status::Cancelled,
            "failed" => {
                return match self.outcome {
                    Some(outcome @ (Status::TimedOut | Status::LostContact)) => outcome,
                    Some(_) => Status::Failed,
                    None => match self.output.as_deref().and_then(TimedOut::of_error) {
                        Some(_) => Status::TimedOut,
                        None => Status::Failed,
                    },
                };
            }
            _ => {}
        }
        if self.cancelling {
            return Status::Cancelling;
        }
        if let Some(ApprovalWait::Answer { owner }) = self.approval_wait {
            return if owner {
                Status::NeedsYou
            } else {
                Status::Waiting
            };
        }
        let sent = self.status == "running";
        if !sent && (self.paused.plan.is_some() || self.paused.step.is_some()) {
            return Status::Paused;
        }
        let progress = self.progress.as_ref();
        if self.held_merge_due() {
            return Status::NeedsYou;
        }
        match progress.and_then(|progress| Status::of_progress(progress, sent)) {
            Some(status) => status,
            None if sent => Status::Running,
            None => Status::Waiting,
        }
    }

    /// Whether only the hold on its merge keeps it from merging, so it waits for whoever holds
    /// it to release it (#4575): not before its pull request is ready, nor while a sign-off
    /// or its repository's failing main holds the merge too.
    fn held_merge_due(&self) -> bool {
        self.paused.merge.is_some()
            && self.progress.as_ref().is_some_and(|progress| {
                progress.waiting == Some(crate::protocol::Waiting::Merge)
                    && !progress.merge_signoff
                    && progress.main_failing.is_none()
            })
    }

    fn clear_review(&mut self) {
        self.approval_wait = None;
        if self.redo.take().is_some() {
            self.evidence = None;
        }
    }
}

#[derive(Default, PartialEq, Eq)]
struct PeerListing {
    private_chat: HashSet<iroh::EndpointId>,
    ignored: HashSet<String>,
    upgrade_grants: HashSet<iroh::EndpointId>,
    control_grants: HashSet<iroh::EndpointId>,
    /// What each control grant covers, for those that don't cover everything.
    control_scopes: HashMap<iroh::EndpointId, crate::protocol::ControlScope>,
    /// The live allowlist and squads: the agent takes the command line's changes to them
    /// without an event (#4420).
    used: crate::trust::TrustStore,
    squads: SquadStore,
    /// When the usage file last changed, and the day it counts as today: the card shows
    /// again what peers' tasks used of this agent's accounts when either does (#1212).
    usage_stamp: (Option<std::time::SystemTime>, String),
}

impl PeerListing {
    /// Drops from `feed` the refusal notices of the peers ignored, recording them in `changes`:
    /// the event to send the open pages once the feed is unlocked, if any was dropped.
    #[must_use = "the open pages hear of the notices dropped by the event"]
    fn prune_ignored_refusals(
        &self,
        feed: &mut VecDeque<Value>,
        changes: &versioned::Collection,
    ) -> Option<Value> {
        if self.ignored.is_empty() {
            return None;
        }
        // Only refusal notices have a `peer` field.
        feed::retain(feed, changes, |item| {
            item["peer"]
                .as_str()
                .is_none_or(|id| !self.ignored.contains(id))
        })
    }
}

/// Keep version warnings with their comparisons: `toolchain_warnings` tells the page
/// which checks will fail and where placement will prefer another worker.
fn rust_toolchains_json(worker: &str, rust: &crate::toolchain::PeerRust) -> Vec<Value> {
    rust.rust_toolchains
        .iter()
        .map(|status| {
            let mut folder = json!(status);
            if let Some(warning) = status.warning(worker) {
                folder["warning"] = json!(warning);
            }
            folder
        })
        .collect()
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
    clock: clock::Clock,
    lessons: repo_lessons::Schedule,
    listed_peers: Mutex<PeerListing>,
    can_invite: bool,
    info: UiInfo,
    executor: Option<Arc<dyn Executor>>,
    token: String,
    port: AtomicU16,
    feed: Mutex<VecDeque<Value>>,
    next_feed_id: AtomicU64,
    /// The feed's version and its recent changes, which `GET /api/feed?since=` answers from
    /// (#3182, see [`feed`]). It changes with the feed locked.
    feed_changes: versioned::Collection,
    /// The names the owner shows peers by, real name → shown-as name, as the profile keeps
    /// them (#1890, see [`peer_names`]).
    peer_names: Mutex<std::collections::BTreeMap<String, String>>,
    private_chat: Mutex<chat::History>,
    /// Held by a running Microsoft 365 ask until it ends, so asks don't race a conversation.
    workiq_chat: Arc<tokio::sync::Mutex<()>>,
    /// At most one directory search across all of the owner's tabs. Never queue prefixes.
    /// Keeps the searches' connection while the owner can search.
    people_search: tokio::sync::Mutex<Option<crate::workiq::people::Directory>>,
    /// The check of a Teams channel the owner was last shown, until they confirm it.
    channel_check: Mutex<Option<workiq::ShownCheck>>,
    /// The owner's kept chat conversations' answers coming (see [`chats`]).
    chats: chats::Chats,
    /// The versions of the stand-in's log, queue and digest (see [`standin_versions`]).
    standin_versions: standin_versions::Versions,
    tasks: Mutex<Vec<TaskView>>,
    page_state: live::PageState,
    page_watchers: live::Watchers,
    skills: cached::Cached<Arc<playbooks::SkillListing>>,
    workers: cached::Cached<Result<Arc<Value>, String>>,
    /// The tasks cleared less than [`cleared_tasks::UNDO_MS`] ago, which the owner can still
    /// bring back (#2672).
    cleared: Mutex<cleared_tasks::ClearedTasks>,
    /// How to cancel each running task, for `DELETE /api/tasks/{id}`.
    running: Mutex<HashMap<u64, TaskControl>>,
    /// How to pause and resume each running plan and its steps, by plan ID (#1035).
    plans: Mutex<HashMap<u64, PlanControl>>,
    /// How to try a failed step of each run going here again now, by run ID (#2962).
    run_retries: Mutex<HashMap<String, crate::plan::RunRetries>>,
    /// The plans whose run has ended, from before they leave `plans` until their record is
    /// saved (#1763): only `wait: plan N` checks see them (see [`plan_runs::leave_running`]).
    ending: crate::plan::waits::Ending,
    /// The plans whose run has ended, from before they leave `plans` until the resume that
    /// follows, if one does, is known: later than `ending`, as it is made from the saved record.
    settling: crate::plan::waits::Ending,
    /// The plans of `plans` that haven't started (#1593): until they pass the check at their
    /// start (see [`plan_runs::check_start`]), they hold no other plan. Held while that check
    /// runs, so that the checks run one at a time.
    starting: Mutex<BTreeSet<u64>>,
    /// The line of the work its plans' steps wait for room in (#1839): they take room in its
    /// order (see [`crate::plan::priority`]).
    line: crate::plan::Line,
    next_task_id: AtomicU64,
    /// The agent's own (see [`Agent::live_squads`]): change them with [`Agent::edit_squads`].
    squads: Arc<Mutex<SquadStore>>,
    tx: broadcast::Sender<String>,
    /// The number of the last event sent to the open pages (see [`Shared::publish`]).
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
    /// The address it listens on.
    listens_on: std::net::IpAddr,
    /// Where imports search Microsoft 365, if not Work IQ's hosted service.
    work: Option<Arc<dyn crate::workiq::context::WorkContext>>,
    /// GitHub CLI sign-ins run for the user: granting a scope, signing in an account.
    gh: Arc<crate::gh_auth::Flows>,
    /// Serializes the check and checkpoint when starting a run that resumes a stopped one.
    resume_start: Mutex<()>,
    auto_resumes: std::sync::OnceLock<crate::resume::automatic::Retrier>,
    /// The agent factory's evaluation that runs, by its id, to cancel it (see
    /// [`factory::cancel`]).
    evaluations: Mutex<HashMap<String, mpsc::Sender<String>>>,
    /// What squads learned about their members' checks from the evidence runs, for the
    /// Squads card (see [`CheckTimes`]).
    check_times: Mutex<CheckTimes>,
    /// The run links and pending automatic resumes `GET /api/state` and `GET /api/runs`
    /// answer, kept until runs or the automatic resumes' tickets change (see [`RunLists`]).
    run_lists: RunLists,
    /// The saved runs `GET /api/runs` lists, kept as they change (see
    /// [`crate::runs::index::RunIndex`]).
    runs_index: Arc<crate::runs::index::RunIndex>,
    release_cards: Mutex<Vec<Value>>,
    backlog_needs_you: Mutex<Vec<backlog::Attention>>,
    lessons_need_you: Mutex<Vec<repo_lessons::Attention>>,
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
    /// The recall tools of the chat questions this agent's model answers (see
    /// [`chat_recall`]).
    chat_recall: chat_recall::Sessions,
    /// The private Dev Tunnel to the web UI: hosted, checked (see [`tunnel`]).
    tunnel: tunnel::Tunnel,
    /// The health dashboard's state `GET /api/ops` answers, kept and worked out in the
    /// background (#3180, see [`ops::kept`]).
    ops: cached::Cached<Result<Value, String>>,
    /// Get started's steps `GET /api/start` answers, kept likewise (see [`start::kept`]).
    start: cached::Cached<Result<start::Steps, String>>,
    /// The flows from an idea (#1047, see [`ideas`]).
    ideas: crate::idea::Ideas,
    /// The boss's capacity reviews and its latest proposal for each peer (#1114, see
    /// [`capacity`]).
    capacity: capacity::Reviews,
    /// The linked repositories' clones the feed was told this boss reads as they are (#1576,
    /// see [`tell_kept_clones`]).
    kept_clones: crate::github::clones::Notices,
    /// The plan drafts running for a page, which it can stop by their ids (#4403).
    drafts: crate::plan_draft::running::Drafts,
    /// Add existing issues running on the tracker's board, or the last one (#2814).
    board_adds: crate::tracker::BoardAdds,
    /// What `GET /api/github` found with the GitHub CLI and git last (#3180, see [`github`]).
    github_state: cached::Cached<github::GithubFound>,
    /// The linked repositories' clones `GET /api/github` hasn't seen branches for yet, whose
    /// refresh it asked for already (#3180, see [`github`]).
    github_asked: Mutex<BTreeSet<PathBuf>>,
    /// What `GET /api/tracker` found on the trackers last (#3180, see [`github`]).
    tracker_state: cached::Cached<github::TrackerFound>,
    /// Suggest next's last answer and single refresh per board.
    suggestions: github::Suggestions,
    /// Settings' repository accounts, trackers and event subscriptions (#3536).
    repo_accounts: cached::Cached<repo_settings::AccountsFound>,
    /// The Inbox's version and its last read, which `GET /api/inbox?since=` answers from and
    /// whose changes go to the open pages (#3181, see [`inbox_changes`]).
    inbox_changes: inbox_changes::InboxChanges,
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
    /// Its priority, its place among the plans waiting to start and its steps' waits in line
    /// (#1839).
    order: crate::plan::RunOrder,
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
    fn now(&mut self, runs_dir: &std::path::Path, now: u64) -> &crate::check_history::CheckHistory {
        if self.read.is_none_or(|at| at.elapsed() >= Self::FRESH) {
            self.history.refresh(runs_dir, now);
            self.read = Some(std::time::Instant::now());
        }
        &self.history
    }
}

/// Each run that resumes another or is resumed (see [`run_links`]) and the automatic resumes
/// the boss still means to make (see [`crate::resume::automatic::waiting`]), as
/// `GET /api/state` and `GET /api/runs` answer them. Worked out once and kept, they are worked
/// out again only after [`Shared::runs_changed`] or a ticket made or cleared says they
/// changed, or the runs index changed (a run folder another process made or removed, or a
/// record it saved again), from what the runs index keeps of each run (#3364, see
/// [`crate::runs::index::IndexedRun`]): no run record is read but those of run folders another
/// process made, or saved again.
struct RunLists {
    index: Arc<crate::runs::index::RunIndex>,
    reading: Mutex<()>,
    kept: Mutex<KeptRunLists>,
    /// How many times the lists were worked out.
    reads: AtomicU64,
    /// Run once between the read of the checkpoints and that of the runs index.
    #[cfg(test)]
    between_reads: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

#[derive(Default)]
struct KeptRunLists {
    /// Counts the changes, so lists read while one happened aren't kept.
    changes: u64,
    /// The lists, with the version of the runs index they were worked out from.
    lists: Option<(u64, Arc<ReadRunLists>)>,
}

struct ReadRunLists {
    links: Vec<crate::runs::RunLinks>,
    /// With automatic resumes on: the owner's setting is read on each answer.
    auto_resumes: Vec<crate::resume::automatic::PendingResume>,
    /// The saved runs a later plan superseded, each with that plan (see [`superseded_list`]).
    superseded: Vec<Value>,
    /// Every saved run's ID, so a task card can tell its run is saved without the page reading
    /// every run (see [`Shared::saved_runs`]).
    saved: HashSet<String>,
}

impl ReadRunLists {
    /// Whether the work of run `id` still goes on in a resume: one is `coming` for it, a run
    /// that resumes it hasn't ended, or that run's own work goes on so.
    fn goes_on(&self, id: &str, coming: impl Fn(&str) -> bool) -> bool {
        let mut seen = HashSet::new();
        let mut next = vec![id];
        while let Some(id) = next.pop() {
            if !seen.insert(id) {
                continue;
            }
            if coming(id) {
                return true;
            }
            for by in self
                .links
                .iter()
                .filter(|l| l.id == id)
                .flat_map(|l| &l.resumed_by)
            {
                if !self.saved.contains(by) {
                    return true;
                }
                next.push(by);
            }
        }
        false
    }
}

/// Each saved run that a later plan superseded, whole or in part, as `found` says (#2785,
/// #2975, see [`crate::tracker::superseded_by`]): `{ id, by: { run, plan, pulls }, issues,
/// others, left }`, `pulls` the pull requests that plan merged, `issues`
/// the issues of the run's work that plan finished, `others` those other plans finished and
/// `left` those still to do, each `{ number, url }`. A stopped plan's card leads with the plan
/// its work went on in, and a failed one says it is no longer needed once nothing is left, else
/// which of its issues later plans finished.
fn superseded_list(found: BTreeMap<String, crate::tracker::SupersededBy>) -> Vec<Value> {
    fn refs<'a>(items: impl Iterator<Item = (u64, &'a str)>) -> Vec<Value> {
        items
            .map(|(number, url)| json!({ "number": number, "url": url }))
            .collect()
    }
    found
        .into_iter()
        .map(|(id, found)| {
            let by = &found.by;
            let pulls = refs(by.pulls.iter().map(|(n, url)| (*n, url.as_str())));
            let issues = refs(found.issues.iter().map(|i| (i.number, i.url.as_str())));
            let others = refs(found.others.iter().map(|i| (i.number, i.url.as_str())));
            let left = refs(found.left.iter().map(|i| (i.number, i.url.as_str())));
            json!({
                "id": id,
                "by": { "run": by.run, "plan": by.plan, "pulls": pulls },
                "issues": issues,
                "others": others,
                "left": left,
            })
        })
        .collect()
}

impl RunLists {
    fn new(index: Arc<crate::runs::index::RunIndex>) -> Self {
        Self {
            index,
            reading: Mutex::new(()),
            kept: Mutex::default(),
            reads: AtomicU64::new(0),
            #[cfg(test)]
            between_reads: Mutex::default(),
        }
    }

    /// The lists kept, or worked out from the runs index if a change came since. It blocks:
    /// it follows the runs folder (see [`crate::runs::index::RunIndex::version`]).
    fn now(&self, profile: &Profile) -> Arc<ReadRunLists> {
        // The page refresh and a runs request can race to fill the same empty slot.
        let _reading = self.reading.lock().unwrap();
        let version = self.index.version();
        let changes = {
            let kept = self.kept.lock().unwrap();
            if let Some((of, lists)) = &kept.lists
                && *of == version
            {
                return lists.clone();
            }
            kept.changes
        };
        self.reads.fetch_add(1, Ordering::Relaxed);
        // The checkpoints first: a run that ends after is in the runs index read next.
        let going = going_resumes(profile);
        #[cfg(test)]
        if let Some(between) = self.between_reads.lock().unwrap().take() {
            between();
        }
        let (version, runs) = self.index.kept();
        // As the scans read them: a record whose ID is its folder's name.
        let named = || {
            runs.iter()
                .filter(|(name, run)| *name == run.summary.id)
                .map(|(_, run)| run)
        };
        let links = run_links(going, named().map(|run| run.resume()).collect());
        let auto_resumes = crate::resume::automatic::waiting_among(
            profile,
            named().filter_map(|run| run.auto_resume.as_ref()),
            &links,
        );
        let superseded = crate::tracker::superseded_in(runs.iter().map(|(_, r)| &r.superseding));
        let lists = Arc::new(ReadRunLists {
            links,
            auto_resumes,
            superseded: superseded_list(superseded),
            saved: named().map(|run| run.summary.id.clone()).collect(),
        });
        let mut kept = self.kept.lock().unwrap();
        if kept.changes == changes {
            kept.lists = Some((version, lists.clone()));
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
    clock::Clock::default().ms()
}

fn bad_request(msg: impl ToString) -> ApiError {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": msg.to_string() })),
    )
}

/// An approval refused because what it approves changed since its card showed it, or because
/// it names no digest (#2623): 409, with the `reason` the page tells apart from a failure (see
/// [`crate::approval_bound`]).
fn changed_since(error: impl std::fmt::Display) -> ApiError {
    (
        StatusCode::CONFLICT,
        Json(crate::approval_bound::refusal(&error.to_string())),
    )
}

/// The routes the web UI's performance fixture adds live content through (see
/// [`perf_hooks`]); none in a build without them.
#[cfg(any(test, feature = "test-peers"))]
fn perf_routes() -> Router<AppState> {
    perf_hooks::routes()
}

#[cfg(not(any(test, feature = "test-peers")))]
fn perf_routes() -> Router<AppState> {
    Router::new()
}

/// Admits new work of `kind` its owner asks for on the page (see
/// [`crate::agent::Agent::try_new_work`]). While a restart waits, it is refused with an answer
/// the page tells apart from a failure (see [`restarting`]).
fn new_work(
    agent: &crate::agent::Agent,
    kind: crate::agent::WorkKind,
) -> Result<crate::agent::Work, ApiError> {
    agent.try_new_work(kind).map_err(|error| {
        if error.is::<crate::agent::Restarting>() {
            restarting(&error)
        } else {
            bad_request(error)
        }
    })
}

/// A request refused because the agent restarts in a moment (see
/// [`crate::agent::Restarting`]), as the page tells it apart from a failure: 503, `restarting`,
/// and words that say to ask again once the agent is back (#1800).
fn restarting(error: &anyhow::Error) -> ApiError {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({ "error": error.to_string(), "restarting": true })),
    )
}

/// The number the events of a UI server that starts now count on from: a thousand for each
/// millisecond since 1970, so an agent that restarts numbers its events past the last one a
/// page heard from it before, and the page reads its state again as its stream opens (#3182).
fn first_event_seq(ms: u64) -> u64 {
    ms.checked_mul(1000).unwrap_or(u64::MAX / 2)
}

impl Shared {
    /// Sends `msg` to the open pages. An `ops` event also means the health dashboard's state
    /// changed, and `invites`, `workers`, `limits` and `tools` events that Get started's may
    /// have (a peer joined, a sign-in, a folder shared): they are worked out again (#3180), and
    /// the pages hear once more if that changes them.
    fn send(&self, msg: Value) {
        let kind = msg["type"].as_str();
        if kind == Some("tools") || (kind == Some("factory") && msg.get("progress").is_none()) {
            self.skills.changed();
        }
        match kind {
            Some("me" | "workers" | "tools") => {
                self.workers.changed();
            }
            Some("peers") if self.info.workers.is_some() => {
                self.workers.changed();
            }
            _ => {}
        }
        match kind {
            Some("ops") => {
                self.ops.changed();
            }
            Some("invites" | "workers" | "limits" | "tools") => {
                self.start.changed();
            }
            _ => {}
        }
        self.publish(msg);
    }

    /// Publishes without invalidating the cache that sent the notification.
    fn publish(&self, mut msg: Value) {
        // Sequence assignment and publication must happen in the same order.
        let mut seq = self.event_seq.lock().unwrap();
        *seq += 1;
        msg["seq"] = json!(*seq);
        let _ = self.tx.send(msg.to_string());
        // The page's watermark covers every published event, not just task changes.
        self.page_event();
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
        self.push_feed_at(item, self.clock.ms());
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
        let version = {
            let mut feed = self.feed.lock().unwrap();
            feed::push(&mut feed, &self.feed_changes, item.clone())
        };
        self.send(json!({ "type": "feed", "item": item, "version": version }));
    }

    fn system(&self, level: &str, text: impl Into<String>) {
        self.push_feed(json!({ "kind": "system", "level": level, "text": text.into() }));
    }

    /// The peers on the live allowlist by their real names, with the names the owner shows
    /// them by (#1890, see [`crate::peer_names`]).
    fn shown_names(&self) -> crate::peer_names::Names {
        let real = self.agent.trusted().peers.into_iter().map(|p| p.name);
        crate::peer_names::Names::new(real, &self.peer_names.lock().unwrap())
    }

    /// The saved peer settings: the CLI changes them without reloading the live allowlist.
    fn saved_trust(&self) -> crate::trust::TrustStore {
        self.info.profile.trust().unwrap_or_else(|error| {
            eprintln!("could not read saved peer settings, using the live allowlist: {error:#}");
            self.agent.trusted()
        })
    }

    fn peer_listing(&self, saved: &crate::trust::TrustStore) -> PeerListing {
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
            used: self.agent.trusted(),
            squads: self.squads.lock().unwrap().clone(),
            usage_stamp: (
                std::fs::metadata(self.info.profile.peer_usage_path())
                    .and_then(|meta| meta.modified())
                    .ok(),
                crate::peer_usage::day_key(self.clock.today()),
            ),
        }
    }

    fn peers_json(&self, listing: &PeerListing) -> Value {
        let peers = self.agent.peers();
        let exact_effort = self.agent.exact_effort_peers();
        let chat_context = self.agent.chat_context_peers();
        let chat_workiq = self.agent.chat_workiq_peers();
        let check_runs = self.agent.check_run_peers();
        let repo_links = self.agent.repo_link_peers();
        let upgrade_waits = self.agent.upgrade_waits();
        let judged = self.agent.judged_offers();
        let reviewing = judged.usable();
        // What each peer's work keeps on disk and its last cleanup (#1614).
        let housekeeping = self.agent.peer_housekeeping();
        // The tools each peer's models' shell needs, as its sandbox starts them (#4895).
        let tools = self.agent.peer_tools();
        // The names the owner shows peers by, and those their owners are read by (#1890).
        let names = self.shown_names();
        let display_names = self.agent.peer_display_names();
        // The plan conventions of the linked repositories, as the plan check reads them: each
        // folder of theirs gets its defaults from them (#2551).
        let conventions = crate::plan::conventions::Linked::of(&self.info.profile, None);
        let ci = crate::toolchain::CiHistory::for_display(&self.info.profile);
        let mut peers_json: Vec<Value> = peers
            .iter()
            .map(|p| {
                let rust = ci.peer(&p.shares);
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
                // list, enterprise boundary, no write access), in its words (#1205); after a
                // failure that passes in a moment, when its agent asks GitHub again (#1600).
                let github_warnings: Vec<Value> = p
                    .shares
                    .iter()
                    .filter_map(|s| {
                        let check = s.github_check.as_ref()?;
                        Some(json!({
                            "share": s.name,
                            "text": check.warning()?,
                            "policy": check.policy,
                            "again_at_ms": check.again_at_ms,
                        }))
                    })
                    .collect();
                // The upgrade request it accepted and hasn't finished: since when (`since`, Unix
                // seconds, kept across this boss's restart), whether it drains (no new squad or
                // #any steps) with the number still running, and what holds it (#2898): this
                // boss's steps it runs and its pull request steps' rounds in progress there.
                let upgrade_wait = upgrade_waits.get(&p.id).map(|wait| {
                    json!({
                        "version": wait.version,
                        "since": wait.since,
                        "since_ms": wait.since.saturating_mul(1000),
                        "draining": wait.draining,
                        "rounds_drain": wait.rounds,
                        "now": wait.now,
                        "installing": wait.installing,
                        "steps_left": if wait.draining { wait.running } else { self.agent.pending_steps_to(p.id) },
                        "holds": wait.holds,
                    })
                });
                // The models its providers refused when this agent's tasks started there
                // (#1963): since when, in their words, and what to check, until it runs each
                // again. A provider's failed sign-in is in `sign_in_warnings` instead.
                let model_warnings: Vec<Value> = p
                    .refusals
                    .iter()
                    .filter(|refusal| !refusal.sign_in)
                    .map(|refusal| {
                        json!({
                            "provider": refusal.provider,
                            "model": refusal.model(),
                            "since_ms": refusal.at.saturating_mul(1000),
                            "said": refusal.said,
                            "skipped_until_ms": refusal.until.saturating_mul(1000),
                            "text": refusal.warning(&p.name),
                        })
                    })
                    .collect();
                let mut peer = json!({
                    "id": p.id.to_string(),
                    "short": p.id.fmt_short().to_string(),
                    "name": p.name,
                    // The name the owner shows it by (null: its real name, `name`), and the
                    // name its owner said they are read by (null: they said none) (#1890).
                    "shown_as": names.shown_as(&p.name),
                    "display_name": display_names.get(&p.id),
                    "version": p.version,
                    "rustc": rust.rustc,
                    "rustc_behind": rust.rustc_behind,
                    "rust_toolchains": rust_toolchains_json(&p.name, &rust),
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
                    // A new repository can be linked on it (From an idea's A new repository):
                    // it is a digital worker of this profile, or it links one for this agent.
                    "new_repo": p.owner.as_deref() == Some(self.info.profile.name.as_str())
                        || (repo_links.contains(&p.id) && p.can_control),
                    "capabilities": p.capabilities,
                    "owner": p.owner,
                    "role": p.role,
                    // For a deployed factory agent: the release it runs (name@version).
                    "agent": p.agent,
                    // Its folders, each with its repository's plan conventions' defaults.
                    "shares": folder_defaults::peer_shares_json(&p.shares, &conventions),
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
                    // What its work keeps on disk (its worktrees, their build caches, its task
                    // branches and the model's session logs) and its last cleanup: when, and
                    // what it removed, in numbers (#1614). None from older agents.
                    "housekeeping": housekeeping.get(&p.id),
                    "mine": self.agent.pending_to(p.id),
                    // This agent's tasks waiting in its queue for a slot, in the order they
                    // start, each with its place there and the plan step it is (#1839).
                    "queue": self.agent.queue_at(&p.id),
                    // Its providers' default models and the ones tasks may ask for, and
                    // the models its accounts offer that they may (with their efforts).
                    "models": p.models,
                    "offers": p.offers,
                    "model_warnings": model_warnings,
                });
                // The providers whose sign-in failed there (#4476).
                peer["sign_in_warnings"] = json!(peers::sign_in_warnings(p));
                // Whether it can review what it offers to, or the step that is missing (#4770).
                peer["review_offers"] = json!(peers::review_offers(&judged, &p.id));
                // The tools its models' shell needs, a line each: whether it is OK, its version,
                // whether Proofkin brought it with its size, is bringing it or couldn't, why it
                // is missing and what helps (#4895). None from older agents, and only PowerShell 7
                // while it withholds its machine's readings.
                peer["tools"] = json!(tools.get(&p.id));
                // Pinned steps still wait during a restart or retry, after the request ends.
                let waiting = self.agent.steps_waiting_for_upgrade(&p.name);
                if !waiting.is_empty() {
                    peer["waiting_for_upgrade"] = json!(waiting);
                }
                peer
            })
            .collect();
        let allowlist = self.agent.trusted();
        let owners = crate::trust::Own::of(&self.info.profile);
        // What each peer's tasks used of this agent's accounts, and its caps (#1212).
        let usage = crate::peer_usage::Ledger::load(&self.info.profile.peer_usage_path())
            .unwrap_or_default();
        let today = self.clock.today();
        // The times each peer is usually away, as this agent learned them (#1943).
        let absences = self.agent.usual_absences();
        let now = self.clock.secs();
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
                let seen = self.agent.last_seen(&t.id);
                json!({
                    "id": t.id.to_string(),
                    "short": t.id.fmt_short().to_string(),
                    "name": t.name,
                    "shown_as": names.shown_as(&t.name),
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
                    // Whether it is the owner's own by the one rule (#1325), or another
                    // person's peer: its avatar's mark says which (#1816).
                    "own_peer": allowlist.owns(&owners, &t.id),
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
                    "away_since_ms": self.agent.away_since(&t.id).map(|s| s.saturating_mul(1000)),
                    // The machine it last reported (as a connected peer's `machine.id`) and when
                    // it was last connected (#4448), kept while it is offline and over a restart:
                    // while it is connected, when it connected. Both null for one never seen.
                    "machine_id": seen.machine,
                    "last_connected_ms": seen.connected.map(|s| s.saturating_mul(1000)),
                    // Another person's machine, which gets least privilege by default.
                    "other_person": allowlist.is_other_person(&t.id),
                    // Where each of its grants comes from: its default for its kind of peer,
                    // or set for it, with the default its Reset gives it (#2622).
                    "origins": crate::overrides::peer_origins(
                        &t,
                        allowlist.is_other_person(&t.id),
                        listing.upgrade_grants.contains(&t.id),
                        listing.control_grants.contains(&t.id),
                    ),
                    // Another person's peer the owner shares this machine's readings with.
                    "machine_readings": allowlist.machine_readings.contains(&t.id),
                    // Whether the owner's chat follow-ups to it carry the turns of their
                    // conversation it answered (#2061): on unless the owner turned it off.
                    "follow_ups": allowlist.follow_ups_carry_turns(&t.id),
                    // When it is usually away, learned from when it connected and went away
                    // (#1943): each with its times in this machine's time zone (`start_minute`,
                    // `end_minute`), `text` ("away 00:20–06:00 daily"), on how many `days` `of`
                    // those watched, and its next `next_start_ms` and `next_end_ms`.
                    "usual_absences": absences
                        .get(&t.id.to_string())
                        .map(|absences| {
                            absences
                                .iter()
                                .map(|absence| absence.shown(now, &chrono::Local))
                                .collect::<Vec<Value>>()
                        })
                        .unwrap_or_default(),
                })
            })
            .collect();
        let saved = self.squads.lock().unwrap();
        let mut times = self.check_times.lock().unwrap();
        let history = times.now(&self.info.profile.runs_dir(), now);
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
            entry["capacity_proposal"] = self.capacity.shown(&peer.name, &peers);
            // What its hello last told of its machine (#2311, #886): whether it is
            // company-managed (`management`: managed or personal) and the Microsoft Dev Box it
            // is (`dev_center`, `project`, `name`), each with how it knows (`source`: found on
            // the machine, or set by its owner). Null when it told neither: unknown, with no
            // Dev Box, as an older peer.
            let told = allowlist.devices.get(&peer.id.to_string());
            entry["device"] = json!(told.and_then(|facts| facts.device));
            entry["devbox"] = json!(told.and_then(|facts| facts.devbox.as_ref()));
        }
        let listed = |members: &[&str]| -> Vec<Value> {
            members
                .iter()
                .map(|&m| {
                    let mut member =
                        json!({ "name": m, "online": peers.iter().any(|p| p.name == m) });
                    if let Some(shown) = names.shown_as(m) {
                        member["shown_as"] = json!(shown);
                    }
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
            // Every peer the owner shows by another name, real name → shown-as name (#1890):
            // wherever the page names a peer by its real name (tasks, plans, the feed, Move
            // to…), it shows this name, with the real one in its tooltip.
            "peer_names": names.all(),
            "projects": self.projects_json(&peers),
        })
    }

    fn broadcast_peers(&self) {
        self.publish_peers(false);
    }

    /// The profile's projects (see [`listed_projects`]), each with its `documents_problem` when
    /// none of its repositories' documents can be read (see [`documents::documents_problem`]).
    fn projects_json(&self, peers: &[PeerInfo]) -> Value {
        let profile = &self.profile_now();
        let store =
            crate::project::ProjectStore::load(&profile.projects_path()).unwrap_or_default();
        let mut listed = listed_projects(&store.projects, peers, |project| {
            crate::tracker::project_tracked_in(profile, project, peers)
        });
        for (i, project) in store.projects.iter().enumerate() {
            if let Some(problem) = documents::documents_problem(profile, project, peers) {
                listed[i]["documents_problem"] = json!(problem);
            }
        }
        listed
    }

    /// An evidence run was saved: pages list it, and the Squads card says again how long
    /// the members' checks take.
    fn runs_changed(&self) {
        self.run_lists.changed();
        // A plan that waits for a run's work looks at it again.
        self.changed.notify_waiters();
        self.check_times.lock().unwrap().read = None;
        self.send(json!({ "type": "runs" }));
        self.broadcast_peers();
    }

    /// The run links, the pending automatic resumes (see [`RunLists`]), as `profile`'s
    /// settings now leave them, and the runs a later plan superseded (see [`superseded_list`]).
    fn run_lists(&self, profile: &Profile) -> (Value, Value, Value) {
        let lists = self.run_lists.now(profile);
        let auto_resumes = if profile.config.auto_resume_off {
            json!([])
        } else {
            json!(lists.auto_resumes)
        };
        (json!(lists.links), auto_resumes, json!(lists.superseded))
    }

    /// The saved runs among `runs`, in order and once each, from the runs index as
    /// [`Shared::run_lists`] reads it. A failed or cancelled step offers Try again only when its
    /// run is saved, and the page reads the saved runs a page at a time (#3505).
    fn saved_runs<'a>(&self, profile: &Profile, runs: impl IntoIterator<Item = &'a str>) -> Value {
        let lists = self.run_lists.now(profile);
        let saved: BTreeSet<&str> = runs
            .into_iter()
            .filter(|id| lists.saved.contains(*id))
            .collect();
        json!(saved)
    }

    /// The runs of the tasks [`Shared::saved_runs`] is asked about: the failed or cancelled
    /// ones', whose cards offer to resume them.
    fn stopped_task_runs(tasks: &[TaskView]) -> BTreeSet<String> {
        tasks
            .iter()
            .filter(|t| matches!(t.status, "failed" | "cancelled"))
            .filter_map(|t| t.run.clone())
            .collect()
    }

    fn publish_peers(&self, changed_only: bool) {
        let mut listed = self.listed_peers.lock().unwrap();
        let listing = self.peer_listing(&self.saved_trust());
        if changed_only && *listed == listing {
            return;
        }
        let pruned =
            listing.prune_ignored_refusals(&mut self.feed.lock().unwrap(), &self.feed_changes);
        if let Some(event) = pruned {
            self.send(event);
        }
        let mut msg = self.peers_json(&listing);
        msg["type"] = json!("peers");
        // The last hour of each peer's machine, by machine ID, oldest first: the page draws it
        // from these events only, so `GET /api/state` leaves it out (#3182).
        msg["machine_history"] = json!(self.agent.machine_history());
        msg["now_ms"] = json!(self.clock.ms());
        self.send(msg);
        *listed = listing;
    }

    /// This agent changed (e.g. its models): pages show it again.
    fn broadcast_me(&self) {
        self.send(json!({ "type": "me", "me": self.me_json() }));
    }

    /// Get started's steps may have changed (a GitHub sign-in, or a folder linked, shared or
    /// unlinked): the Start page, while it is shown, reads them again (GET /api/start).
    fn start_changed(&self) {
        self.start.changed();
        self.workers.changed();
    }

    /// The owner's name changed (#1890): its peers read the new one from now on, and pages
    /// show it.
    fn owner_name_changed(&self) {
        self.agent
            .set_display_name(self.profile_now().chosen_name());
        self.broadcast_me();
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
            // The name its owner gave themselves, which the header and the feed show for them
            // (null: they gave none, and read as `name`); `profile` stays its identity (#1890).
            "display_name": self.profile_now().chosen_name(),
            "id": self.agent.id().to_string(),
            "boss": self.agent.owner_id().map(|id| id.to_string()),
            // The machine it runs on, as it reports it to its peers: the page marks the agents
            // that share it (#1816).
            "machine": self.agent.machine_id(),
            "can_invite": self.can_invite,
            "short": self.agent.id().fmt_short().to_string(),
            "profile": self.info.profile.name,
            "version": env!("CARGO_PKG_VERSION"),
            "network": match self.info.network { Network::Internet => "internet", Network::Local => "local" },
            "relay": addr.relay_urls().next().map(|u| u.to_string()),
            "serving": self.info.serving,
            "paused": self.agent.paused(),
            "standby": self.agent.standby(),
            // A restart its owner asked for that waits for it to be idle, and for what (#1800).
            "restart": self.agent.restart_wait().map(|wait| json!({
                "version": wait.version,
                "waits_for": wait.waits_for,
                "text": wait.text(),
            })),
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
            "shares": self.shares_json(),
            "ticket": ticket,
            "ui_hosts": self.ui_hosts(),
            "ui_hosts_link_only": self.ui_hosts_link_only(),
            "ui_github_app": self.ui_github_app(),
        })
    }

    /// This agent's shared folders, each with what it can preview ("prototype" or
    /// "review pack"), if anything. None while it doesn't serve.
    fn shares_json(&self) -> Value {
        if !self.info.serving {
            return json!([]);
        }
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
                    // Whether its repository keeps plan conventions, for Get started's Set up
                    // more and the folder's line in Settings; a file left out says why, as does
                    // each key left out of one it keeps. Those it keeps give the folder's
                    // defaults (#2551).
                    let read = crate::plan::conventions::Conventions::read(&repo.path);
                    if let Ok(Some(conventions)) = &read {
                        v["conventions"] = folder_defaults::conventions_json(conventions);
                    }
                    v["plan_conventions"] = match read {
                        Ok(Some(found)) if !found.skipped.is_empty() => {
                            let skipped: Vec<&str> = found
                                .skipped
                                .values()
                                .map(|note| note.strip_prefix("plan conventions: ").unwrap_or(note))
                                .collect();
                            json!({ "kept": true, "skipped": skipped })
                        }
                        Ok(found) => json!({ "kept": found.is_some() }),
                        Err(e) => json!({ "kept": false, "error": format!("{e:#}") }),
                    };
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

    /// Adds and publishes a task, letting the oldest finished ones go, with their images.
    fn add_task(&self, view: &TaskView) {
        self.add_tasks(std::slice::from_ref(view));
    }

    /// Add a resumed plan together: its first steps may all be done, but the plan isn't.
    fn add_tasks(&self, views: &[TaskView]) {
        let gone = {
            let mut tasks = self.tasks.lock().unwrap();
            tasks.extend_from_slice(views);
            let gone = prune_tasks(&mut tasks, TASK_LIMIT);
            for view in views {
                self.send(json!({ "type": "task", "task": view }));
            }
            gone
        };
        forget_images(&self.info.profile.task_images(), &gone);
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
        let plan_run = PlanRunView::starting(self.clock.ms(), &[]);
        for step in steps {
            let id = self.next_task_id.fetch_add(1, Ordering::Relaxed);
            ids.insert(step.id.clone(), id);
            let mut view = step_view_at(id, plan_id, step, None, self.clock.ms());
            view.for_peer = Some(from.to_owned());
            view.plan_run = plan_run.clone();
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
        let ended = self.clock.ms();
        for id in ids.values() {
            self.update_task(*id, |t| {
                if !t.finished() {
                    t.status = "cancelled";
                    t.output = Some(format!("The team run stopped: {from}'s team step {verb}."));
                    t.finished_ms = Some(ended);
                    t.progress = None;
                    t.clear_review();
                }
                t.run = Some(run.clone());
                t.plan_run.ended_ms = Some(ended);
            });
        }
        self.runs_changed();
    }

    /// Saves only this edit, then applies it live in the same order as other UI edits. The
    /// settings history records it as the owner's, made in the web UI.
    fn edit_trust<T>(
        &self,
        change: impl FnOnce(&mut TrustStore) -> Result<T>,
        apply: impl FnOnce(&Agent, &T),
    ) -> Result<T> {
        let _edit = self.agent.trust_edit();
        let origin = crate::settings_history::Origin::web_ui();
        let (changed, _) = self.info.profile.update_trust_from(&origin, change)?;
        apply(&self.agent, &changed);
        // Get started's machines step lists the allowlist's workers.
        self.start.changed();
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
    #[cfg(feature = "test-peers")]
    let fixture_ms = crate::test_peers::FIXTURE_MS.get().copied();
    #[cfg(not(feature = "test-peers"))]
    let fixture_ms = None;
    start_inner(
        agent, events, info, executor, bind, None, invites, fixture_ms,
    )
    .await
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
    start_inner(agent, events, info, executor, bind, work, None, None).await
}

/// The performance fixture's loopback UI, with its clock at `now_ms`. The clock applies to
/// this UI only, not to the process.
#[doc(hidden)]
pub async fn start_for_fixture(
    agent: Agent,
    events: mpsc::UnboundedReceiver<Event>,
    info: UiInfo,
    executor: Option<Arc<dyn Executor>>,
    now_ms: u64,
) -> Result<UiServer> {
    let bind = SocketAddr::from(([127, 0, 0, 1], 0));
    start_inner(
        agent,
        events,
        info,
        executor,
        bind,
        None,
        None,
        Some(now_ms),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn start_inner(
    agent: Agent,
    mut events: mpsc::UnboundedReceiver<Event>,
    info: UiInfo,
    executor: Option<Arc<dyn Executor>>,
    bind: SocketAddr,
    work: Option<Arc<dyn crate::workiq::context::WorkContext>>,
    mut invites: Option<mpsc::Receiver<crate::invite::Activity>>,
    fixture_ms: Option<u64>,
) -> Result<UiServer> {
    // The profile name is inserted as plain text in the expired-link banner.
    validate_name(&info.profile.name)?;
    let token = data_encoding::HEXLOWER.encode(&iroh::SecretKey::generate().to_bytes()[..16]);
    let (tx, _) = broadcast::channel(256);
    if info.profile.squads_path().is_file()
        && let Err(error) = agent.take_saved_squads(&info.profile, None)
    {
        eprintln!("could not read the saved squads: {error:#}");
    }
    let squads = agent.live_squads();
    let clock = clock::Clock::new(fixture_ms, agent.loopback_only(), bind);
    let (mut tasks, mut stopped, kept_id) = load_tasks(&info.profile.tasks_path(), clock);
    // The images of tasks that weren't kept across the restart went with them.
    forget_images_of_others(&info.profile.task_images(), &tasks);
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
    let reviews = capacity::Reviews::load(info.profile.dir.join(capacity::DISMISSALS_FILE));
    let peer_names = Mutex::new(info.profile.reload().map_or_else(
        |_| info.profile.config.peer_names.clone(),
        |p| p.config.peer_names,
    ));
    let github_kept = github::github_cache(&info.profile).with_clock(clock);
    let tracker_kept = github::tracker_cache(&info.profile).with_clock(clock);
    let repo_accounts = repo_settings::kept(&info.profile).with_clock(clock);
    let runs_index = crate::runs::index::RunIndex::open(&info.profile.runs_dir());
    {
        // Read once, off the server's workers, so the first page doesn't wait for it.
        let index = runs_index.clone();
        let built = tokio::task::spawn_blocking(move || index.build());
        if tasks.iter().any(kept_tasks::legacy_carry) {
            built.await?;
            kept_tasks::restore_origins(&mut tasks, &runs_index.snapshot());
        }
    }
    let start_steps = start::kept(info.profile.clone()).with_clock(clock);
    let skills = playbooks::kept_skills(info.profile.clone())
        .with_clock(clock)
        .with_publication();
    // Where the collections the page keeps in step keep their versions across restarts (#3181).
    let versions_dir = info.profile.dir.join("collection-versions");
    let version = clock.millis();
    let shared = Arc::new_cyclic(|me| Shared {
        agent,
        clock,
        lessons: repo_lessons::Schedule::new(),
        listed_peers: Mutex::default(),
        can_invite: invites.is_some() && info.profile.config.owner.is_none(),
        info,
        executor,
        token: token.clone(),
        port: AtomicU16::new(0),
        feed: Mutex::new(VecDeque::new()),
        next_feed_id: AtomicU64::new(1),
        feed_changes: versioned::Collection::at("feed", version),
        peer_names,
        private_chat: Mutex::default(),
        workiq_chat: Arc::default(),
        people_search: Default::default(),
        channel_check: Default::default(),
        chats: chats::Chats::default(),
        standin_versions: standin_versions::Versions::kept_in(&versions_dir, version),
        tasks: Mutex::new(tasks),
        page_state: live::kept(me.clone(), &versions_dir, version)
            .with_clock(clock)
            .with_publication(),
        page_watchers: Default::default(),
        skills,
        workers: workers::kept(me.clone())
            .with_clock(clock)
            .with_publication(),
        cleared: Mutex::default(),
        squads,
        running: Mutex::new(HashMap::new()),
        plans: Mutex::default(),
        run_retries: Mutex::default(),
        ending: crate::plan::waits::Ending::default(),
        settling: crate::plan::waits::Ending::default(),
        starting: Mutex::default(),
        line: crate::plan::Line::default(),
        next_task_id: AtomicU64::new(next_task_id),
        tx,
        event_seq: Mutex::new(first_event_seq(version)),
        previews: crate::preview::Previews::default(),
        scheduler: std::sync::OnceLock::new(),
        staging: tools::Staging::default(),
        changed: tokio::sync::Notify::new(),
        unsaved: tokio::sync::Notify::new(),
        connect: connect::Connect::default(),
        team_runs: Mutex::new(HashMap::new()),
        fixed_port: bind.port() != 0,
        listens_wide: !bind.ip().is_loopback(),
        listens_on: bind.ip(),
        work,
        gh: crate::gh_auth::Flows::new(Arc::new(crate::gh_auth::GhCli::new())),
        resume_start: Mutex::new(()),
        auto_resumes: std::sync::OnceLock::new(),
        evaluations: Mutex::new(HashMap::new()),
        check_times: Mutex::new(CheckTimes::default()),
        run_lists: RunLists::new(runs_index.clone()),
        runs_index,
        ui_hosts: Mutex::new(ui_hosts),
        auth,
        github_sign_ins: github_sign_in::SignIns::default(),
        proxy_refusals: Mutex::new(HashSet::new()),
        develop: develop::Leads::default(),
        chat_recall: chat_recall::Sessions::default(),
        tunnel: tunnel::Tunnel::new(),
        ops: ops::kept(me.clone()).with_clock(clock),
        start: start_steps,
        ideas,
        capacity: reviews,
        kept_clones: crate::github::clones::Notices::default(),
        drafts: crate::plan_draft::running::Drafts::default(),
        board_adds: crate::tracker::BoardAdds::default(),
        github_state: github_kept,
        github_asked: Mutex::default(),
        tracker_state: tracker_kept,
        suggestions: Default::default(),
        repo_accounts,
        release_cards: Mutex::default(),
        backlog_needs_you: Mutex::default(),
        lessons_need_you: Mutex::default(),
        inbox_changes: inbox_changes::InboxChanges::new(Some(&versions_dir), version),
    });
    let history = shared.agent.upgrade_activity();
    let last_upgrade_event = history.last().map_or(0, |event| event.sequence);
    for event in history {
        shared.upgrade_feed(event);
    }
    let retries = automatic_resumes(&shared);
    let _ = shared.auto_resumes.set(retries.clone());
    watch_keep_awake(&shared);
    // Before the plans resume, so their steps' places in line show from the start (#1839).
    plan_priority::watch_line(&shared);
    // Plan runs the agent stopped in the middle of go on: their tasks aren't cancelled.
    let resumed = resume_plans(&shared);
    stopped.steps = stopped.steps.saturating_sub(resumed.tasks);
    retries.restore();
    queued_resume::restore(&shared);
    queued_resume::follow_setting(&shared);
    let stopped_note = stopped.note();
    if let Some(note) = &stopped_note {
        shared.system("warn", note.clone());
        // Kept as cancelled from now on.
        shared.unsaved.notify_one();
    }
    keep_tasks(&shared);
    // The scheduled runs that went on hold their schedules before any is due again.
    start_scheduler(&shared, resumed.scheduled, resumed.lost);
    // After the plans resumed: a flow's running plan is one of them.
    ideas::resume(&shared);
    settle_tracked_runs(&shared);
    repo_lessons::watch(&shared);
    // The linked repositories' Dependabot and Renovate pull requests their owner lets the boss
    // take over (#2529).
    repo_deps::watch(&shared);
    develop::follow::resume(&shared);
    // The session keeping watch goes on, told what happened while the agent was stopped.
    develop::watch::start(&shared, stopped_note.as_deref());
    develop::after::watch(&shared);
    develop::kept::watch(&shared);
    // What the `#N` the lead sessions mention are, as their views ask (#2332).
    develop::mentions::watch(&shared);
    // The open P0 issues of the linked repositories, and the priority labels of the issues of
    // the plans that wait or run (#1879).
    fix_main::start(&shared);
    backlog::start(&shared);
    release_flow::start(&shared);
    // The plans the owner's Inbox handlers propose are drafted and started here.
    inbox::serve_plans(&shared);
    // The open pages hear of each change to the Inbox's requests, wherever it was made.
    inbox_changes::watch(&shared);
    chats::watch(&shared);
    standin_versions::watch(&shared);
    watch_workers(&shared);
    capacity::watch(&shared);
    keep_clones_current(&shared);
    releases::start(&shared);
    // So the first resume preview after a restart doesn't wait for it (#4298).
    let previews = shared.clone();
    tokio::task::spawn_blocking(move || runs::prepare_previews(&previews));

    let pump = shared.clone();
    let mut connected_seen = approval_messages::connections(&shared, &shared.profile_now()).ok();
    tokio::spawn(async move {
        // A CLI edit doesn't emit an agent event. Refresh the settings it changes
        // on open pages.
        let mut peer_settings = tokio::time::interval(Duration::from_secs(1));
        peer_settings.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let approval_file = ApprovalMessages::path(&pump.info.profile);
        let refusals_file = crate::workiq::channel_refusals::path(&pump.info.profile);
        let sent_file = (pump.info.profile.dir).join(crate::approval_messages::outbox::FILE);
        let mails_file = (pump.info.profile.dir).join(crate::approval_messages::outbox::MAILS_FILE);
        let unreminded_file =
            (pump.info.profile.dir).join(crate::approval_messages::outbox::UNREMINDED_FILE);
        let unreminded_mails_file =
            (pump.info.profile.dir).join(crate::approval_messages::outbox::UNREMINDED_MAILS_FILE);
        let people_file = crate::approval_messages::people::People::path(&pump.info.profile);
        let stamps = move || {
            (
                standin_versions::stamp(&people_file),
                standin_versions::stamp(&approval_file),
                standin_versions::stamp(&refusals_file),
                standin_versions::stamp(&sent_file),
                standin_versions::stamp(&mails_file),
                standin_versions::stamp(&unreminded_file),
                standin_versions::stamp(&unreminded_mails_file),
            )
        };
        let mut approval_seen = stamps();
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
                    // It may wait for the peers' lock. On a runtime thread, that would hold up
                    // the timers and requests of everyone else, such as a state read's limit.
                    let s = pump.clone();
                    let stamps = stamps.clone();
                    let looked = tokio::task::spawn_blocking(move || {
                        s.publish_peers(true);
                        s.refresh_ui_hosts();
                        // Only while a page is open, as it reads each worker's profile. A change
                        // meanwhile is found once one is.
                        let connected = (s.tx.receiver_count() > 0)
                            .then(|| approval_messages::connections(&s, &s.profile_now()).ok());
                        (stamps(), connected)
                    });
                    match looked.await {
                        // Saved in a page, by a restore or by the CLI (#4783), or a channel's
                        // check was refused or posts again, or a message was sent, or who a code
                        // owner is changed, or a repository was connected or disconnected, or a
                        // peer that may have one came or went.
                        Ok((files, connected)) => {
                            let connected = connected.unwrap_or_else(|| connected_seen.clone());
                            if files != approval_seen || connected != connected_seen {
                                approval_seen = files;
                                connected_seen = connected;
                                pump.send(json!({ "type": "approval-messages" }));
                            }
                        }
                        Err(error) => {
                            eprintln!("could not look for changed peer settings: {error}");
                        }
                    }
                    continue;
                }
            };
            let Some(event) = event else { break };
            match event {
                Event::PeerConnected { name, id } => {
                    pump.system("join", format!("{name} connected"));
                    pump.broadcast_peers();
                    // Live checks may wait for this peer to run a new release.
                    develop::after::soon(&pump);
                    // A lessons repair round it kept running for this agent's restart (#2848).
                    repo_lessons::peer_connected(&pump, id);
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
                // gives can't look like another peer's. With the name the owner shows it by,
                // and the one its owner is read by, if any (#1890).
                Event::Chat { from, text, peer } => {
                    let shown_as = pump.shown_names().shown_as(&from).map(str::to_owned);
                    let display_name = pump.agent.peer_display_names().remove(&peer);
                    pump.push_feed(json!({
                        "kind": "chat", "from": from, "from_id": peer.to_string(), "text": text,
                        "self": false, "shown_as": shown_as, "display_name": display_name,
                    }))
                }
                Event::PrivateChat(message) => chat::received(&pump, message),
                Event::PeerBusy { .. }
                | Event::PeerModels { .. }
                | Event::PeerName { .. }
                | Event::PeerShares { .. } => pump.broadcast_peers(),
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
                        // A refused upgrade wakes the session keeping watch (#1814).
                        let warned = activity
                            .warn
                            .then(|| (activity.text.clone(), format!("upgrade:{}", activity.at)));
                        pump.upgrade_feed(activity);
                        if let Some((text, key)) = warned {
                            develop::follow::feed_warned(
                                &pump,
                                crate::develop::EventKind::UpgradeRefused,
                                &text,
                                Some(key),
                            );
                        }
                    }
                    pump.broadcast_peers();
                }
                Event::RestartWait { wait, begun } => {
                    if let Some(wait) = wait.filter(|_| begun) {
                        pump.system("info", wait.text());
                    }
                    pump.broadcast_me();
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
                Event::UsageCapReached { text, .. }
                | Event::GithubRateLow { text }
                | Event::PullRequestNotice { text } => {
                    pump.system("warn", text);
                }
                Event::LostStep { warn, text } => {
                    pump.system(if warn { "warn" } else { "info" }, text);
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
                Event::PeersCountedOwn { text } | Event::PeerSignIn { text } => {
                    pump.system("warn", text);
                    pump.broadcast_peers();
                }
            }
        }
    });

    // A message's images make its request larger than a request's default limit.
    let message_limit = || DefaultBodyLimit::max(crate::images::MAX_MESSAGE_REQUEST);
    // And its documents (#1840) larger still, in the boxes that take them.
    let attached_limit = || DefaultBodyLimit::max(crate::attachments::MAX_MESSAGE_REQUEST);
    // For a topic whose name has a `/{id}` route under it, which would take its `/from`.
    let topic_from = |topic: &'static str| {
        let save = move |state: State<AppState>, request: Request| {
            knowledge::save_topic_from(state, Path(topic.to_owned()), request)
        };
        post(save)
    };
    let api = Router::new()
        .route("/api/state", get(state))
        .route("/api/feed", get(feed::list))
        .route("/api/events", get(events_stream))
        .route("/api/chat", post(chat::public))
        .route("/api/chat/ask", post(chat::ask).layer(attached_limit()))
        .route("/api/chat/context-preview", post(chat::context_preview))
        .route("/api/private-chat", get(chat::history).post(chat::private))
        .route("/api/private-chat/events", get(chat::events))
        // The owner's kept chat conversations (#1744): never a peer's to list, read or search.
        .route("/api/chat/conversations", get(chats::list))
        .route(
            "/api/chat/conversations/{id}",
            get(chats::get).delete(chats::delete),
        )
        .route(
            "/api/chat/conversations/{id}/undelete",
            post(chats::undelete),
        )
        .route("/api/chat/conversations/{id}/title", post(chats::rename))
        .route("/api/chat/conversations/{id}/pin", post(chats::pin))
        .route(
            "/api/chat/conversations/{id}/archive",
            post(chats::set_archived),
        )
        // The owner edits or deletes a message (#2065): its working memory is rebuilt after.
        .route(
            "/api/chat/conversations/{id}/messages/{message}",
            post(chats::edit_message).delete(chats::delete_message),
        )
        .route(
            "/api/chat/conversations/{id}/messages/{message}/images/{at}",
            get(chats::image),
        )
        // Each answer's receipt (#2064): what its question's context used and withheld.
        .route(
            "/api/chat/conversations/{id}/receipts/{answer}",
            get(chats::receipt),
        )
        // What a conversation's working memory holds (#2067), for the owner alone to see, edit,
        // pin, forget, restore and keep its items, and mark an answer as a correction.
        .route(
            "/api/chat/conversations/{id}/memory",
            get(chat_memory::panel),
        )
        .route(
            "/api/chat/conversations/{id}/memory/items/{item}",
            post(chat_memory::edit),
        )
        .route(
            "/api/chat/conversations/{id}/memory/items/{item}/pin",
            post(chat_memory::pin),
        )
        .route(
            "/api/chat/conversations/{id}/memory/items/{item}/forget",
            post(chat_memory::forget),
        )
        .route(
            "/api/chat/conversations/{id}/memory/items/{item}/keep",
            post(chat_memory::keep),
        )
        .route(
            "/api/chat/conversations/{id}/messages/{message}/correction",
            post(chat_memory::correction),
        )
        // The next steps an answer offers in Microsoft 365 (#1745): the owner's to edit, sign
        // off and make once.
        .route(
            "/api/chat/conversations/{id}/actions/{action}",
            post(chat_actions::edit),
        )
        .route(
            "/api/chat/conversations/{id}/actions/{action}/make",
            post(chat_actions::make),
        )
        .route(
            "/api/chat/conversations/{id}/actions/{action}/dismiss",
            post(chat_actions::dismiss),
        )
        .route(
            "/api/chat/conversations/{id}/actions/{action}/context",
            post(chat_actions::choose_context),
        )
        .route("/api/chat/archive", get(chats::list_archived))
        .route("/api/chat/search", get(chats::search))
        .route(
            "/api/chat/settings",
            get(chats::settings).post(chats::set_settings),
        )
        .route(
            "/api/tasks",
            post(create_task)
                .layer(attached_limit())
                .delete(clear_tasks),
        )
        .route("/api/tasks/restore", post(cleared_tasks::restore))
        .route("/api/tasks/{id}", get(tasks::detail).delete(cancel_task))
        .route("/api/tasks/{id}/images/{at}", get(images::task_image))
        .route("/api/images/takes", get(images::takes))
        // What a message may attach (#1840): the + menu, its checks, and saving an attachment
        // as a knowledge topic.
        .route("/api/attachments", get(attach::options))
        .route("/api/attachments/link", post(attach::check_link))
        .route(
            "/api/attachments/m365",
            get(attach::find_m365).post(attach::check_m365),
        )
        .route(
            "/api/attachments/topic",
            post(attach::save_topic).layer(attached_limit()),
        )
        .route("/api/audit", get(audit))
        .route("/api/peers/upgrade", post(request_peer_upgrade))
        .route("/api/peers/{id}/control", post(request_peer_control))
        .route("/api/peers/{id}/limits", post(request_peer_limits))
        .route("/api/peers/{id}/steps/move", post(move_peer_steps_route))
        .route("/api/peers/{id}/shown-as", put(peer_names::put))
        .route("/api/limits", get(get_own_limits).post(change_own_limits))
        .route("/api/limits/reset-boss", post(reset_boss_limits))
        .route("/api/limits/proposals/apply", post(apply_limit_proposal))
        .route(
            "/api/limits/proposals/dismiss",
            post(dismiss_limit_proposal),
        )
        // The boss's capacity proposals on its machines' cards (#2408).
        .route(
            "/api/capacity/proposals/{id}/dismiss",
            post(capacity::dismiss),
        )
        // Sets its limits on each of the machine's agents (#4450).
        .route("/api/capacity/proposals/{id}/apply", post(capacity::apply))
        .route("/api/pause", put(change_pause))
        .route("/api/plans", post(create_plan_route).layer(message_limit()))
        .route(
            "/api/ideas",
            get(ideas::list).post(ideas::create).layer(attached_limit()),
        )
        .route("/api/ideas/check", post(idea_check::route))
        .route(
            "/api/ideas/preview",
            post(idea_preview::route).layer(message_limit()),
        )
        .route("/api/ideas/{id}", get(ideas::get))
        .route("/api/ideas/{id}/images/{at}", get(plan_images::idea_image))
        .route("/api/ideas/{id}/pause", post(ideas::pause))
        .route("/api/ideas/{id}/resume", post(ideas::resume_route))
        .route("/api/ideas/{id}/redo", post(ideas::redo))
        .route("/api/plans/settings", get(plan_settings))
        .route(
            "/api/plans/upgrade-peers",
            get_setting(upgrade_peers_setting).put(change_upgrade_peers_setting),
        )
        .route(
            "/api/plans/install-releases",
            get_setting(install_releases_setting).put(change_install_releases_setting),
        )
        .route(
            "/api/plans/keep-awake",
            get(keep_awake_setting).put(change_keep_awake_setting),
        )
        .route(
            "/api/plans/auto-resume",
            get_setting(auto_resume_setting).put(change_auto_resume_setting),
        )
        .route(
            "/api/plans/fix-main-first",
            get_setting(fix_main_first_json).put(change_fix_main_first_setting),
        )
        .route(
            "/api/plans/work-off",
            get_setting(work_off_setting).put(change_work_off_setting),
        )
        .route(
            "/api/plans/install-ci-rust",
            get_setting(settings::install_ci_rust_setting)
                .put(settings::change_install_ci_rust_setting),
        )
        .route(
            "/api/plans/bring-tools",
            get_setting(settings::bring_tools_setting).put(settings::change_bring_tools_setting),
        )
        .route(
            "/api/plans/auto-limits",
            get_setting(auto_limits_setting).put(change_auto_limits_setting),
        )
        .route(
            "/api/plans/delegate",
            get_setting(delegate_setting).put(change_delegate_setting),
        )
        .route(
            "/api/plans/merge",
            get_setting(merge_setting).put(change_merge_setting),
        )
        .route(
            "/api/plans/merge-queue",
            get_setting(merge_queue_setting).put(change_merge_queue_setting),
        )
        .route(
            "/api/plans/merge-freeze",
            get(merge_freeze_setting).put(change_merge_freeze_setting),
        )
        .route(
            "/api/plans/cancel-ci-on-conflict",
            get_setting(cancel_ci_setting).put(change_cancel_ci_setting),
        )
        .route(
            "/api/plans/checks",
            get(checks_setting).put(change_checks_setting),
        )
        .route("/api/plans/checks/reset", post(reset_checks_setting))
        .route("/api/plans/github-events", get(github_events_setting))
        .route(
            "/api/plans/raise-after",
            get(plan_priority::raise_after_setting).put(plan_priority::change_raise_after_setting),
        )
        .route("/api/schedules", get(list_schedules).post(add_schedule))
        .route(
            "/api/schedules/{name}",
            delete(remove_schedule)
                .patch(toggle_schedule)
                .put(edit_schedule),
        )
        .route("/api/schedules/{name}/run", post(run_schedule))
        .route("/api/schedule-check", post(schedules::check_schedule))
        .route("/api/schedule-preview", post(preview_when))
        .route("/api/runs", get(list_runs))
        // Where the runs' time and premium requests went, from their ledgers (#2267).
        .route("/api/runs/stats", get(runs_stats))
        .route("/api/runs/{id}", get(get_run))
        .route("/api/runs/{id}/file", get(run_file))
        .route("/api/runs/{id}/e2e", get(checks::run_e2e))
        .route("/api/runs/{id}/e2e/{sha}", get(checks::run_e2e_file))
        .route("/api/runs/{id}/perf", get(checks::run_perf))
        .route("/api/runs/{id}/perf/issues", post(checks::file_perf_issues))
        .route("/api/checks/run", post(checks::run_checks))
        .route("/api/runs/{id}/pull-request", post(open_run_pull_request))
        .route("/api/runs/{id}/resume-preview", get(resume_preview))
        .route(
            "/api/runs/{id}/resume-preview/placements",
            get(resume_placements),
        )
        .route("/api/runs/{id}/resume", post(resume_run))
        .route(
            "/api/runs/{id}/queued-resume",
            get(queued_resume::get_queued_resume)
                .post(queued_resume::queue_resume)
                .delete(queued_resume::cancel_queued_resume),
        )
        .route(
            "/api/runs/{id}/steps/{step}/retry-now",
            post(queued_resume::retry_step_now),
        )
        .route("/api/plans/{id}/pause", post(pause_plan_route))
        .route("/api/plans/{id}/resume", post(resume_plan_route))
        .route("/api/plans/{id}/move", post(move_plan_steps_route))
        .route(
            "/api/plans/{id}/priority",
            post(plan_priority::change_priority_route),
        )
        .route(
            "/api/plans/{id}/order",
            post(plan_priority::move_plan_route),
        )
        .route(
            "/api/plans/{id}/waits",
            post(add_wait_route).delete(stop_waiting_route),
        )
        .route("/api/plans/{id}/waits/not-overlap", post(not_overlap_route))
        .route("/api/plans/{id}/steps/{step}/pause", post(pause_step_route))
        .route(
            "/api/plans/{id}/steps/{step}/order",
            post(plan_priority::move_step_route),
        )
        .route(
            "/api/plans/{id}/steps/{step}/move",
            get(step_so_far_route).post(move_step_route),
        )
        .route(
            "/api/plans/{id}/steps/{step}/resume",
            post(resume_step_route),
        )
        .route("/api/plans/{id}/steps/{step}/hold", post(hold_step_route))
        .route(
            "/api/plans/{id}/steps/{step}/merge-as-owner",
            post(merge_as_owner_route),
        )
        .route(
            "/api/plans/{id}/steps/{step}/images",
            put(plan_images::put_step_images).layer(message_limit()),
        )
        .route(
            "/api/plans/{id}/steps/{step}/release",
            post(release_step_route),
        )
        .route("/api/pr/retry", post(retry_pull_request))
        .route("/api/pr/run-ci", post(run_pull_request_ci))
        .route(
            "/api/pr/address-reviews",
            post(address_pull_request_reviews),
        )
        .route("/api/pr/mark-handled", post(plan_runs::mark_handled))
        .route("/api/pr/hold", post(hold_pull_request))
        .route("/api/pr/release", post(release_pull_request))
        .route("/api/pr/merge", post(merge_pull_request))
        .route("/api/pr/merge-anyway", post(merge_anyway_pull_request))
        .route("/api/pr/approvals", post(pull_request_approvals))
        .route("/api/previews", post(create_preview))
        .route("/api/documents", post(open_documents))
        .route("/api/documents/open", post(open_document))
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
        .route("/api/kb", get(knowledge::list_topics))
        .route("/api/kb/import/workiq", post(import_workiq))
        .route(
            "/api/kb/{topic}",
            get(kb_topic)
                .put(knowledge::save_topic)
                .delete(delete_topic)
                .post(retro::add_lesson),
        )
        .route("/api/kb/{topic}/from", post(knowledge::save_topic_from))
        .route("/api/kb/plan-lessons/from", topic_from(crate::retro::TOPIC))
        .route(
            "/api/kb/owner-decisions/from",
            topic_from(crate::knowledge::decisions::TOPIC),
        )
        .route(
            "/api/kb/plan-lessons/{id}",
            put(retro::change_lesson).delete(retro::delete_lesson),
        )
        // The owner's own edit or delete of one of their decisions, audited.
        .route(
            "/api/kb/owner-decisions/{id}",
            put(decisions::edit_decision).delete(decisions::delete_decision),
        )
        // What each topic and skill of the owner's may go to in a step's prompt (#1551).
        .route(
            "/api/scopes/topics/{topic}",
            get(scopes::topic_scope).put(scopes::change_topic_scope),
        )
        .route(
            "/api/scopes/skills/{name}",
            get(scopes::skill_scope).put(scopes::change_skill_scope),
        )
        // Sharing it beyond its scope, which plan steps wait for, and what this agent keeps of
        // other people's knowledge shared with it (#1551).
        .route("/api/knowledge/approvals", get(knowledge_shares::approvals))
        .route(
            "/api/knowledge/approvals/{id}",
            post(knowledge_shares::answer),
        )
        .route(
            "/api/plans/delegate-knowledge",
            get_setting(knowledge_shares::delegate_setting)
                .put(knowledge_shares::change_delegate_setting),
        )
        .route("/api/knowledge/received", get(knowledge_shares::received))
        .route(
            "/api/knowledge/received/{id}",
            post(knowledge_shares::keep).delete(knowledge_shares::drop_received),
        )
        .route("/api/plans/check", post(check_plan))
        .route("/api/plans/agents", post(plan_agents::plan_agents))
        .route(
            "/api/plans/agents/accept",
            post(plan_agents::accept_plan_agent),
        )
        .route(
            "/api/plans/agents/change",
            post(plan_agents::change_plan_agent),
        )
        .route(
            "/api/plans/agents/decline",
            post(plan_agents::decline_plan_agent),
        )
        .route("/api/plans/conventions", post(apply_plan_conventions))
        .route(
            "/api/plans/draft",
            get(plan_draft_options)
                .post(draft_plan_route)
                .layer(attached_limit()),
        )
        .route("/api/plans/draft/cancel", post(cancel_plan_draft))
        .route(
            "/api/plans/draft/defaults",
            get(plan_draft_defaults).post(set_plan_draft_defaults),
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
        .route("/api/repo-connect/accounts", post(repo_connect::accounts))
        .route(
            "/api/repo-connect/account",
            post(repo_connect::connect_account),
        )
        .route("/api/repo-connect/member", post(repo_connect::member))
        .route("/api/repo-connect/{stage}", post(repo_connect::stage))
        .route("/api/repo-accounts", get(repo_settings::repo_accounts))
        .route(
            "/api/repo-accounts/account",
            post(repo_settings::change_account),
        )
        .route(
            "/api/repo-accounts/tracker",
            post(repo_settings::change_tracker),
        )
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
        .route("/api/repos/{name}/fit", get(repo_fit))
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
            "/api/repos/{name}/skill/pull-request",
            post(repo_skill::propose_skill),
        )
        .route(
            "/api/repos/{name}/lessons",
            get(repo_lessons::get_lessons).put(repo_lessons::set_lessons),
        )
        .route(
            "/api/repos/{name}/lessons/approve",
            post(repo_lessons::approve_lessons),
        )
        .route(
            "/api/repos/{name}/lessons/decline",
            post(repo_lessons::decline_lessons),
        )
        .route(
            "/api/repos/{name}/lessons/follow",
            post(repo_lessons::follow_lessons),
        )
        .route(
            "/api/repos/{name}/lessons/hold",
            put(repo_lessons::hold_lessons),
        )
        .route("/api/lessons/pulls", get(repo_lessons::lessons_pulls))
        .route(
            "/api/lessons/pulls/check",
            post(repo_lessons::check_lessons_pull),
        )
        .route(
            "/api/lessons/pulls/{number}/repair",
            post(repo_lessons::repair_lessons_pull),
        )
        .route(
            "/api/repos/{name}/deps",
            get(repo_deps::get_deps).put(repo_deps::set_deps),
        )
        .route("/api/repos/{name}/deps/take", post(repo_deps::take_deps))
        .route("/api/deps/pulls", get(repo_deps::deps_pulls))
        .route(
            "/api/repos/{name}/release-auto",
            get(repo_settings::release_auto).put(repo_settings::change_release_auto),
        )
        .route(
            "/api/repos/{name}/merge-after-review",
            get(repo_settings::merge_after_review).put(repo_settings::change_merge_after_review),
        )
        .route("/api/repos/{name}/release", get(release_flow::get))
        .route("/api/repos/{name}/release/pause", post(release_flow::pause))
        .route(
            "/api/repos/{name}/release/resume",
            post(release_flow::resume),
        )
        .route(
            "/api/tracker",
            get(tracker_state).put(link_tracker).delete(unlink_tracker),
        )
        .route("/api/tracker/items", get(tracker_items))
        .route("/api/tracker/items/tree", get(tracker_item_tree))
        .route(
            "/api/tracker/backlog",
            get(backlog::status).put(backlog::change),
        )
        .route(
            "/api/tracker/backlog/{number}/blocked-by",
            put(backlog::blocked_by),
        )
        .route(
            "/api/tracker/backlog/{number}/plan",
            get(backlog::plan).put(backlog::save_plan),
        )
        .route(
            "/api/tracker/backlog/{number}/plan/approve",
            post(backlog::approve),
        )
        .route("/api/tracker/repo", get(tracker_repo))
        .route("/api/tracker/issues/{number}", get(tracker_issue))
        .route(
            "/api/tracker/add",
            get(board_add_state)
                .post(add_to_board)
                .delete(stop_board_add),
        )
        .route("/api/tracker/add/preview", post(preview_board_add))
        .route("/api/tracker/sync", post(sync_tracker))
        .route(
            "/api/tracker/suggest",
            get(github::last_suggestions).post(tracker_suggest),
        )
        .route("/api/tracker/close", post(tracker_close))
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
        .route(
            "/api/workers/{name}/folders/{folder}",
            delete(workers::take_off),
        )
        .route("/api/workers/{name}/start", post(workers::start))
        .route("/api/workers/{name}/stop", post(workers::stop))
        .route("/api/workers/{name}/pause", post(workers::pause))
        .route("/api/workers/{name}/control", post(workers::control))
        .route("/api/workers/{name}/resume", post(workers::resume))
        .route("/api/workers/{name}/log", get(workers::log))
        .route("/api/workers/{name}/audit", get(workers::audit))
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
        .route("/api/workiq/people", post(workiq::people))
        .route("/api/workiq/channel-check", post(workiq::show_channel))
        .route("/api/workiq/channel-check/post", post(workiq::post_channel))
        .route(
            "/api/approval-messages",
            get(approval_messages::list).put(approval_messages::put),
        )
        .route(
            "/api/approval-messages/preview",
            post(approval_messages::preview),
        )
        .route("/api/approval-messages/test", post(approval_messages::test))
        .route("/api/approval-messages/pull", get(approval_messages::card))
        .route(
            "/api/approval-messages/leave-out",
            post(approval_messages::leave_out),
        )
        .route(
            "/api/approval-messages/dont-remind",
            post(approval_messages::dont_remind),
        )
        .route("/api/approval-messages/ask", post(approval_messages::ask))
        .route(
            "/api/approval-messages/ask/confirm",
            post(approval_messages::confirm),
        )
        .route(
            "/api/approval-messages/people",
            get(approval_messages::people_list)
                .put(approval_messages::people_put)
                .delete(approval_messages::people_remove),
        )
        .route(
            "/api/approval-messages/connections",
            get(approval_messages::connected),
        )
        .route(
            "/api/approval-messages/teams",
            get(approval_messages::teams),
        )
        .route(
            "/api/approval-messages/teams/{id}/channels",
            get(approval_messages::channels_of),
        )
        .route(
            "/api/profile/name",
            get(profile_name::get).put(profile_name::put),
        )
        .route("/api/standin", get(standin::state).put(standin::change))
        .route("/api/standin/choices", get(standin_choices::choices))
        .route(
            "/api/standin/topics/{name}",
            put(standin::put_topic).delete(standin::delete_topic),
        )
        .route(
            "/api/standin/topics/{name}/sources",
            get(standin_sources::list)
                .post(standin_sources::add)
                .layer(attached_limit()),
        )
        .route(
            "/api/standin/topics/{name}/sources/{id}",
            put(standin_sources::change).delete(standin_sources::remove),
        )
        .route(
            "/api/standin/topics/{name}/sources/{id}/refresh",
            post(standin_sources::refresh).layer(attached_limit()),
        )
        .route(
            "/api/standin/learn",
            get(standin_learning::get).post(standin_learning::start),
        )
        .route("/api/standin/learn/stop", post(standin_learning::stop))
        .route(
            "/api/standin/learn/drafts/{id}",
            put(standin_learning::edit).delete(standin_learning::reject),
        )
        .route(
            "/api/standin/learn/drafts/{id}/approve",
            post(standin_learning::approve),
        )
        .route("/api/standin/never", post(standin::add_never))
        .route(
            "/api/standin/never/{subject}",
            delete(standin::remove_never),
        )
        .route(
            "/api/standin/try",
            post(standin::try_question).layer(attached_limit()),
        )
        .route("/api/standin/queue", get(standin::queue_list))
        .route("/api/standin/queue/{id}", get(standin::queue_entry))
        .route("/api/standin/queue/{id}/done", post(standin::queue_done))
        .route("/api/standin/queue/{id}/react", post(standin::queue_react))
        .route("/api/standin/queue/{id}/draft", post(standin::queue_draft))
        .route(
            "/api/standin/queue/{id}/answers",
            post(standin::queue_answers),
        )
        .route(
            "/api/standin/queue/{id}/context",
            get(standin::queue_context),
        )
        .route(
            "/api/standin/queue/{id}/answer",
            post(standin::queue_answer),
        )
        .route(
            "/api/standin/queue/{id}/remember",
            post(standin::queue_remember),
        )
        .route("/api/standin/memory", get(standin::memory_list))
        .route("/api/standin/memory/{id}", delete(standin::memory_forget))
        .route("/api/standin/queue/{id}/send", post(standin::draft_send))
        .route("/api/standin/queue/{id}/edit", post(standin::draft_edit))
        .route(
            "/api/standin/queue/{id}/discard",
            post(standin::draft_discard),
        )
        .route("/api/standin/queue/{id}/grade", post(standin::queue_grade))
        .route("/api/standin/log", get(standin::log_list))
        .route("/api/standin/log/{id}", get(standin::log_entry))
        .route("/api/standin/log/{id}/mark", post(standin::log_mark))
        .route(
            "/api/standin/log/{id}/reaction/dismiss",
            post(standin::reaction_dismiss),
        )
        .route("/api/standin/digest", get(standin::digest_view))
        .route("/api/standin/digest/gaps/answer", post(standin::gap_answer))
        .route(
            "/api/standin/listening",
            get(standin_listening::get).put(standin_listening::put),
        )
        .route("/api/standin/chats", get(standin_listening::chats))
        .route("/api/standin/setup", post(standin_setup::open))
        .route(
            "/api/standin/setup/{step}",
            post(standin_setup::save).layer(attached_limit()),
        )
        .route("/api/standin/setup/{step}/skip", post(standin_setup::skip))
        .route(
            "/api/standin/setup/{step}/suggest",
            post(standin_setup::suggest),
        )
        .route("/api/standin/evals", get(standin_listening::evals))
        .route("/api/standin/teams", get(standin_listening::teams))
        .route(
            "/api/standin/teams/{team}/channels",
            get(standin_listening::channels),
        )
        .route(
            "/api/standin/channels",
            post(standin_listening::add_channel),
        )
        .route("/api/inbox", get(inbox::list_requests))
        .route("/api/inbox/counts", get(inbox::counts))
        .route("/api/inbox/bulk", post(inbox::bulk))
        .route("/api/inbox/requests/{id}", get(inbox::get_request))
        .route("/api/inbox/requests/{id}/ignore", post(inbox::ignore))
        .route("/api/inbox/requests/{id}/unignore", post(inbox::unignore))
        .route("/api/inbox/requests/{id}/retriage", post(inbox::retriage))
        .route(
            "/api/inbox/requests/{id}/context",
            post(inbox::choose_context),
        )
        .route("/api/inbox/requests/{id}/grade", post(inbox::grade))
        .route(
            "/api/inbox/repos",
            get(inbox::list_repos).put(inbox::set_repo),
        )
        .route(
            "/api/inbox/digest",
            get(inbox::get_digest).put(inbox::set_digest),
        )
        .route(
            "/api/inbox/actions",
            get(inbox::list_handlers).post(inbox::add_handler),
        )
        .route("/api/inbox/actions/rule-of-two", post(inbox::rule_of_two))
        .route(
            "/api/inbox/actions/{kind}",
            put(inbox::set_handler).delete(inbox::remove_handler),
        )
        .route(
            "/api/inbox/actions/{kind}/restore",
            post(inbox::restore_handler),
        )
        .route(
            "/api/inbox/actions/{kind}/reset",
            post(inbox::reset_handler_policy),
        )
        .route("/api/settings/history", get(settings_history::list))
        .route(
            "/api/settings/history/restore",
            post(settings_history::restore),
        )
        .route("/api/inbox/runs", get(inbox::list_runs))
        .route(
            "/api/inbox/runs/{run}/proposals/{n}/grade",
            post(inbox::grade_proposal),
        )
        .route(
            "/api/inbox/runs/{run}/proposals/{n}/edit",
            post(inbox::edit_proposal),
        )
        .route(
            "/api/inbox/runs/{run}/proposals/{n}/sign-off",
            post(inbox::sign_off),
        )
        .route(
            "/api/inbox/runs/{run}/proposals/{n}/decline",
            post(inbox::decline_proposal),
        )
        .route(
            "/api/inbox/runs/{run}/proposals/{n}/undo",
            post(inbox::undo),
        )
        .route("/api/inbox/standing-approvals", get(inbox::list_standing))
        .route(
            "/api/inbox/standing-approvals/{id}",
            delete(inbox::revoke_standing),
        )
        .route("/api/inbox/follows", get(inbox::list_follows))
        .route("/api/inbox/follows/{id}/stop", post(inbox::stop_follow))
        .route("/api/inbox/follows/{id}/extend", post(inbox::extend_follow))
        .route(
            "/api/inbox/assigned-work",
            get(inbox::assigned_work).put(inbox::set_assigned_work),
        )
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
        .route("/api/trust/{id}/reset", post(peers::reset_peer_grant))
        .route("/api/trust/{id}/pause", put(change_peer_pause))
        .route("/api/trust/{id}/caps", put(change_peer_caps))
        .route("/api/invites", get(invites::list).post(invites::create))
        .route("/api/invites/{name}", delete(invites::revoke))
        .route("/api/factory/templates", get(factory::list_templates))
        .route("/api/factory/drafts", post(factory::create_draft))
        .route("/api/factory/matches", post(factory::match_agents))
        .route(
            "/api/factory/drafts/{name}",
            get(factory::get_draft)
                .put(factory::save_draft)
                .delete(factory::delete_draft),
        )
        .route(
            "/api/factory/drafts/{name}/restore",
            post(factory::restore_draft),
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
            "/api/factory/agents/{name}/releases/{version}/work",
            get(factory_work::get_work),
        )
        .route(
            "/api/factory/agents/{name}/releases/{version}/baselines",
            get(factory_work::get_baselines)
                .put(factory_work::set_baseline)
                .delete(factory_work::clear_baseline),
        )
        .route(
            "/api/factory/agents/{name}/comparable",
            get(factory_work::get_comparable),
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
            "/api/factory/agents/{name}/monitoring",
            put(releases::set_monitoring),
        )
        .route(
            "/api/factory/agents/{name}/improvements",
            get(factory::get_improvement).post(factory::propose_improvement),
        )
        .route(
            "/api/factory/agents/{name}/proposals/{id}/decline",
            post(factory::decline_proposal),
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
            get(develop::read).delete(develop::delete),
        )
        .route(
            "/api/develop/sessions/{id}/messages",
            post(develop::send).layer(attached_limit()),
        )
        .route(
            "/api/develop/sessions/{id}/messages/{message}",
            get(develop::message),
        )
        .route(
            "/api/develop/sessions/{id}/messages/{message}/images/{at}",
            get(images::develop_image),
        )
        .route("/api/develop/sessions/{id}/cancel", post(develop::cancel))
        .route("/api/develop/sessions/{id}/mode", post(develop::set_mode))
        .route("/api/develop/sessions/{id}/title", post(develop::rename))
        .route("/api/develop/sessions/{id}/pin", post(develop::pin))
        .route(
            "/api/develop/sessions/{id}/archive",
            post(develop::set_archived),
        )
        .route(
            "/api/develop/sessions/{id}/undelete",
            post(develop::undelete),
        )
        .route("/api/develop/archive", get(develop::list_archived))
        .route("/api/develop/search", get(develop::search))
        .route(
            "/api/develop/sessions/{id}/follow",
            post(develop::follow::set_follow),
        )
        .route(
            "/api/develop/sessions/{id}/scope",
            post(develop::watch::set_scope),
        )
        .route(
            "/api/develop/sessions/{id}/factory",
            post(develop::factory::suggest),
        )
        .route(
            "/api/develop/sessions/{id}/factory/use",
            post(develop::factory::use_agent),
        )
        .route(
            "/api/develop/sessions/{id}/factory/dismiss",
            post(develop::factory::dismiss),
        )
        .route(
            "/api/develop/sessions/{id}/factory/draft",
            post(develop::factory::create_draft),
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
        // The performance fixture's hooks, in test builds only (#3185).
        .merge(perf_routes())
        // The devices signed in, from any of them: one away from this computer can sign out
        // a lost one.
        .route("/api/devices", get(sessions::devices))
        .route("/api/devices/{id}", delete(sessions::revoke))
        .route("/api/devices/revoke-others", post(sessions::revoke_others))
        .route_layer(middleware::from_fn_with_state(
            shared.clone(),
            live::after_action,
        ))
        // Approve, Merge and Send act once for their Idempotency-Key (#2670), once signed in.
        .route_layer(middleware::from_fn_with_state(
            idempotency::Replies::default(),
            idempotency::once,
        ))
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
            get(|| async { built_in("text/css; charset=utf-8", APP_CSS) }),
        )
        .route(
            "/app.js",
            get(|| async { built_in("text/javascript; charset=utf-8", APP_JS) }),
        )
        .route(
            "/tools.js",
            get(|| async { built_in("text/javascript; charset=utf-8", TOOLS_JS) }),
        )
        .route(
            "/plan-text.js",
            get(|| async { built_in("text/javascript; charset=utf-8", PLAN_TEXT_JS) }),
        )
        .route(
            "/plan-colors.js",
            get(|| async { built_in("text/javascript; charset=utf-8", PLAN_COLORS_JS) }),
        )
        .route(
            "/plan-suggest.js",
            get(|| async { built_in("text/javascript; charset=utf-8", PLAN_SUGGEST_JS) }),
        )
        .route(
            "/plan-tree.js",
            get(|| async { built_in("text/javascript; charset=utf-8", PLAN_TREE_JS) }),
        )
        .route(
            "/plan-layout.js",
            get(|| async { built_in("text/javascript; charset=utf-8", PLAN_LAYOUT_JS) }),
        )
        .route(
            "/plan-summary.js",
            get(|| async { built_in("text/javascript; charset=utf-8", PLAN_SUMMARY_JS) }),
        )
        .route(
            "/plan-timeline.js",
            get(|| async { built_in("text/javascript; charset=utf-8", PLAN_TIMELINE_JS) }),
        )
        .route(
            "/plan-graph.js",
            get(|| async { built_in("text/javascript; charset=utf-8", PLAN_GRAPH_JS) }),
        )
        .route(
            "/plan-designer.js",
            get(|| async { built_in("text/javascript; charset=utf-8", PLAN_DESIGNER_JS) }),
        )
        .route(
            "/chat-audience.js",
            get(|| async { built_in("text/javascript; charset=utf-8", CHAT_AUDIENCE_JS) }),
        )
        .route(
            "/markdown.js",
            get(|| async { built_in("text/javascript; charset=utf-8", MARKDOWN_JS) }),
        )
        .route(
            "/md-preview.js",
            get(|| async { built_in("text/javascript; charset=utf-8", MD_PREVIEW_JS) }),
        )
        .route(
            "/models.js",
            get(|| async { built_in("text/javascript; charset=utf-8", MODELS_JS) }),
        )
        .route(
            "/branches.js",
            get(|| async { built_in("text/javascript; charset=utf-8", BRANCHES_JS) }),
        )
        .route(
            "/resume.js",
            get(|| async { built_in("text/javascript; charset=utf-8", RESUME_JS) }),
        )
        .route(
            "/task-clear.js",
            get(|| async { built_in("text/javascript; charset=utf-8", TASK_CLEAR_JS) }),
        )
        .route(
            "/task-ask-again.js",
            get(|| async { built_in("text/javascript; charset=utf-8", TASK_ASK_AGAIN_JS) }),
        )
        .route(
            "/pane-filter.js",
            get(|| async { built_in("text/javascript; charset=utf-8", PANE_FILTER_JS) }),
        )
        .route(
            "/pane-find.js",
            get(|| async { built_in("text/javascript; charset=utf-8", PANE_FIND_JS) }),
        )
        .route(
            "/pane-pages.js",
            get(|| async { built_in("text/javascript; charset=utf-8", PANE_PAGES_JS) }),
        )
        .route(
            "/pane-sections.js",
            get(|| async { built_in("text/javascript; charset=utf-8", PANE_SECTIONS_JS) }),
        )
        .route(
            "/task-groups.js",
            get(|| async { built_in("text/javascript; charset=utf-8", TASK_GROUPS_JS) }),
        )
        .route(
            "/layout.js",
            get(|| async { built_in("text/javascript; charset=utf-8", LAYOUT_JS) }),
        )
        .route(
            "/settings.js",
            get(|| async { built_in("text/javascript; charset=utf-8", SETTINGS_JS) }),
        )
        .route(
            "/settings-history.js",
            get(|| async { built_in("text/javascript; charset=utf-8", SETTINGS_HISTORY_JS) }),
        )
        .route(
            "/approval-messages.js",
            get(|| async { built_in("text/javascript; charset=utf-8", APPROVAL_MESSAGES_JS) }),
        )
        .route(
            "/start.js",
            get(|| async { built_in("text/javascript; charset=utf-8", START_JS) }),
        )
        .route(
            "/plan-family.js",
            get(|| async { built_in("text/javascript; charset=utf-8", PLAN_FAMILY_JS) }),
        )
        .route(
            "/plan-priority.js",
            get(|| async { built_in("text/javascript; charset=utf-8", PLAN_PRIORITY_JS) }),
        )
        .route(
            "/plans-graph.js",
            get(|| async { built_in("text/javascript; charset=utf-8", PLANS_GRAPH_JS) }),
        )
        .route(
            "/plans-view.js",
            get(|| async { built_in("text/javascript; charset=utf-8", PLANS_VIEW_JS) }),
        )
        .route(
            "/m365.js",
            get(|| async { built_in("text/javascript; charset=utf-8", M365_JS) }),
        )
        .route(
            "/link.js",
            get(|| async { built_in("text/javascript; charset=utf-8", LINK_JS) }),
        )
        .route(
            "/menu.js",
            get(|| async { built_in("text/javascript; charset=utf-8", MENU_JS) }),
        )
        .route(
            "/avatars.js",
            get(|| async { built_in("text/javascript; charset=utf-8", AVATARS_JS) }),
        )
        .route(
            "/plan-builder.js",
            get(|| async { built_in("text/javascript; charset=utf-8", PLAN_BUILDER_JS) }),
        )
        .route(
            "/workers.js",
            get(|| async { built_in("text/javascript; charset=utf-8", WORKERS_JS) }),
        )
        .route(
            "/connect.js",
            get(|| async { built_in("text/javascript; charset=utf-8", CONNECT_JS) }),
        )
        .route(
            "/standin.js",
            get(|| async { built_in("text/javascript; charset=utf-8", STANDIN_JS) }),
        )
        .route(
            "/standin-setup.js",
            get(|| async { built_in("text/javascript; charset=utf-8", STANDIN_SETUP_JS) }),
        )
        .route(
            "/inbox.js",
            get(|| async { built_in("text/javascript; charset=utf-8", INBOX_JS) }),
        )
        .route(
            "/develop.js",
            get(|| async { built_in("text/javascript; charset=utf-8", DEVELOP_JS) }),
        )
        .route(
            "/develop-factory.js",
            get(|| async { built_in("text/javascript; charset=utf-8", DEVELOP_FACTORY_JS) }),
        )
        .route(
            "/factory.js",
            get(|| async { built_in("text/javascript; charset=utf-8", FACTORY_JS) }),
        )
        .route(
            "/factory-share.js",
            get(|| async { built_in("text/javascript; charset=utf-8", FACTORY_SHARE_JS) }),
        )
        .route(
            "/factory-work.js",
            get(|| async { built_in("text/javascript; charset=utf-8", FACTORY_WORK_JS) }),
        )
        .route(
            "/tunnel.js",
            get(|| async { built_in("text/javascript; charset=utf-8", TUNNEL_JS) }),
        )
        .route(
            "/devices.js",
            get(|| async { built_in("text/javascript; charset=utf-8", DEVICES_JS) }),
        )
        .route(
            "/docs.js",
            get(|| async { built_in("text/javascript; charset=utf-8", DOCS_JS) }),
        )
        .route(
            "/idea.js",
            get(|| async { built_in("text/javascript; charset=utf-8", IDEA_JS) }),
        )
        .route(
            "/repo-skill.js",
            get(|| async { built_in("text/javascript; charset=utf-8", REPO_SKILL_JS) }),
        )
        .route(
            "/repo-connect.js",
            get(|| async { built_in("text/javascript; charset=utf-8", REPO_CONNECT_JS) }),
        )
        // A release build's bundles of the scripts above, with their source maps.
        .merge(bundle::routes(bundle::EMBEDDED.as_ref()))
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
        .layer(middleware::from_fn(caching::caching))
        .layer(middleware::from_fn(compress::compress))
        .with_state(shared.clone());

    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .context("binding the UI server")?;
    let port = listener.local_addr()?.port();
    shared.port.store(port, Ordering::Relaxed);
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
    tunnel::wire(&shared);
    github::wire(&shared);
    ops::wire(&shared);
    start::wire(&shared);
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
    live::warm(&shared).await?;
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
    Ok(UiServer {
        url,
        task,
        #[cfg(test)]
        shared,
    })
}

/// The page: revalidated on every visit by its `ETag` (see [`caching`]), so a new release's
/// page, which asks for its scripts by the new version, loads at once.
async fn ui_page(State(s): State<AppState>) -> Response {
    let mut res = asset(
        "text/html; charset=utf-8",
        bundle::page(INDEX_HTML, bundle::EMBEDDED.as_ref())
            .replace("{{version}}", env!("CARGO_PKG_VERSION"))
            .replace("{{profile}}", &s.info.profile.name),
    );
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-cache"),
    );
    res.extensions_mut().insert(caching::Revalidate);
    res
}

/// The web UI's Content-Security-Policy, on its page and every script and style it loads.
/// `img-src 'self' data:` keeps untrusted text (requests, peers' output) rendered as Markdown
/// from fetching a remote image, a way to send data out (#2624).
const UI_CSP: &str = "default-src 'self'; style-src 'self'; script-src 'self'; \
                      img-src 'self' data:; frame-ancestors 'none'";

/// A file built into the binary, as [`asset`], marked so its compressed bodies are made once
/// and its `Cache-Control` follows the version in its URL (see [`caching`]).
fn built_in(content_type: &'static str, file: &'static str) -> Response {
    let mut res = asset(content_type, file);
    res.extensions_mut().insert(compress::BuiltIn(file));
    res
}

/// A page or file of the web UI, with no `Cache-Control`: its caller or [`caching`] sets it.
fn asset(content_type: &'static str, body: impl IntoResponse) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_SECURITY_POLICY, UI_CSP),
        ],
        body,
    )
        .into_response()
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
        let refusal = (StatusCode::FORBIDDEN, "forbidden host").into_response();
        refuse_after_body(req, refusal).await
    }
}

/// The largest body a refused request may declare to have it read before its refusal is sent.
const REFUSED_BODY_MAX: usize = 64 * 1024;
/// How long reading that body may take.
const REFUSED_BODY_WAIT: Duration = Duration::from_secs(2);

/// `refusal`, sent once `req`'s body is read when it declares a small one (a Content-Length of
/// up to [`REFUSED_BODY_MAX`], read within [`REFUSED_BODY_WAIT`]). Sent with the body unread,
/// the connection closes, and a body that comes after that resets it: on Windows the reset
/// drops the refusal before a relay that passed the head on first reads it (#2977). A larger
/// body, or one without a length, isn't waited for.
async fn refuse_after_body(req: Request, refusal: Response) -> Response {
    let declared = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|length| (1..=REFUSED_BODY_MAX).contains(length));
    if let Some(length) = declared {
        let read = axum::body::to_bytes(req.into_body(), length);
        let _ = tokio::time::timeout(REFUSED_BODY_WAIT, read).await;
    }
    refusal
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
            let refusal = proxy::refuse(&s, req.uri().path(), &forwarded);
            return refuse_after_body(req, refusal).await;
        }
    };
    if allowed {
        next.run(req).await
    } else {
        let refusal = (StatusCode::FORBIDDEN, "forbidden host").into_response();
        refuse_after_body(req, refusal).await
    }
}

/// A plan run in progress, kept in the profile as its steps are sent and end (see
/// [`crate::profile::Profile::runs_in_progress_dir`]), so the run goes on after the
/// agent restarts (see [`resume_plans`]).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PlanProgress {
    run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    release_bump: Option<crate::plan::ReleaseBump>,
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
    /// The timeout clocks of that work's tasks, as last kept (#4360).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    clocks: std::collections::BTreeMap<String, crate::plan::KeptClock>,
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
    /// Its priority as its owner changed it, its place among the plans waiting to start and
    /// its steps' waits in line (#1839): they stay so across restarts.
    #[serde(default, skip_serializing_if = "crate::plan::Order::is_unset")]
    order: crate::plan::Order,
    /// Its running steps, each with its peer and what that last said it does (without the
    /// model's activity), for `proofkin runs show` (#1109); kept when the text changes.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    running: std::collections::BTreeMap<String, (String, crate::protocol::Progress)>,
    /// The session keeping watch started or resumed it, or a run it resumes (#1814): its
    /// record carries that origin, as it does across restarts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    by_watch: bool,
    /// Where it was started, when not by its owner here, as its steps' cards say (#2435): over
    /// MCP or A2A, by a chat, a lead session or the inbox, or by Fix main first
    /// ([`crate::fix_main::VIA`]). Its record carries it, and so does a run that resumes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    via: Option<String>,
    /// The schedule run that started it, when a schedule did: a run that goes on after a
    /// restart stays that schedule's (see [`crate::schedule::Scheduler::adopt`]). Older
    /// checkpoints have none, and their runs are no schedule's after a restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    schedule: Option<crate::schedule::ScheduleLink>,
    /// What its steps' timeouts cut short, and the steps its owner tried again now (#2962):
    /// they run so again after a restart.
    #[serde(default, skip_serializing_if = "crate::plan::Retries::is_empty")]
    retries: crate::plan::Retries,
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

/// A plan run going on now, as kept for a restart (see
/// [`crate::profile::Profile::runs_in_progress_dir`]): what a status question in the Inbox reads
/// of it (#2618).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoingPlan {
    pub run_id: String,
    /// The stopped run it resumes.
    pub resumes: Option<String>,
    /// The plan, as the web UI numbers it (a saved run's [`RunRecord::plan`]).
    pub plan: u64,
    /// The plan, as started.
    pub text: String,
    pub started: u64,
    /// The issues it is tracked on.
    pub tracked: Option<crate::tracker::TrackedRun>,
    /// Its steps that ended, as they ended.
    pub finished: std::collections::BTreeMap<String, StepState>,
    /// Its running steps, each with the open pull request it follows, if any.
    pub running: std::collections::BTreeMap<String, Option<crate::pulls::retry::PullRef>>,
    /// What its steps' timeouts cut short, and the steps tried again from it.
    pub retries: crate::plan::Retries,
}

/// The plan runs going on now that `dir` keeps (see
/// [`crate::profile::Profile::runs_in_progress_dir`]), newest first.
pub fn plans_going(dir: &std::path::Path) -> Vec<GoingPlan> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut going: Vec<GoingPlan> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .filter_map(|path| std::fs::read(path).ok())
        .filter_map(|bytes| serde_json::from_slice::<PlanProgress>(&bytes).ok())
        .map(|kept| GoingPlan {
            run_id: kept.run_id,
            resumes: kept.resumes.map(|earlier| earlier.run),
            plan: kept.plan,
            text: kept.text,
            started: kept.started,
            tracked: kept.tracked,
            finished: kept.finished,
            running: kept
                .running
                .into_iter()
                .map(|(step, (_, progress))| (step, progress.pull))
                .collect(),
            retries: kept.retries,
        })
        .collect();
    going.sort_by(|a, b| b.run_id.cmp(&a.run_id));
    going
}

/// The plan steps the runs kept in `dir` for a restart still wait for at peers (see
/// [`crate::profile::Profile::runs_in_progress_dir`]), each with its peer and task id: read
/// from the runs' journals as this agent starts, before any run goes on, for its agent to name
/// to each peer as it connects (see [`crate::agent::AgentConfig::kept_steps`], #1991).
pub fn kept_plan_steps(dir: &std::path::Path) -> Vec<(iroh::EndpointId, u64)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .filter_map(|path| std::fs::read(path).ok())
        .filter_map(|bytes| serde_json::from_slice::<PlanProgress>(&bytes).ok())
        .flat_map(|kept| kept.kept_steps())
        .map(|(_, _, peer, task_id)| (peer, task_id))
        .collect()
}

/// The lessons repair rounds `profile`'s lessons pull requests still wait for at peers
/// (#2848), each with its worker and task id: read as this agent starts, for its agent to name
/// to each worker as it connects (see [`crate::agent::AgentConfig::kept_repairs`]).
pub fn kept_lessons_repairs(profile: &Profile) -> Vec<(iroh::EndpointId, u64)> {
    crate::repo_lessons::waited_repairs(profile, crate::runs::unix_now())
        .into_iter()
        .filter_map(|(worker, task)| Some((worker.parse().ok()?, task)))
        .collect()
}

impl PlanProgress {
    fn path(dir: &std::path::Path, plan: u64) -> PathBuf {
        dir.join(format!("{plan}.json"))
    }

    /// The steps it waits for at peers as tasks and that hadn't ended: each with its peer's
    /// name, endpoint and task id (#1991).
    fn kept_steps(&self) -> Vec<(String, String, iroh::EndpointId, u64)> {
        crate::plan::tasks_at_peers(&self.sent)
            .into_iter()
            .filter(|(step, ..)| !self.finished.contains_key(step))
            .collect()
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

    /// Its tasks' timeout clocks are `now` (#4360); those of tasks it no longer waits for go.
    fn clocks(&mut self, now: &std::collections::BTreeMap<String, crate::plan::KeptClock>) {
        self.clocks.extend(now.clone());
        let sent = &self.sent;
        self.clocks.retain(|step, _| sent.contains_key(step));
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

    /// Its retries are `now`, and steps `again`, tried again now or taken back behind such a
    /// step (#2962), wait again: they aren't finished, and are sent again after a restart.
    fn retried(&mut self, now: &crate::plan::Retries, again: &[String]) {
        self.retries = now.clone();
        for step in again {
            self.finished.remove(step);
            self.patches.remove(step);
            self.sent.remove(step);
        }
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
            clocks: self.clocks.clone(),
            automatic: self.resumes.as_ref().is_some_and(|r| r.automatic.is_some()),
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
            escalated: self
                .resumes
                .as_ref()
                .and_then(|r| r.automatic.as_ref())
                .map(|r| r.escalated.clone())
                .unwrap_or_default(),
            redo: self
                .resumes
                .as_ref()
                .map(|r| r.redo.clone())
                .unwrap_or_default(),
            kept_branches: self
                .resumes
                .as_ref()
                .map(|r| r.kept_branches.clone())
                .unwrap_or_default(),
            held_branches: self
                .resumes
                .as_ref()
                .map(|r| r.held_branches.clone())
                .unwrap_or_default(),
        }
    }
}

/// `projects` as the page lists them: each one's repositories in the order their changes land,
/// with the folders of connected `peers` linked to each, and what its runs are `tracked_in` (see
/// [`crate::tracker::project_tracked_in`]; `names_tracker`: whether it names that tracker, else
/// it is its first repository's; `first`: that repository, when another lands before it), and
/// what it `keeps` with its owner ([`crate::owner_keeps::OwnerKeeps::shown`]). A repository has
/// its `slug` and its `host`: the one it names, else the one its folders report. That is null
/// while none reports one, and when they report several, which `hosts` lists.
fn listed_projects(
    projects: &[crate::project::Project],
    peers: &[PeerInfo],
    tracked_in: impl Fn(&crate::project::Project) -> String,
) -> Value {
    projects
        .iter()
        .map(|project| {
            let repos: Vec<Value> = project
                .repos
                .iter()
                .map(|repo| {
                    let (slug, hosts) = crate::project::slug_and_hosts(repo, peers);
                    let folders = crate::project::folders_of(repo, peers);
                    let mut listed =
                        json!({ "repo": repo, "slug": slug, "host": null, "folders": folders });
                    match &hosts[..] {
                        [] => {}
                        [host] => listed["host"] = json!(host),
                        several => listed["hosts"] = json!(several),
                    }
                    listed
                })
                .collect();
            json!({
                "name": project.name,
                "tracker": tracked_in(project),
                "names_tracker": project.tracker.is_some(),
                "first": project.first,
                "keeps": project.keeps.shown(),
                "repos": repos,
            })
        })
        .collect()
}

fn internal(e: impl std::fmt::Display) -> ApiError {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": e.to_string() })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peers_data_warns_only_about_newer_rust_versions_in_each_folder() {
        use crate::protocol::ShareToolchain;
        use crate::shares::ShareInfo;
        use crate::toolchain::CiHistory;

        let ci: CiHistory = serde_json::from_str(r#"{"github.com/a/app":"1.101.0"}"#).unwrap();
        let folder = |name: &str, rustc: &str, pin: &str| ShareInfo {
            name: name.into(),
            repo: Some("a/app".into()),
            toolchain: Some(ShareToolchain {
                rustc: Some(rustc.into()),
                pinned: Some(pin.into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let rust = ci.peer(&[
            folder("both", "1.100.1", "1.102.0"),
            folder("pin", "1.101.0", "1.102.0"),
            folder("current", "1.101.0", "1.101.0"),
            folder("ahead", "1.103.0", "stable"),
        ]);
        let rows = rust_toolchains_json("devbox", &rust);
        assert_eq!(rows[0]["share"], "both");
        assert_eq!(rows[0]["behind_ci"], true);
        assert_eq!(rows[0]["behind_pin"], true);
        assert_eq!(
            rows[0]["warning"],
            "devbox runs rustc 1.100.1, CI last used 1.101.0, rust-toolchain.toml pins 1.102.0"
        );
        assert_eq!(
            rows[1]["warning"],
            "devbox runs rustc 1.101.0, rust-toolchain.toml pins 1.102.0"
        );
        assert!(rows[2].get("warning").is_none());
        assert!(rows[3].get("warning").is_none());
    }

    /// Issue #4183: a repository that names its host, on Azure Repos too, is listed on it with
    /// or without a folder; one that names none is on the host its linked folders report, on
    /// none while no folder reports one, and on none but with its hosts when they differ.
    #[test]
    fn listed_projects_give_each_repositorys_host() {
        use crate::project::Project;
        use crate::shares::ShareInfo;

        let peer = |name: &str, folders: &[(&str, &str)]| PeerInfo {
            name: name.into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: Vec::new(),
            shares: folders
                .iter()
                .map(|(folder, repo)| ShareInfo {
                    name: (*folder).into(),
                    repo: Some((*repo).into()),
                    ..Default::default()
                })
                .collect(),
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
        let azure = "https://dev.azure.com/acme/Shop%20App/_git/api";
        let repos = ["acme.ghe.com/acme/web", azure, "acme/infra", "acme/docs"];
        let shop = Project::new("shop", &repos.map(String::from), &[], None).unwrap();
        let solo = ["acme/docs".to_owned()];
        let solo = Project::new("solo", &solo, &[], Some("ado:acme/Shop App")).unwrap();
        let projects = [shop, solo];
        let hosts = |listed: &Value| -> Vec<(String, Value)> {
            let repos = listed[0]["repos"].as_array().unwrap();
            repos
                .iter()
                .map(|r| (r["slug"].as_str().unwrap().to_owned(), r["host"].clone()))
                .collect()
        };
        let slugs = ["acme/web", "acme/Shop App/api", "acme/infra", "acme/docs"];
        let expect = |on: [Value; 4]| -> Vec<(String, Value)> {
            slugs.iter().map(|s| (*s).to_owned()).zip(on).collect()
        };

        let listed = listed_projects(&projects, &[], Project::tracked_in);
        let (ghe, ado) = (json!("acme.ghe.com"), json!("dev.azure.com"));
        let named = expect([ghe.clone(), ado.clone(), Value::Null, Value::Null]);
        assert_eq!(hosts(&listed), named, "no folder is linked to any");
        assert_eq!(listed[0]["repos"][1]["repo"], azure);
        assert_eq!(listed[0]["names_tracker"], false);
        assert_eq!(listed[0]["tracker"], "acme.ghe.com/acme/web");
        assert_eq!(listed[1]["names_tracker"], true);
        assert_eq!(listed[1]["tracker"], "ado:acme/Shop App");
        assert_eq!(listed[1]["repos"].as_array().unwrap().len(), 1);
        let books = Project::new("books", &[azure.to_owned()], &[], None).unwrap();
        let books = &listed_projects(&[books], &[], Project::tracked_in)[0];
        assert_eq!(books["tracker"], "ado:acme/Shop App");
        assert_eq!(books["names_tracker"], false);
        assert_eq!(books["first"], Value::Null);
        // Both are tracked in one project's Azure Boards: `first` says as which.
        let web = "https://dev.azure.com/acme/Shop%20App/_git/web";
        let given = [azure.to_owned(), web.to_owned()];
        let later = Project::new("later", &given, &given[1..], None).unwrap();
        let later = &listed_projects(&[later], &[], Project::tracked_in)[0];
        assert_eq!(later["repos"][0]["repo"], web);
        assert_eq!(later["first"], azure);

        let infra = "Other.ghe.com/acme/infra";
        let peers = [
            peer("dev", &[("infra", infra), ("docs", "github.com/acme/docs")]),
            // Not the project's acme/web, which is on acme.ghe.com.
            peer("else", &[("web", "github.com/acme/web")]),
        ];
        let listed = listed_projects(&projects, &peers, Project::tracked_in);
        let (other, public) = (json!("other.ghe.com"), json!("github.com"));
        assert_eq!(
            hosts(&listed),
            expect([ghe.clone(), ado.clone(), other, public])
        );
        assert_eq!(listed[0]["repos"][0]["folders"], json!([]));
        assert_eq!(listed[0]["repos"][2]["folders"], json!(["@dev:infra"]));
        assert_eq!(listed[0]["repos"][2]["hosts"], Value::Null, "only one");

        let peers = [
            peer("dev", &[("infra", infra)]),
            peer("ops", &[("infra", "github.com/acme/infra")]),
        ];
        let listed = listed_projects(&projects, &peers, Project::tracked_in);
        assert_eq!(hosts(&listed), expect([ghe, ado, Value::Null, Value::Null]));
        assert_eq!(
            listed[0]["repos"][2]["hosts"],
            json!(["github.com", "other.ghe.com"])
        );
    }

    #[test]
    fn a_project_plans_step_shape_keeps_the_host_of_its_repository() {
        use crate::project::StepRepo;

        let plan =
            "project: shop\na @pub:web Do A\nb @ent:web Do B\nc @team:web Do C\nd @new:x Do D\n";
        let plan = Plan::parse(plan).unwrap();
        let repo = |host: Option<&str>| StepRepo {
            host: host.map(str::to_owned),
            slug: "acme/web".to_owned(),
        };
        let repos = BTreeMap::from([
            ("a".to_owned(), repo(Some("github.com"))),
            ("b".to_owned(), repo(Some("corp.ghe.com"))),
            ("c".to_owned(), repo(None)),
        ]);
        let shapes: Vec<Value> = plan
            .steps
            .iter()
            .map(|step| json!(StepShape::in_plan(step, &plan, &repos)))
            .collect();
        assert_eq!(
            shapes,
            [
                json!({ "project": "shop", "repo": "acme/web", "repo_host": "github.com" }),
                json!({ "project": "shop", "repo": "acme/web", "repo_host": "corp.ghe.com" }),
                json!({ "project": "shop", "repo": "acme/web" }),
                json!({ "project": "shop" }),
            ]
        );
    }

    const PULL: &str = "https://github.com/acme/app/pull/9";

    fn issue(number: u64) -> crate::tracker::IssueRef {
        crate::tracker::IssueRef {
            number,
            url: format!("https://github.com/acme/app/issues/{number}"),
        }
    }

    fn done(output: String) -> StepState {
        StepState::Done {
            peer: "worker".into(),
            output,
            evidence: None,
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        }
    }

    pub(super) fn record(
        id: &str,
        text: &str,
        states: Vec<(&str, StepState)>,
        plan: u64,
    ) -> RunRecord {
        let parsed = Plan::parse(text).unwrap();
        let states: BTreeMap<String, StepState> = states
            .into_iter()
            .map(|(step, state)| (step.to_owned(), state))
            .collect();
        let mut record = RunRecord::new("boss", "id", text, &parsed, &states, 0);
        record.id = id.into();
        record.plan = Some(plan);
        record.finished_unix = plan;
        record
    }

    /// Run `id` of plan `plan`, tracked on acme/app's issue #`own` with its `fix` step on
    /// #`work`: cancelled, or, `fixed`, done with pull request #9 merged and #`work` finished.
    fn tracked_run(id: &str, plan: u64, work: u64, own: u64, fixed: bool) -> RunRecord {
        let text = "fix @worker:app issue=#10 Fix it\nship after fix pr @worker:app";
        let states = if fixed {
            let merged = format!("Pull request #9 was merged: {PULL}");
            vec![("fix", done("Fixed.".into())), ("ship", done(merged))]
        } else {
            let cancelled = StepState::Cancelled {
                peer: None,
                by: "boss".into(),
                why: None,
            };
            vec![("fix", cancelled)]
        };
        let mut record = record(id, text, states, plan);
        record.tracked = Some(crate::tracker::TrackedRun {
            repo: Some("acme/app".into()),
            issue: Some(issue(own)),
            steps: BTreeMap::from([("fix".to_owned(), issue(work))]),
            completed: fixed.then(|| vec![issue(work)]),
            ..crate::tracker::TrackedRun::default()
        });
        record
    }

    /// Issue #2785: the run lists `GET /api/state` and `GET /api/runs` answer name the plan
    /// that superseded a stopped run, as the tracker finds it when it closes that run's step
    /// issues (see [`crate::tracker::superseded_by`]): plan 4's run, cancelled on issue #10,
    /// with plan 7, which did #10's work and merged pull request #9. Plan 7's own run isn't
    /// named, and neither is plan 5's, stopped on an issue no plan did.
    #[test]
    fn the_run_lists_name_the_plan_that_superseded_a_stopped_run() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        let runs = profile.runs_dir();
        tracked_run("r1", 4, 10, 11, false).save(&runs).unwrap();
        tracked_run("r3", 5, 20, 13, false).save(&runs).unwrap();
        tracked_run("r2", 7, 10, 12, true).save(&runs).unwrap();

        let by = json!({ "run": "r2", "plan": 7, "pulls": [{ "number": 9, "url": PULL }] });
        let issues = json!([{ "number": 10, "url": issue(10).url }]);
        let lists = RunLists::new(crate::runs::index::RunIndex::open(&runs));
        assert_eq!(
            lists.now(&profile).superseded,
            [json!({ "id": "r1", "by": by, "issues": issues, "others": [], "left": [] })]
        );
    }

    /// The run lists as a full read of every run record finds them: links, pending automatic
    /// resumes and superseded runs.
    fn full_read(
        profile: &Profile,
    ) -> (
        Vec<crate::runs::RunLinks>,
        Vec<crate::resume::automatic::PendingResume>,
        Vec<Value>,
    ) {
        let dir = profile.runs_dir();
        let going = going_resumes(profile);
        let links = run_links(going, RunRecord::saved_resumes(&dir));
        let auto_resumes = crate::resume::automatic::waiting_if_on(profile, &links);
        let superseded = superseded_list(crate::tracker::superseded_by(&dir));
        (links, auto_resumes, superseded)
    }

    fn derived(
        lists: &RunLists,
        profile: &Profile,
    ) -> (
        Vec<crate::runs::RunLinks>,
        Vec<crate::resume::automatic::PendingResume>,
        Vec<Value>,
    ) {
        let now = lists.now(profile);
        let now = &*now;
        (
            now.links.clone(),
            now.auto_resumes.clone(),
            now.superseded.clone(),
        )
    }

    /// Saves in `runs` a run superseded (r1, by r2), one still to supersede (r3), a run a
    /// machine stopped with a pending automatic resume (r4), and one resuming r3 (r5).
    fn save_run_lists_fixture(runs: &std::path::Path) {
        tracked_run("r1", 4, 10, 11, false).save(runs).unwrap();
        tracked_run("r2", 7, 10, 12, true).save(runs).unwrap();
        tracked_run("r3", 5, 20, 13, false).save(runs).unwrap();
        let stopped = StepState::Failed {
            peer: Some("worker".into()),
            error: "The worker went away.".into(),
            evidence: None,
            verified: false,
            model: None,
            note: None,
            machine_stop: Some("the worker went away".into()),
            judged: None,
        };
        record("r4", "work @worker Do it", vec![("work", stopped)], 8)
            .save(runs)
            .unwrap();
        std::fs::write(runs.join("r4").join("auto-resume.pending"), "").unwrap();
        let mut resuming = record("r5", "work @worker Do it", vec![], 9);
        resuming.resumes = Some("r3".into());
        resuming.save(runs).unwrap();
    }

    /// #3364: the run lists worked out from the runs index match a full read of every record:
    /// at first, after a run is saved (r6, which resumes r4, so its automatic resume goes),
    /// after another process writes a run folder itself (r7, which supersedes r3), and after
    /// another process removes run folders (r2, which superseded r1, and r5, which resumed
    /// r3). What another process does shows with no change said (see [`RunLists::changed`]).
    #[test]
    fn the_run_lists_from_the_runs_index_match_a_full_read_of_the_records() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        let runs = profile.runs_dir();
        save_run_lists_fixture(&runs);
        let lists = RunLists::new(crate::runs::index::RunIndex::open(&runs));
        let first = derived(&lists, &profile);
        assert_eq!(first, full_read(&profile));
        let (links, auto_resumes, superseded) = &first;
        assert_eq!(links.len(), 2, "{links:?}");
        assert_eq!(auto_resumes.len(), 1, "{auto_resumes:?}");
        assert_eq!(superseded.len(), 1, "{superseded:?}");

        let mut saved = record("r6", "work @worker Do it", vec![], 10);
        saved.resumes = Some("r4".into());
        saved.save(&runs).unwrap();
        lists.changed();
        let (links, auto_resumes, superseded) = derived(&lists, &profile);
        assert_eq!(
            (&links, &auto_resumes, &superseded),
            (&full_read(&profile).0, &Vec::new(), &first.2)
        );
        assert_eq!(links.len(), 4, "{links:?}");

        let elsewhere = tempfile::tempdir().unwrap();
        tracked_run("r7", 11, 20, 14, true)
            .save(elsewhere.path())
            .unwrap();
        std::fs::create_dir_all(runs.join("r7")).unwrap();
        std::fs::copy(
            elsewhere.path().join("r7").join("run.json"),
            runs.join("r7").join("run.json"),
        )
        .unwrap();
        let now = derived(&lists, &profile);
        assert_eq!(now, full_read(&profile));
        let ids = |superseded: &[Value]| -> Vec<Value> {
            superseded.iter().map(|s| s["id"].clone()).collect()
        };
        assert_eq!(ids(&now.2), [json!("r1"), json!("r3")]);

        for id in ["r2", "r5"] {
            std::fs::remove_dir_all(runs.join(id)).unwrap();
        }
        let now = derived(&lists, &profile);
        assert_eq!(now, full_read(&profile));
        assert_eq!(ids(&now.2), [json!("r3")], "r1's superseder went");
        let mut linked: Vec<&str> = now.0.iter().map(|l| l.id.as_str()).collect();
        linked.sort();
        assert_eq!(linked, ["r4", "r6"], "r5's link to r3 went: {:?}", now.0);
    }

    /// #3364: after a run is saved, the run lists are worked out again without reading any
    /// record: the index read none, and the older records, spoiled on disk, still count as
    /// they were.
    #[test]
    fn after_a_run_is_saved_the_run_lists_read_no_other_record() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        let runs = profile.runs_dir();
        save_run_lists_fixture(&runs);
        let index = crate::runs::index::RunIndex::open(&runs);
        let lists = RunLists::new(index.clone());
        derived(&lists, &profile);
        let reads = index.records_read();

        let mut saved = record("r6", "work @worker Do it", vec![], 10);
        saved.resumes = Some("r1".into());
        saved.save(&runs).unwrap();
        let expected = full_read(&profile);
        for id in ["r1", "r2", "r3", "r4", "r5"] {
            std::fs::write(runs.join(id).join("run.json"), "{}").unwrap();
        }
        lists.changed();
        assert_eq!(derived(&lists, &profile), expected);
        assert_eq!(index.records_read(), reads, "no record was read");
    }

    /// #3364: a resuming run that ends while the run lists are worked out keeps its links: its
    /// checkpoint, read first, goes and its record comes before the runs index is read.
    #[test]
    fn a_resuming_run_that_ends_while_the_run_lists_are_read_keeps_its_links() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        let runs = profile.runs_dir();
        save_run_lists_fixture(&runs);
        let going = profile.runs_in_progress_dir();
        PlanProgress {
            run_id: "r6".into(),
            plan: 10,
            resumes: Some(crate::resume::Resuming {
                run: "r4".into(),
                ..Default::default()
            }),
            ..PlanProgress::default()
        }
        .save(&going);
        let lists = RunLists::new(crate::runs::index::RunIndex::open(&runs));
        let handoff_runs = runs.clone();
        *lists.between_reads.lock().unwrap() = Some(Box::new(move || {
            let mut saved = record("r6", "work @worker Do it", vec![], 10);
            saved.resumes = Some("r4".into());
            saved.save(&handoff_runs).unwrap();
            std::fs::remove_file(PlanProgress::path(&going, 10)).unwrap();
        }));
        let (links, _, _) = derived(&lists, &profile);
        let r6 = links.iter().find(|l| l.id == "r6");
        assert_eq!(
            r6.and_then(|l| l.resumes.as_deref()),
            Some("r4"),
            "{links:?}"
        );
        assert_eq!(links, full_read(&profile).0);
    }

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

    /// Issue #4360: a running run's checkpoint keeps its tasks' timeout clocks, which its resume
    /// takes up, and drops the clock of a task it no longer waits for. A checkpoint an earlier
    /// release kept has none, and still loads and resumes.
    #[test]
    fn a_running_runs_checkpoint_keeps_its_tasks_timeout_clocks() {
        let sent = |task_id: u64| {
            serde_json::from_value::<crate::plan::SentStep>(serde_json::json!({
                "peer": "w1",
                "task_id": task_id,
                "kind": "task",
                "task": crate::LlmTask::new(crate::Provider::Copilot, "x"),
            }))
            .unwrap()
        };
        let clock = |task_id: u64| {
            serde_json::from_value::<crate::plan::KeptClock>(serde_json::json!({
                "task_id": task_id, "limit": 3600, "as_of_ms": 5_000, "clock": {"runs": true},
            }))
            .unwrap()
        };
        let mut kept = PlanProgress::default();
        kept.sent.insert("build".into(), sent(7));
        kept.sent.insert("docs".into(), sent(8));
        let now = [
            ("build".to_owned(), clock(7)),
            ("docs".to_owned(), clock(8)),
        ];
        kept.clocks(&now.into());
        let read = |kept: &PlanProgress| -> PlanProgress {
            serde_json::from_value(serde_json::to_value(kept).unwrap()).unwrap()
        };
        let resumed = read(&kept).resume();
        assert_eq!(resumed.clocks.len(), 2);
        assert_eq!(resumed.clocks["build"], clock(7));

        kept.sent.remove("docs");
        kept.clocks(&[("build".to_owned(), clock(7))].into());
        assert_eq!(read(&kept).clocks.keys().collect::<Vec<_>>(), ["build"]);

        let mut older = serde_json::to_value(&kept).unwrap();
        older.as_object_mut().unwrap().remove("clocks").unwrap();
        let older: PlanProgress = serde_json::from_value(older).unwrap();
        let resumed = older.resume();
        assert!(resumed.clocks.is_empty() && resumed.sent.contains_key("build"));
    }

    /// A run a schedule started keeps that schedule's run in its checkpoint, so it is still
    /// that schedule's after a restart, even when another schedule runs the same plan. A
    /// checkpoint an older release kept has none: its origin alone ties it to no schedule.
    #[test]
    fn a_scheduled_runs_checkpoint_keeps_its_own_schedule_across_a_restart() {
        use crate::schedule::ScheduleLink;
        let dir = tempfile::tempdir().unwrap();
        let text = "check @worker Report the health of the service";
        let link = |name: &str, created_unix| ScheduleLink {
            name: name.into(),
            id: format!("id-{name}"),
            created_unix,
            run_unix: 1_700_000_000,
        };
        for (plan, run, schedule) in [
            (4, "run-a", link("nightly", 100)),
            (5, "run-b", link("hourly", 100)),
        ] {
            PlanProgress {
                run_id: run.into(),
                text: text.into(),
                plan,
                via: Some(plan_runs::SCHEDULE_VIA.into()),
                schedule: Some(schedule),
                ..PlanProgress::default()
            }
            .save(dir.path());
        }
        let reload = |plan| -> PlanProgress {
            serde_json::from_slice(&std::fs::read(PlanProgress::path(dir.path(), plan)).unwrap())
                .unwrap()
        };
        let (a, b) = (reload(4), reload(5));
        assert_eq!(
            (a.run_id.as_str(), a.schedule),
            ("run-a", Some(link("nightly", 100)))
        );
        assert_eq!(
            (b.run_id.as_str(), b.schedule),
            ("run-b", Some(link("hourly", 100)))
        );

        let legacy = serde_json::json!({
            "run_id": "run-old",
            "text": text,
            "started": 1,
            "plan": 6,
            "steps": {},
            "via": "Schedule",
        });
        let legacy: PlanProgress = serde_json::from_value(legacy).unwrap();
        assert_eq!(legacy.via.as_deref(), Some(plan_runs::SCHEDULE_VIA));
        assert_eq!(
            legacy.schedule, None,
            "no link is made up from its origin or plan"
        );
        let unscheduled = serde_json::to_value(PlanProgress::default()).unwrap();
        assert!(unscheduled.get("schedule").is_none(), "{unscheduled}");
    }

    /// Issue #2962: a step tried again now is kept so in the run's checkpoint at once, with the
    /// steps skipped behind it: after a restart, the run sends them again, not as they ended,
    /// and the step still runs with twice the timeout that cut it short.
    #[test]
    fn a_step_tried_again_now_stays_so_after_a_restart() {
        use crate::plan::retry_now::{CutWork, retry};
        use crate::plan::{NotEligible, Plan, Retries, RunRetries};
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let dir = profile.runs_in_progress_dir();
        let text = "a @w:app timeout=1h Build it\nb @w:app Keep going\nc after a @w:app Then";
        let failed = StepState::Failed {
            peer: Some("w".into()),
            error: "cancelled: it took longer than its timeout=1h".into(),
            evidence: None,
            verified: false,
            model: None,
            note: None,
            machine_stop: None,
            judged: None,
        };
        let skipped = StepState::Skipped {
            reason: "step a did not succeed".into(),
        };
        let kept = Arc::new(Mutex::new(PlanProgress {
            run_id: "run-1".into(),
            text: text.into(),
            plan: 4,
            ..PlanProgress::default()
        }));
        {
            let mut kept = kept.lock().unwrap();
            kept.step("a", &failed);
            kept.step("c", &skipped);
            kept.save(&dir);
        }
        let retries = RunRetries::new(Retries::default());
        let keeping = (kept.clone(), dir.clone());
        retries.set_keep(move |now, again| {
            let mut kept = keeping.0.lock().unwrap();
            kept.retried(now, again);
            kept.save(&keeping.1);
        });
        let work = CutWork {
            peer: "w".into(),
            task_id: Some(7),
            edits: 3,
            files: vec!["src/lib.rs".into()],
            ..CutWork::default()
        };
        retries.cut("a", work);
        let plan = Plan::parse(text).unwrap();
        let mut states = kept.lock().unwrap().resume().finished;
        let retried = retry(&plan, &mut states, &retries.now(), "a").unwrap();
        assert_eq!(retried.taken_back, ["c"]);
        retries.retried("a", retried);

        // The boss restarts: the run goes on from its checkpoint.
        let bytes = std::fs::read(PlanProgress::path(&dir, 4)).unwrap();
        let reloaded: PlanProgress = serde_json::from_slice(&bytes).unwrap();
        assert!(reloaded.resume().finished.is_empty(), "a and c run again");
        let again = RunRetries::new(reloaded.retries).of("a").unwrap();
        assert_eq!((again.cut_at, again.timeout), (3600, 7200));
        assert_eq!(again.work.task_id, Some(7));
        assert!(again.work.files.iter().any(|file| file == "src/lib.rs"));
        assert_eq!(
            crate::resume::retries::retry_now(&profile, "run-1", "a").unwrap_err(),
            NotEligible::NotTimedOut,
            "it runs again: there is nothing to try again"
        );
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

    pub(super) fn task(id: u64, status: &'static str, plan: Option<u64>) -> TaskView {
        TaskView {
            id,
            provider: Provider::Copilot,
            model: None,
            usage: None,
            prompt: String::new(),
            target: String::new(),
            folder: None,
            status,
            output: None,
            started_ms: 0,
            finished_ms: None,
            stopped_ms: None,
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
            shape: StepShape::default(),
            paused: StepPauses::default(),
            card: StepCard::default(),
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
}
