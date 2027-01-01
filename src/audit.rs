//! Audit log of tasks peers asked this agent to run: one JSON object per line in the
//! profile's `audit.jsonl`. Records who asked, which provider, the access granted,
//! the outcome and how long it took. The prompt itself is not stored, only its
//! SHA-256 and length, so the log can be kept without holding peers' prompts; the images
//! sent with it are named by their name, size and SHA-256, never their content.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::factory::routing::Fallback;
use crate::llm::{Access, LlmTask, Provider, Usage};

pub mod search;

const MAX_ERROR_CHARS: usize = 300;

/// Woken whenever a record is appended to an audit log, so an audit sink
/// ([`crate::audit_export`]) sends it as it's written rather than at its next poll.
pub(crate) static WRITTEN: tokio::sync::Notify = tokio::sync::Notify::const_new();

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Ran and returned a result.
    Done,
    /// Ran and failed.
    Failed,
    /// Stopped because the requesting peer cancelled it or disconnected.
    Cancelled,
    /// Not run: not allowed to delegate, over the hourly limit, or provider not served.
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    /// Unix time in milliseconds when the request arrived.
    pub ts_ms: u64,
    pub peer: String,
    pub peer_id: String,
    pub task_id: u64,
    pub provider: Provider,
    /// Shared folder the task asked for.
    #[serde(default)]
    pub share: String,
    /// Access the task ran with (`None` when refused).
    pub access: Option<Access>,
    pub outcome: Outcome,
    /// Its requester cancelled it as its plan step reached its timeout: a resume of the step's
    /// run may go on from the work it left (#4837).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub timed_out: bool,
    pub duration_ms: u64,
    pub prompt_sha256: String,
    pub prompt_chars: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// What it was part of on the peer's side, e.g. "step fix of run 20261121-…".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// A team step: it ran the folder's team plan on this agent's own peers rather
    /// than a model of `provider`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub team: bool,
    /// The model that did the work, as its provider said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Another evaluated route did the work after the requested route failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<Fallback>,
    /// What the work used, as its provider reported it (none if it reported none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// The factory agent it ran as, `name@version`: a deployed agent's release, or the agent
    /// a plan step acted as (see [`crate::factory`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The model attempts it took.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<u32>,
    /// Its checks, as its runtime ran them after the model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<CheckTally>,
    /// Processes found eligible for cleanup in the workspace when its last task ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_processes: Option<WorkspaceProcesses>,
    /// What refused it, when a deployed agent's rules did: `budget`, `canary`, `stopped`
    /// or `release` (its release can't run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused_by: Option<String>,
    /// The model's answer or the release policy's reason for a delegated plan sign-off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_note: Option<String>,
    /// Not a task: the boss merged a plan's pull request for its owner (`origin` says which).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub automatic_merge: bool,
    /// The requester is another person's peer: their GitHub account, as this agent's
    /// allowlist names it for the peer whose key the connection proved (see
    /// [`crate::trust::TrustedPeer::other_person`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The owner's MCP servers the task was given, which run with the owner's credentials.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<String>,
    /// The images sent with the message, each by its name, type, size and SHA-256: never their
    /// content (see [`crate::images`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<crate::images::ImageRef>,
}

/// How many of a task's checks passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckTally {
    pub passed: u32,
    pub total: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceProcesses {
    pub count: usize,
    /// Distinct program names, not their command lines.
    pub programs: Vec<String>,
}

/// A task a deployed agent's own rules refused, with what refused it (`budget`, `canary`,
/// `stopped`, `release`), so its audit entry says so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub by: &'static str,
    pub message: String,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refusal {}

/// What refused `error`'s task, if a deployed agent's rules did.
pub fn refused_by(error: &anyhow::Error) -> Option<&'static str> {
    error
        .chain()
        .find_map(|e| e.downcast_ref::<Refusal>())
        .map(|r| r.by)
}

/// These fixed reasons are safe to store. The details are for the requester only.
#[derive(Debug, Clone, Copy)]
pub(crate) enum QuestionFailure {
    Selection,
    TimedOut,
    Cancelled,
}

#[derive(Debug)]
struct QuestionError {
    kind: QuestionFailure,
    detail: String,
}

impl std::fmt::Display for QuestionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for QuestionError {}

impl QuestionFailure {
    pub(crate) fn with_detail(self, detail: String) -> anyhow::Error {
        QuestionError { kind: self, detail }.into()
    }

    fn summary(error: &anyhow::Error) -> &'static str {
        match error
            .downcast_ref::<QuestionError>()
            .map(|error| error.kind)
        {
            Some(Self::Selection) => "the model or effort isn't allowed",
            Some(Self::TimedOut) => "it timed out",
            Some(Self::Cancelled) => "it was cancelled",
            None if error.is::<tokio::time::error::Elapsed>() => "it timed out",
            None => "the provider failed",
        }
    }
}

impl AuditEntry {
    /// `started` is when the request arrived; the duration is measured up to now.
    pub fn new(
        peer: &str,
        peer_id: &EndpointId,
        task_id: u64,
        task: &LlmTask,
        access: Option<Access>,
        result: &anyhow::Result<String>,
        started: SystemTime,
    ) -> Self {
        Self::from_result(
            peer,
            peer_id,
            task_id,
            task,
            access,
            result.as_ref().map(|_| ()),
            started,
        )
    }

    pub(crate) fn from_result(
        peer: &str,
        peer_id: &EndpointId,
        task_id: u64,
        task: &LlmTask,
        access: Option<Access>,
        result: Result<(), &anyhow::Error>,
        started: SystemTime,
    ) -> Self {
        let duration = started.elapsed().unwrap_or_default();
        let outcome = match (access, result) {
            (None, _) => Outcome::Refused,
            (Some(_), Ok(_)) => Outcome::Done,
            (Some(_), Err(_)) => Outcome::Failed,
        };
        let error = result.err().map(|error| {
            if task.question_only {
                QuestionFailure::summary(error).to_owned()
            } else {
                let text = format!("{error:#}");
                text.chars().take(MAX_ERROR_CHARS).collect()
            }
        });
        Self {
            ts_ms: started
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            peer: peer.to_owned(),
            peer_id: peer_id.to_string(),
            task_id,
            provider: task.provider,
            share: task
                .share
                .clone()
                .unwrap_or_else(|| crate::shares::DATA_SHARE.to_owned()),
            access,
            outcome,
            timed_out: false,
            duration_ms: duration.as_millis() as u64,
            prompt_sha256: data_encoding::HEXLOWER.encode(&Sha256::digest(task.prompt.as_bytes())),
            prompt_chars: task.prompt.chars().count(),
            error,
            origin: None,
            team: task.team.is_some(),
            model: None,
            fallback: None,
            usage: None,
            agent: task.agent.clone(),
            attempts: None,
            checks: None,
            workspace_processes: None,
            refused_by: None,
            approval_note: None,
            automatic_merge: false,
            account: None,
            mcp: Vec::new(),
            images: crate::images::told(&task.images),
        }
    }

    /// The entry, naming `images`, the images sent with its message, by name, type, size and
    /// SHA-256 only.
    pub fn with_images(mut self, images: &[crate::images::ImageRef]) -> Self {
        self.images = images.to_vec();
        self
    }

    /// Whether it records the boss merging a plan's pull request rather than a task. Entries
    /// from before the flag are known by the text the boss recorded.
    pub fn is_automatic_merge(&self) -> bool {
        self.automatic_merge
            || self
                .origin
                .as_deref()
                .is_some_and(|origin| origin.starts_with(MERGE_RECORD))
    }
}

/// How the boss's record of an automatic merge starts (see [`AuditEntry::is_automatic_merge`]).
pub const MERGE_RECORD: &str = "The boss automatically merged ";

/// What one peer's tasks on one provider used, summed from audit entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageTotal {
    pub peer: String,
    pub provider: Provider,
    /// How many of its tasks reported usage.
    pub tasks: usize,
    pub usage: Usage,
}

/// The usage of `entries` summed per peer and provider, by peer then provider. Tasks
/// that reported none count in none.
pub fn usage_totals(entries: &[AuditEntry]) -> Vec<UsageTotal> {
    let mut totals: BTreeMap<(&str, Provider), (usize, Usage)> = BTreeMap::new();
    for entry in entries {
        if let Some(usage) = &entry.usage {
            let total = totals.entry((&entry.peer, entry.provider)).or_default();
            total.0 += 1;
            total.1 = total.1.plus(usage);
        }
    }
    totals
        .into_iter()
        .map(|((peer, provider), (tasks, usage))| UsageTotal {
            peer: peer.to_owned(),
            provider,
            tasks,
            usage,
        })
        .collect()
}

/// Another person whose peers acted with this owner's accounts (#1210), for the Health
/// card: their account, which of their peers did, the tasks given the owner's MCP servers
/// and the Work IQ calls made for them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PersonAsYou {
    pub account: String,
    pub peers: Vec<String>,
    pub mcp_tasks: usize,
    pub servers: Vec<String>,
    pub workiq_calls: usize,
}

/// The people in `tasks` (given MCP servers) and `workiq` (Work IQ calls) audited with an
/// account, by account (the same whatever its case).
pub fn people_as_you(
    tasks: &[AuditEntry],
    workiq: &[crate::workiq::audit::Entry],
) -> Vec<PersonAsYou> {
    fn add(list: &mut Vec<String>, item: &str) {
        if !list.iter().any(|i| i == item) {
            list.push(item.to_owned());
        }
    }
    fn person<'a>(
        people: &'a mut BTreeMap<String, PersonAsYou>,
        account: &str,
        peer: &str,
    ) -> &'a mut PersonAsYou {
        let person = people
            .entry(account.to_lowercase())
            .or_insert_with(|| PersonAsYou {
                account: account.to_owned(),
                ..PersonAsYou::default()
            });
        add(&mut person.peers, peer);
        person
    }
    let mut people: BTreeMap<String, PersonAsYou> = BTreeMap::new();
    for entry in tasks.iter().filter(|e| !e.mcp.is_empty()) {
        if let Some(account) = &entry.account {
            let person = person(&mut people, account, &entry.peer);
            person.mcp_tasks += 1;
            for server in &entry.mcp {
                add(&mut person.servers, server);
            }
        }
    }
    for entry in workiq {
        if let Some(account) = &entry.account {
            person(&mut people, account, &entry.audience).workiq_calls += 1;
        }
    }
    people.into_values().collect()
}

/// Append-only audit log file.
pub struct AuditLog {
    path: PathBuf,
    lock: Mutex<()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseEvent {
    Pause,
    Resume,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct PauseRecord {
    pub ts_ms: u64,
    pub event: PauseEvent,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ControlRecord {
    pub ts_ms: u64,
    pub requested_by: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requester: Option<iroh::EndpointId>,
    pub state: crate::protocol::ControlState,
    pub status: crate::protocol::ControlStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<crate::protocol::ControlOrigin>,
}

/// That the stand-in decided a question, with the kind of decision only: who asked, what, and
/// the reply stay in the stand-in's owner-only log (see [`crate::standin::log`]).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct StandInRecord {
    pub ts_ms: u64,
    pub standin: crate::standin::Decision,
}

/// What changed about the boss's merges (#1125).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeHoldEvent {
    /// One pull request step's merge was held.
    Hold,
    /// That hold was released.
    Release,
    /// Every merge was held.
    Freeze,
    /// That was ended; single holds stay.
    Thaw,
    /// A step of a plan run was held (#1035): only a resume that carries a hold over says it
    /// (#2454).
    StepHold,
}

/// Where a merge hold, release, pause, resume or change to a plan's waits came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanActionFrom {
    WebUi,
    CommandLine,
    Api,
    Lead,
    /// An Idea whose pause or resume took its running plan along (#4359).
    Idea,
}

pub use PlanActionFrom as MergeHoldFrom;

impl PlanActionFrom {
    /// In words: "the web UI", "the command line", "the API", "the lead tools" or "an Idea".
    pub fn words(self) -> &'static str {
        match self {
            Self::WebUi => "the web UI",
            Self::CommandLine => "the command line",
            Self::Api => "the API",
            Self::Lead => "the lead tools",
            Self::Idea => "an Idea",
        }
    }
}

/// A page of the web UI that pauses and resumes plans, as its requests name it (#4359).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiPage {
    Tasks,
    Lead,
}

/// Which web UI page or Idea a pause or resume came from, when that is known (#4359).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PausePlace {
    Page(UiPage),
    /// By its ID.
    Idea(String),
}

/// Where a pause or resume by `by` came from, in words: "the web UI, Tasks page", "the CLI",
/// "the API", an Idea by its ID ("idea-3"), or the lead session as `by` names it.
pub fn pause_source(from: PlanActionFrom, place: Option<&PausePlace>, by: &str) -> String {
    match (from, place) {
        (PlanActionFrom::WebUi, Some(PausePlace::Page(page))) => {
            let page = match page {
                UiPage::Tasks => "Tasks",
                UiPage::Lead => "Lead",
            };
            format!("the web UI, {page} page")
        }
        (PlanActionFrom::CommandLine, _) => "the CLI".to_owned(),
        (PlanActionFrom::Lead, _) => by.to_owned(),
        (PlanActionFrom::Idea, Some(PausePlace::Idea(id))) => id.clone(),
        _ => from.words().to_owned(),
    }
}

/// What happened to a plan's or a step's pause.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanPauseEvent {
    Pause,
    Resume,
}

/// That a running plan, or one of its steps, was paused or resumed, by whom, and where (#4359).
/// A request that was refused, such as one to pause a paused plan, has no record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanPauseRecord {
    pub ts_ms: u64,
    pub plan_pause: PlanPauseEvent,
    pub by: String,
    pub from: PlanActionFrom,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<PausePlace>,
    pub plan: u64,
    pub run: String,
    /// The step, when not the whole plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    /// What the pause holds until a resume, or what the resume lets go on, in words.
    pub held: String,
}

impl PlanPauseRecord {
    /// The record in words, as the feed and `proofkin audit` say it: "Paused plan 12 (from the
    /// web UI): no step starts until you resume it." It names another GitHub account the owner
    /// lets use the web UI: "(by peer bob, from the web UI)".
    pub fn text(&self) -> String {
        let did = match self.plan_pause {
            PlanPauseEvent::Pause => "Paused",
            PlanPauseEvent::Resume => "Resumed",
        };
        let what = match &self.step {
            Some(step) => format!("step {step} of plan {}", self.plan),
            None => format!("plan {}", self.plan),
        };
        let from = pause_source(self.from, self.place.as_ref(), &self.by);
        let by = if self.by.starts_with("peer ") {
            format!("by {}, ", self.by)
        } else {
            String::new()
        };
        format!("{did} {what} ({by}from {from}): {}.", self.held)
    }
}

/// That a pull request's merge, or every merge, was held or released, by whom, and where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeHoldRecord {
    pub ts_ms: u64,
    pub merge_hold: MergeHoldEvent,
    pub by: String,
    /// Where it came from; none for the plan's own `merge=hold` and records before #1198.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<MergeHoldFrom>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    /// The pull request's URL, once it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull: Option<String>,
    /// The run whose hold a run that resumes it carried over (#2454): the hold is that run's,
    /// with its who, from where and since when.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carried: Option<HoldCarried>,
}

/// The run a hold was carried over from by a run that resumes it (#2454), and its plan ID when
/// it had one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HoldCarried {
    pub run: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<u64>,
}

impl MergeHoldRecord {
    /// The record in words, as the feed and `proofkin audit` say it.
    pub fn text(&self) -> String {
        let what = match self.merge_hold {
            MergeHoldEvent::Hold => "Merge held",
            MergeHoldEvent::Release => "Merge hold released",
            MergeHoldEvent::Freeze => "All merges held",
            MergeHoldEvent::Thaw => "All merges released (single holds stay)",
            MergeHoldEvent::StepHold => "Step held",
        };
        let mut text = format!("{what} by {}", self.by);
        if let Some(from) = self.from {
            text.push_str(&format!(" from {}", from.words()));
        }
        if let Some(step) = &self.step {
            text.push_str(&format!(": step {step}"));
            if let Some(run) = &self.run {
                text.push_str(&format!(" of run {run}"));
            }
        }
        if let Some(pull) = &self.pull {
            text.push_str(&format!(" ({pull})"));
        }
        if let Some(carried) = &self.carried {
            match carried.plan {
                Some(plan) => text.push_str(&format!(
                    ", carried over from plan {plan}'s run {}",
                    carried.run
                )),
                None => text.push_str(&format!(", carried over from run {}", carried.run)),
            }
        }
        text
    }
}

/// That this agent's limits changed, who changed them and how: its owner, or a controlling
/// boss within its owner's ranges.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LimitsRecord {
    pub ts_ms: u64,
    /// The profile name of its owner, or the boss's name.
    pub limits_by: String,
    /// The boss, when one changed them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requester: Option<iroh::EndpointId>,
    /// The limits set, those left out unchanged.
    #[serde(
        default,
        skip_serializing_if = "crate::protocol::ResourceLimits::is_empty"
    )]
    pub limits: crate::protocol::ResourceLimits,
    /// The owner's ranges for a controlling boss set.
    #[serde(
        default,
        skip_serializing_if = "crate::protocol::LimitRanges::is_empty"
    )]
    pub ranges: crate::protocol::LimitRanges,
    /// Whether it first went back: a boss to its owner's values, an owner to the defaults.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reset: bool,
}

impl LimitsRecord {
    /// In words: "boss set this agent's limits: tasks at once 3", "boss reset this agent's
    /// limits to its owner's values".
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if self.reset {
            parts.push(if self.requester.is_some() {
                "back to its owner's values".to_owned()
            } else {
                "back to the defaults".to_owned()
            });
        }
        if !self.limits.is_empty() {
            parts.push(self.limits.changed().join(", "));
        }
        if !self.ranges.is_empty() {
            parts.push(self.ranges.summary());
        }
        format!(
            "{} set this agent's limits: {}",
            self.limits_by,
            parts.join("; ")
        )
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AuditRecord {
    Task(Box<AuditEntry>),
    Pause(PauseRecord),
    Control(ControlRecord),
    StandIn(StandInRecord),
    MergeHold(MergeHoldRecord),
    Limits(LimitsRecord),
    PeerReview(Box<PeerReviewRecord>),
    PeerApproval(Box<PeerApprovalRecord>),
    PeerAccount(Box<PeerAccountRecord>),
    KnowledgeShare(Box<KnowledgeShareRecord>),
    Conversation(ConversationRecord),
    ChatAction(Box<ChatActionRecord>),
    PlanPriority(PlanPriorityRecord),
    PlanWait(PlanWaitRecord),
    PlanPause(PlanPauseRecord),
    ChatToolAction(Box<ChatToolActionRecord>),
    PeerName(Box<PeerNameRecord>),
    FixMain(FixMainRecord),
    OwnerMerge(Box<OwnerMergeRecord>),
    InboxCall(Box<InboxCallRecord>),
    ChatMemory(Box<ChatMemoryRecord>),
    InboxRun(Box<InboxRunRecord>),
    InboxAct(Box<InboxActRecord>),
    InboxDelete(Box<InboxDeleteRecord>),
    InboxDone(Box<InboxDoneRecord>),
    BranchRemoved(Box<BranchRemovedRecord>),
    WorkerEdit(Box<WorkerEditRecord>),
}

/// That this digital worker's owner changed how it is set up, from their web UI (#4325, see
/// [`crate::workers::edit`]): in the worker's own log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerEditRecord {
    pub ts_ms: u64,
    /// What changed, in words, such as "folder desk added".
    pub worker_edit: Vec<String>,
    /// Who changed it: the owner's profile name.
    pub by: String,
}

impl WorkerEditRecord {
    /// In words: "Changed by alice: role set to "Reviews"; folder desk added".
    pub fn describe(&self) -> String {
        format!("Changed by {}: {}", self.by, self.worker_edit.join("; "))
    }
}

/// That this agent's housekeeping deleted a local task branch (#4182, see
/// [`crate::housekeeping`]), and why. It never deletes one on the repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchRemovedRecord {
    pub ts_ms: u64,
    /// The branch's name.
    pub branch_removed: String,
    /// The shared folder it was in.
    pub folder: String,
    pub why: String,
}

impl BranchRemovedRecord {
    pub fn describe(&self) -> String {
        format!(
            "Housekeeping removed task branch {} of folder {}: {}",
            self.branch_removed, self.folder, self.why
        )
    }
}

/// That this agent's owner changed the name its web UI shows a peer by (#1890, see
/// [`crate::peer_names`]): recorded under the peer's real name, with who changed it by the
/// profile's name. Nothing of it goes to the peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerNameRecord {
    pub ts_ms: u64,
    pub peer_name: PeerNameChange,
    /// The peer's real name, on the allowlist, and its key.
    pub peer: String,
    pub peer_id: iroh::EndpointId,
    /// The name it is shown as now; none once cleared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown_as: Option<String>,
    /// The name it was shown as before, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<String>,
    /// Who changed it: the profile's name.
    pub by: String,
}

/// How the name the web UI shows a peer by changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerNameChange {
    /// It is shown by a name its owner gave it.
    Set,
    /// It is shown by its real name again.
    Cleared,
}

impl PeerNameRecord {
    /// In words: "belton-devbox-office2 shown as \"Office 2\" by alice", "belton-devbox-office2
    /// shown by its real name again (was \"Office 2\") by alice".
    pub fn describe(&self) -> String {
        let shown = match (&self.peer_name, &self.shown_as) {
            (PeerNameChange::Set, Some(name)) => format!("shown as {name:?}"),
            _ => "shown by its real name again".to_owned(),
        };
        let was = self
            .was
            .as_ref()
            .map_or_else(String::new, |was| format!(" (was {was:?})"));
        format!("{} {shown}{was} by {}", self.peer, self.by)
    }
}

/// What the boss did of its own with a `P0` issue of a repository it links (#1879, Fix main
/// first, see [`crate::fix_main`]): it took the issue, found it flaky or a real break, started
/// no other plan for it, or none at all, or started its plan; it proposed reverting the pull request that broke
/// main, and the owner approved or declined it; or the owner had a held pull request merge
/// anyway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixMainRecord {
    pub ts_ms: u64,
    pub fix_main: FixMainEvent,
    /// The issue's repository (`owner/name`) and number.
    pub repo: String,
    pub issue: u64,
    /// The plan it started, by its id on this agent, and its priority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<crate::plan::Priority>,
    /// The pull request of the repository it is about: the one to revert, or the one released.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull: Option<u64>,
}

/// What the boss did with a `P0` issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FixMainEvent {
    Taken,
    Flaky,
    Real,
    /// Main recovered before a plan: the boss closed the issue, drafting no plan and holding no
    /// merge.
    Recovered,
    /// Its only failure was GitHub's or a slow runner's: jobs GitHub cancelled after they ran
    /// past its time limit (#3120), or whose step timed out (#4336), passed when re-run. The
    /// boss closed the issue, drafting no plan and labeling nothing flaky.
    GithubFailure,
    /// A plan already fixing main takes it into account, or the plan it names works on it
    /// already (#3851): no other plan starts.
    Joined,
    /// It was closed, or lost its `P0`, while its plan was drafted: that plan didn't start
    /// (#3851).
    Dropped,
    Planned,
    /// The fix's find step ended without identifying a pull request to revert.
    NoPullToRevert,
    /// No fix merged within the limit: the boss proposed reverting the pull request that broke
    /// main, and asked the owner.
    RevertProposed,
    RevertApproved,
    RevertDeclined,
    /// The boss started the plan that reverts it.
    Reverting,
    /// The owner had a pull request the issue held merge anyway.
    MergeAnyway,
    /// A plan that worked on it passed, its pull requests merged, and main is green again: the
    /// boss closed the step issues that ended runs on it left open, and the issue if it was open.
    Resolved,
}

impl FixMainRecord {
    /// In words: "The boss took P0 issue acme/app#7 (Fix main first)".
    pub fn describe(&self) -> String {
        let issue = format!("{}#{}", self.repo, self.issue);
        let pull = self
            .pull
            .map_or_else(|| "a pull request".to_owned(), |pull| format!("#{pull}"));
        let plan = self
            .plan
            .map_or_else(|| "a plan".to_owned(), |plan| format!("plan {plan}"));
        match self.fix_main {
            FixMainEvent::Taken => format!("The boss took P0 issue {issue} (Fix main first)"),
            FixMainEvent::Flaky => {
                format!("The boss found {issue} flaky: labeled it flaky and removed P0")
            }
            FixMainEvent::Real => format!("The boss found {issue} a real break of main"),
            FixMainEvent::Recovered => format!(
                "Main of {} recovered: the boss closed {issue}, drafting no plan and holding no \
                 merge",
                self.repo
            ),
            FixMainEvent::GithubFailure => format!(
                "The boss found {issue} GitHub's or a slow runner's failure, not the tests': the \
                 jobs that ran past a time limit passed when re-run, so it closed the issue, \
                 drafting no plan"
            ),
            FixMainEvent::Joined if self.plan.is_some() => {
                format!("The boss started no other plan for {issue}: {plan} works on it already")
            }
            FixMainEvent::Dropped => format!(
                "The boss started no plan for {issue}: it was closed, or lost its P0, while its \
                 plan was drafted"
            ),
            FixMainEvent::Joined => format!(
                "The boss started no other plan for {issue}: the plan already fixing main takes \
                 it into account"
            ),
            FixMainEvent::Planned => {
                let priority = self
                    .priority
                    .map(|p| format!(" at priority {p}"))
                    .unwrap_or_default();
                format!("The boss started {plan}{priority} for {issue}")
            }
            FixMainEvent::NoPullToRevert => {
                format!("For {issue}, {plan} found no pull request to revert, so the owner decides")
            }
            FixMainEvent::RevertProposed => format!(
                "No fix of {issue} merged in time: the boss proposed reverting {pull} and asked \
                 the owner"
            ),
            FixMainEvent::RevertApproved => {
                format!("The owner approved reverting {pull}, which broke main ({issue})")
            }
            FixMainEvent::RevertDeclined => {
                format!("The owner declined reverting {pull}, which broke main ({issue})")
            }
            FixMainEvent::Reverting => {
                format!("The boss started {plan} to revert {pull} for {issue}")
            }
            FixMainEvent::MergeAnyway => format!(
                "The owner released {pull} from the merge hold of {issue}: merge anyway, though \
                 main is failing"
            ),
            FixMainEvent::Resolved => format!(
                "{issue} is fixed by {plan} and main is green again: the boss closed the step \
                 issues earlier runs left open, and the issue"
            ),
        }
    }
}

/// A pull request step's `.proofkin/` change whose merge the boss left to its owner (#3040):
/// the owner approved it with Merge as owner, and the boss merges it through the merge queue;
/// or the boss dropped that approval because the change in `.proofkin/` differed at a later
/// head. With the files and the hash of the change approved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerMergeRecord {
    pub ts_ms: u64,
    pub owner_merge: OwnerMergeEvent,
    /// Who approved it: "you" on this computer, or the owner's GitHub account.
    pub by: String,
    pub run: String,
    pub step: String,
    /// The pull request's URL, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull: Option<String>,
    /// The head and base approved, and the files in `.proofkin/` it changes.
    pub head: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_commit: String,
    pub files: Vec<String>,
    pub diff_hash: String,
}

/// What became of an owner's approval of a `.proofkin/` change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnerMergeEvent {
    Approved,
    Dropped,
}

impl OwnerMergeRecord {
    /// In words: "you approved the .proofkin/ change of step ship (.proofkin/x.md) to merge as
    /// owner".
    pub fn describe(&self) -> String {
        let files = self.files.join(", ");
        match self.owner_merge {
            OwnerMergeEvent::Approved => format!(
                "{} approved the .proofkin/ change of step {} ({files}) to merge as owner",
                self.by, self.step
            ),
            OwnerMergeEvent::Dropped => format!(
                "The boss dropped {}'s approval of the .proofkin/ change of step {} ({files}): \
                 it changed since",
                self.by, self.step
            ),
        }
    }
}

/// A call the Inbox made to GitHub or Azure DevOps to look for what people ask the owner for
/// (#2192, see [`crate::inbox::sources`]): which source, what it called, where, with which
/// account (as Proofkin names it, never its token), how it ended, and how many items it gave
/// the Inbox. Never what it read, which stays in the owner's Inbox. Its Work IQ calls are in the
/// Work IQ audit log, with purpose `inbox`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxCallRecord {
    pub ts_ms: u64,
    /// The source: `github` or `azure-boards`.
    pub inbox_call: crate::inbox::Source,
    /// What it called: `gh api notifications`, `gh api graphql`, `az boards query` or `az repos
    /// pr list`.
    pub call: String,
    /// Where: a GitHub host, an Azure DevOps project or repository.
    pub target: String,
    /// The account it called as.
    pub account: String,
    pub outcome: InboxCallOutcome,
    /// The items it gave the Inbox.
    pub items: usize,
}

/// How a call of the Inbox ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxCallOutcome {
    Ok,
    /// Nothing changed since the last look (HTTP 304): GitHub counts no rate limit for it.
    NotModified,
    Failed,
}

impl InboxCallRecord {
    /// In words: "Inbox: gh api notifications on github.com as gh auth account ada on
    /// github.com: not modified".
    pub fn describe(&self) -> String {
        let outcome = match self.outcome {
            InboxCallOutcome::Ok => format!(
                "{} item{}",
                self.items,
                if self.items == 1 { "" } else { "s" }
            ),
            InboxCallOutcome::NotModified => "not modified".to_owned(),
            InboxCallOutcome::Failed => "failed".to_owned(),
        };
        format!(
            "Inbox: {} on {} as {}: {outcome}",
            self.call, self.target, self.account
        )
    }
}

/// A run of one of the owner's Inbox handlers on a request (#2188, see
/// [`crate::inbox::actions`]): the handler, by the kind of request it handles; the request and
/// the run, by their IDs in the Inbox; how it ended; the actions it proposed, by their names;
/// the model it asked and the calls it made; and the repositories whose readers it read with
/// their accounts. Never what the request or the proposals say, which stay in the owner's
/// Inbox. Its Work IQ calls are in the Work IQ audit log, with purpose `inbox`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxRunRecord {
    pub ts_ms: u64,
    /// The handler, by the kind of request it handles.
    pub inbox_run: String,
    /// The request's ID in the Inbox.
    pub request: String,
    /// The run's ID in the Inbox.
    pub run: String,
    pub outcome: crate::inbox::actions::Outcome,
    /// The actions it proposed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposed: Vec<crate::inbox::actions::ActionKind>,
    /// The provider and the model it asked, if it asked one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub model_calls: u32,
    pub workiq_calls: u32,
    /// The repositories whose readers it read with their accounts (`host/slug`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read: Vec<String>,
}

impl InboxRunRecord {
    /// In words: "Inbox: the handler review ran on request 3f9a1c07 (run 0b1c2d3e): proposed
    /// review, reply; 1 model call, 2 Work IQ calls".
    pub fn describe(&self) -> String {
        use crate::inbox::actions::Outcome;
        let ended = match self.outcome {
            Outcome::Proposed => {
                let actions: Vec<&str> = self.proposed.iter().map(|a| a.name()).collect();
                format!("proposed {}", actions.join(", "))
            }
            Outcome::Nothing => "proposed nothing".to_owned(),
            Outcome::Refused if self.proposed.is_empty() => {
                "Proofkin's rules left nothing to act for".to_owned()
            }
            Outcome::Refused => {
                let actions: Vec<&str> = self.proposed.iter().map(|a| a.name()).collect();
                format!(
                    "Proofkin's rules declined it, proposing only {}",
                    actions.join(", ")
                )
            }
            Outcome::Failed => "its model's answer wasn't the shape asked for".to_owned(),
        };
        let calls =
            |n: u32, what: &str| format!("{n} {what} call{}", if n == 1 { "" } else { "s" });
        let mut text = format!(
            "Inbox: the handler {} ran on request {} (run {}): {ended}; {}, {}",
            self.inbox_run,
            self.request,
            self.run,
            calls(self.model_calls, "model"),
            calls(self.workiq_calls, "Work IQ"),
        );
        if !self.read.is_empty() {
            text.push_str(&format!("; read who can read {}", self.read.join(", ")));
        }
        text
    }
}

/// A change one of the owner's Inbox handlers made, or tried to make, or undid at the owner's
/// ask (#2188, see [`crate::inbox::actions::policies`] and [`crate::inbox::actions::undo`]): the
/// handler, by the kind of request it handles; the request, the run and the proposal, by its
/// number in the run; the action and what it acted on, in Proofkin's words, in which
/// repository; whether it was made on its own (`auto`) or signed off by the owner (`ask`); how
/// it ended; the SHA-256 of the change; and a link to what it made. Never what the change says,
/// which stays in the owner's Inbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxActRecord {
    pub ts_ms: u64,
    /// The handler, by the kind of request it handles.
    pub inbox_act: String,
    /// The request's ID in the Inbox.
    pub request: String,
    /// The run's ID in the Inbox.
    pub run: String,
    /// The proposal's number in its run, from 1.
    pub proposal: usize,
    pub action: crate::inbox::actions::ActionKind,
    /// What it acted on, in Proofkin's words: "pull request github.com/contoso-labs/widgets#12".
    pub target: String,
    /// The repository it acted in, if any (`host/slug`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// `auto` when it was made on its own, `ask` when the owner signed it off.
    pub policy: crate::inbox::actions::Policy,
    /// How it ended: done, failed or uncertain; or undone, at the owner's ask.
    pub status: crate::inbox::actions::Status,
    /// The SHA-256 of the change.
    pub digest: String,
    /// A link to what it made, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// The standing approval that signed it off for the owner, by its ID (#2623, see
    /// [`crate::inbox::actions::standing`]): none when they signed it off themselves, or it
    /// was made on its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing: Option<String>,
}

impl InboxActRecord {
    /// In words: "Inbox: the handler review's approve on pull request
    /// github.com/contoso-labs/widgets#12, on its own (request 3f9a1c07, run 0b1c2d3e, proposal
    /// 3): done".
    pub fn describe(&self) -> String {
        use crate::inbox::actions::{Policy, Status};
        let how = match (self.policy, &self.standing) {
            (Policy::Auto, _) => "on its own".to_owned(),
            (_, Some(standing)) => format!("signed off by your standing approval {standing}"),
            _ => "signed off by you".to_owned(),
        };
        let ended = match self.status {
            Status::Done => "done",
            Status::Failed => "not made",
            Status::Uncertain => "whether it was made isn't known",
            Status::Undone => "undone, at your ask",
            other => other.name(),
        };
        let mut text = format!(
            "Inbox: the handler {}'s {} on {}, {how} (request {}, run {}, proposal {}): {ended}",
            self.inbox_act, self.action, self.target, self.request, self.run, self.proposal
        );
        if let Some(link) = &self.link {
            text.push_str(&format!(", {link}"));
        }
        text
    }
}

/// That the owner deleted requests from their Inbox, or undid deleting them within its Undo
/// window (#3523, see [`crate::inbox::requests`]): how many and their IDs in the Inbox, the
/// state they were all deleted from when the owner deleted all of one, and where it was asked
/// from. Never what the requests say, which stays in the owner's Inbox until it goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxDeleteRecord {
    pub ts_ms: u64,
    pub inbox_delete: InboxDeleteEvent,
    /// How many requests.
    pub count: usize,
    /// Their IDs in the Inbox.
    pub requests: Vec<String>,
    /// The state, as the Inbox names it, when the owner deleted all the requests of one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    pub from: InboxFrom,
}

/// What the owner did with requests of their Inbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxDeleteEvent {
    /// Deleted: they can be brought back until their Undo window ends.
    Deleted,
    /// Brought back within the Undo window.
    Undone,
}

/// Requests the owner marked done or restored (#3566), identified only by their Inbox IDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxDoneRecord {
    pub ts_ms: u64,
    pub inbox_done: InboxDoneEvent,
    pub count: usize,
    pub requests: Vec<String>,
    pub from: InboxFrom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxDoneEvent {
    Done,
    Undone,
}

impl InboxDoneRecord {
    pub fn describe(&self) -> String {
        let action = match self.inbox_done {
            InboxDoneEvent::Done => "marked",
            InboxDoneEvent::Undone => "undid marking",
        };
        let requests = if self.count == 1 {
            "request"
        } else {
            "requests"
        };
        let did = format!("{action} {} {requests} done", self.count);
        self.from.describe(&did, &self.requests)
    }
}

/// Where the owner changed their Inbox from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxFrom {
    WebUi,
    CommandLine,
}

impl InboxFrom {
    fn describe(self, did: &str, requests: &[String]) -> String {
        let from = match self {
            Self::WebUi => "the web UI",
            Self::CommandLine => "the command line",
        };
        format!("Inbox: you {did} from {from}: {}", requests.join(", "))
    }
}

impl InboxDeleteRecord {
    /// In words: "Inbox: you deleted 2 requests from the web UI: 3f9a1c07, 0b1c2d3e", "Inbox:
    /// you deleted all 3 ignored requests from the command line: ...", "Inbox: you brought back
    /// 1 deleted request from the web UI: 3f9a1c07".
    pub fn describe(&self) -> String {
        let requests = if self.count == 1 {
            "request"
        } else {
            "requests"
        };
        let did = match (self.inbox_delete, &self.state) {
            (InboxDeleteEvent::Deleted, Some(state)) => {
                let state = state.replace('_', " ");
                format!("deleted all {} {state} {requests}", self.count)
            }
            (InboxDeleteEvent::Deleted, None) => format!("deleted {} {requests}", self.count),
            (InboxDeleteEvent::Undone, _) => {
                format!("brought back {} deleted {requests}", self.count)
            }
        };
        self.from.describe(&did, &self.requests)
    }
}

/// What became of one of the owner's chat conversations (#1744, see [`crate::chats`]): it was
/// archived, deleted or purged. Named by its id only: its title and messages, which can quote
/// what was said (Microsoft 365 content among it), stay in the owner's profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationRecord {
    pub ts_ms: u64,
    pub conversation: ConversationEvent,
    /// The conversation's id.
    pub id: String,
    /// Why, when the owner didn't ask for it themselves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<ConversationWhy>,
}

/// What became of a chat conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationEvent {
    Archived,
    /// Deleted: it can be brought back until its undo time ends.
    Deleted,
    /// Removed for good, with its images, once its undo time ended.
    Purged,
}

/// Why a chat conversation was archived or deleted, when the owner didn't ask for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationWhy {
    /// Archived to make room for another at hand.
    Room,
    /// Deleted by the owner's retention setting.
    Retention,
}

impl ConversationRecord {
    /// In words: "Chat conversation 0123456789abcdef archived to make room for another".
    pub fn describe(&self) -> String {
        let what = match (self.conversation, self.why) {
            (ConversationEvent::Archived, Some(ConversationWhy::Room)) => {
                "archived to make room for another"
            }
            (ConversationEvent::Archived, _) => "archived",
            (ConversationEvent::Deleted, Some(ConversationWhy::Retention)) => {
                "deleted by the retention setting"
            }
            (ConversationEvent::Deleted, _) => "deleted",
            (ConversationEvent::Purged, _) => "removed for good, with its images",
        };
        format!("Chat conversation {} {what}", self.id)
    }
}

/// What the owner did with an item of a chat conversation's working memory (#2067, see
/// [`crate::chats::memory::owner`]): forgot it, restored it, or kept it in a knowledge topic
/// or their decisions. Named by the ids of its conversation and item, and the topic it went
/// to, never by what it says, which stays in the owner's profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMemoryRecord {
    pub ts_ms: u64,
    pub chat_memory: ChatMemoryEvent,
    /// The conversation's id.
    pub conversation: String,
    /// The item's id in its working memory.
    pub item: String,
    /// Where an item kept went: its knowledge topic (`owner-decisions` for the owner's
    /// decisions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
}

/// What the owner did with an item of a chat conversation's working memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatMemoryEvent {
    /// Forgotten: archived, and restored when the owner says.
    Forgotten,
    Restored,
    /// Kept in a knowledge topic or the owner's decisions.
    Kept,
}

impl ChatMemoryRecord {
    /// In words: "Item i3 of chat conversation 0123456789abcdef's memory forgotten", "… kept
    /// in knowledge topic launch-notes".
    pub fn describe(&self) -> String {
        let what = match (self.chat_memory, &self.topic) {
            (ChatMemoryEvent::Forgotten, _) => "forgotten".to_owned(),
            (ChatMemoryEvent::Restored, _) => "restored".to_owned(),
            (ChatMemoryEvent::Kept, Some(topic)) => format!("kept in knowledge topic {topic}"),
            (ChatMemoryEvent::Kept, None) => "kept".to_owned(),
        };
        format!(
            "Item {} of chat conversation {}'s memory {what}",
            self.item, self.conversation
        )
    }
}

/// A Microsoft 365 change the owner made from an action in Chat (#1745, see
/// [`crate::chat_actions`]): its kind, the Work IQ tool and Microsoft Graph path it acted on,
/// and how it ended, with the ids of its conversation and action. Never its words or
/// recipients, which stay in the owner's conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatActionRecord {
    pub ts_ms: u64,
    /// How it ended.
    pub chat_action: ChatActionOutcome,
    pub kind: crate::chat_actions::Kind,
    pub tool: String,
    pub path: String,
    /// The conversation's id.
    pub conversation: String,
    /// The action's id.
    pub action: String,
}

/// How a change made from an action in Chat ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatActionOutcome {
    Done,
    /// Refused by policy.
    Refused,
    Failed,
    /// It isn't known whether it was made.
    Uncertain,
}

impl ChatActionRecord {
    /// In words: "Chat action 0123456789abcdef (teams_reply) in conversation fedcba9876543210:
    /// create_entity /chats/19:…/messages, done".
    pub fn describe(&self) -> String {
        format!(
            "Chat action {} ({}) in conversation {}: {} {}, {}",
            self.action,
            self.kind.name(),
            self.conversation,
            self.tool,
            self.path,
            self.chat_action.words()
        )
    }
}

impl ChatActionOutcome {
    /// How it ended, in words.
    fn words(self) -> &'static str {
        match self {
            ChatActionOutcome::Done => "done",
            ChatActionOutcome::Refused => "refused by policy",
            ChatActionOutcome::Failed => "failed",
            ChatActionOutcome::Uncertain => "outcome unknown",
        }
    }
}

/// What the owner made from an action in Chat through their other tools (#1746, see
/// [`crate::chat_tools`]): its kind, what made it (`github`, `azure_devops`, `mcp` or
/// `proofkin`), what it acted on by name (a pull request, an MCP server's tool, a plan, a
/// digital worker's task), and how it ended, with the ids of its conversation and action.
/// Never its text, its arguments or its result, which stay in the owner's conversation. Its
/// outcome is `chat_action`, as a change in Microsoft 365's is, so the audit log says both
/// alike.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatToolActionRecord {
    pub ts_ms: u64,
    /// How it ended.
    pub chat_action: ChatActionOutcome,
    pub kind: crate::chat_tools::Kind,
    pub via: String,
    pub target: String,
    /// The conversation's id.
    pub conversation: String,
    /// The action's id.
    pub action: String,
}

impl ChatToolActionRecord {
    /// In words: "Chat action 0123456789abcdef (pull_request_comment) in conversation
    /// fedcba9876543210: github acme/app#12, done".
    pub fn describe(&self) -> String {
        format!(
            "Chat action {} ({}) in conversation {}: {} {}, {}",
            self.action,
            self.kind.name(),
            self.conversation,
            self.via,
            self.target,
            self.chat_action.words()
        )
    }
}

/// That its owner changed a running or waiting plan's priority (#1839): to what, from what, and
/// who.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanPriorityRecord {
    pub ts_ms: u64,
    /// Its priority now.
    pub plan_priority: crate::plan::Priority,
    /// Its priority before.
    pub was: crate::plan::Priority,
    /// The plan, by its id on this agent.
    pub plan: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    pub by: String,
}

impl PlanPriorityRecord {
    /// In words: "Plan 12's priority set to urgent (was normal) by you".
    pub fn describe(&self) -> String {
        format!(
            "Plan {}'s priority set to {} (was {}) by {}",
            self.plan, self.plan_priority, self.was, self.by
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanWaitAction {
    StartWithoutWaiting,
    StartNow,
    NotOverlap,
    RunAfter,
}

/// A manual change to a plan's waits, not a dependency finishing on its own (#3610).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanWaitRecord {
    pub ts_ms: u64,
    pub plan_wait: PlanWaitAction,
    pub plan: u64,
    pub run: String,
    pub by: String,
    pub from: PlanActionFrom,
    /// The waits released, or the one added by Run after it.
    pub waits: Vec<crate::plan::Wait>,
}

impl PlanWaitRecord {
    pub fn describe(&self) -> String {
        let waits = self
            .waits
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" and ");
        self.plan_wait
            .describe(self.plan, &self.by, self.from, &waits)
    }
}

impl PlanWaitAction {
    pub(crate) fn describe(self, plan: u64, by: &str, from: PlanActionFrom, waits: &str) -> String {
        let from = match from {
            PlanActionFrom::WebUi => "web UI",
            PlanActionFrom::CommandLine => "CLI",
            PlanActionFrom::Lead => "lead",
            PlanActionFrom::Api => "API",
            PlanActionFrom::Idea => "Idea",
        };
        let who = format!("(by {by}, {from})");
        match self {
            PlanWaitAction::StartWithoutWaiting => {
                format!("Plan {plan} starts without waiting {who}: it waited for {waits}")
            }
            PlanWaitAction::StartNow => {
                format!("Plan {plan} starts now {who}: it waited for {waits}")
            }
            PlanWaitAction::NotOverlap => {
                format!("Plan {plan} no longer waits for {waits} {who}: not a real overlap")
            }
            PlanWaitAction::RunAfter => format!("Plan {plan} waits for {waits} {who}"),
        }
    }
}

/// A topic or profile skill of the owner's that a plan step's prompt took to a peer (#1551):
/// within its sharing scope, or approved beyond it, and by whom. Named by its name, size and
/// hash, never its text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeShareRecord {
    pub ts_ms: u64,
    /// What it is: a topic or a skill.
    pub knowledge_share: crate::knowledge::scope::Kind,
    pub name: String,
    pub sha256: String,
    pub chars: usize,
    /// The peer it went to: its name on the allowlist, and its key.
    pub peer: String,
    pub peer_id: String,
    /// Its sharing scope when it went.
    pub scope: String,
    /// Who approved it going beyond its scope: `you`, or the boss for you; none when it went
    /// within its scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<String>,
    /// The scope that approval widened it to for good, if it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widened: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    pub step: String,
}

impl KnowledgeShareRecord {
    /// In words: "Shared topic notes (26 characters, SHA-256 0a1b2c3d4e5f…, scope own) with
    /// theirs for step b of run r: approved by you".
    pub fn describe(&self) -> String {
        let run = self
            .run
            .as_deref()
            .map_or_else(String::new, |run| format!(" of run {run}"));
        let how = match (&self.approved_by, &self.widened) {
            (None, _) => "within its scope".to_owned(),
            (Some(by), None) => format!("approved by {by}"),
            (Some(by), Some(scope)) => format!("approved by {by}, its scope now {scope}"),
        };
        format!(
            "Shared {} {} ({} characters, SHA-256 {}…, scope {}) with {} for step {}{run}: {how}",
            self.knowledge_share,
            self.name,
            self.chars,
            &self.sha256[..self.sha256.len().min(12)],
            self.scope,
            self.peer,
            self.step,
        )
    }
}

/// What happened to a peer's GitHub account here (see [`crate::account_proof`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerAccountEvent {
    /// It proved its account (first, or another one than before).
    Proven,
    /// It was paused until it proves its account again.
    Paused,
    /// It proved its account again, and got its grants back.
    Resumed,
}

/// A peer's GitHub account proven or gone, and the pause that followed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerAccountRecord {
    pub ts_ms: u64,
    pub peer_account: PeerAccountEvent,
    /// The peer's name on the allowlist.
    pub peer: String,
    pub peer_id: iroh::EndpointId,
    /// `host/login`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl PeerAccountRecord {
    /// In words: "carol proved GitHub account github.com/carol-gh", "carol paused until it
    /// proves its GitHub account again: GitHub reports github.com/carol-gh suspended".
    pub fn describe(&self) -> String {
        let peer = &self.peer;
        let account = self.account.as_deref().unwrap_or("its account");
        let mut text = match self.peer_account {
            PeerAccountEvent::Proven => format!("{peer} proved GitHub account {account}"),
            PeerAccountEvent::Paused => {
                format!("{peer} paused until it proves its GitHub account again")
            }
            PeerAccountEvent::Resumed => {
                format!("{peer} proved GitHub account {account} again and got its grants back")
            }
        };
        if let Some(reason) = &self.reason {
            text.push_str(&format!(": {reason}"));
        }
        text
    }
}

/// A pull request this agent approved, or was asked to approve, for a peer with its own
/// GitHub account (see [`crate::pulls::peer_approve`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerApprovalRecord {
    pub ts_ms: u64,
    /// How it ended.
    pub peer_approval: crate::pulls::peer_approve::ApproveOutcome,
    /// The peer that asked for it.
    pub requester: String,
    /// The pull request's URL.
    pub pull: String,
    /// How this agent approves for the requester: `auto` or `ask`.
    pub mode: crate::pulls::peer_approve::ApproveMode,
    /// The head it was asked to approve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// The approving review posted, if one was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The GitHub login it approved as.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
    /// The condition that failed (1 to 7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<u8>,
    /// Why it declined or failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Every condition held and it posted a comment, not an approval, as its owner set
    /// (comment-only, #1209): `url` is the comment's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub commented: bool,
}

impl PeerApprovalRecord {
    /// In words: "Approved https://…/pull/7 for boss automatically, as ada-bot",
    /// "Declined approving https://…/pull/7 for boss: required checks (condition 2): …" or
    /// "Commented on https://…/pull/7 for boss automatically, as ada-bot: …".
    pub fn describe(&self) -> String {
        use crate::pulls::peer_approve::{ApproveMode, ApproveOutcome};
        let how = match self.mode {
            ApproveMode::Auto => "automatically",
            _ => "with its owner's agreement",
        };
        let mut text = match self.peer_approval {
            ApproveOutcome::Approved => {
                format!("Approved {} for {} {how}", self.pull, self.requester)
            }
            ApproveOutcome::Declined if self.commented => {
                format!("Commented on {} for {} {how}", self.pull, self.requester)
            }
            ApproveOutcome::Declined => {
                format!("Declined approving {} for {}", self.pull, self.requester)
            }
            ApproveOutcome::Failed => {
                format!("Couldn't approve {} for {}", self.pull, self.requester)
            }
        };
        if let Some(login) = &self.login {
            text.push_str(&format!(", as {login}"));
        }
        if let Some(reason) = &self.reason {
            text.push_str(&format!(": {reason}"));
        }
        text
    }
}

/// A pull request this agent reviewed, or was asked to review, for a peer with its own
/// GitHub account (see [`crate::pulls::peer_review`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerReviewRecord {
    pub ts_ms: u64,
    /// How it ended.
    pub peer_review: crate::pulls::peer_review::ReviewOutcome,
    /// The peer that asked for it.
    pub requester: String,
    /// The pull request's URL.
    pub pull: String,
    /// The review posted, if one was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_url: Option<String>,
    /// What reviewed it: `skill:code-review`, `agent:<role>` or `copilot-review`.
    pub engine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub findings: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl PeerReviewRecord {
    /// In words: "Reviewed https://…/pull/7 for boss (skill:code-review, gpt-5): changes
    /// requested, 2 comments".
    pub fn describe(&self) -> String {
        use crate::pulls::peer_review::ReviewOutcome;
        let engine = match &self.model {
            Some(model) => format!("{}, {model}", self.engine),
            None => self.engine.clone(),
        };
        let mut text = format!(
            "Reviewed {} for {} ({engine}): {}",
            self.pull,
            self.requester,
            self.peer_review.describe()
        );
        if matches!(
            self.peer_review,
            ReviewOutcome::Commented | ReviewOutcome::ChangesRequested
        ) {
            text.push_str(&format!(
                ", {} comment{}",
                self.findings,
                if self.findings == 1 { "" } else { "s" }
            ));
        }
        if let Some(error) = &self.error {
            text.push_str(&format!(": {error}"));
        }
        text
    }
}

impl AuditLog {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: Mutex::new(()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends `entry`; failures are reported but never fail the task.
    pub fn record(&self, entry: &AuditEntry) {
        self.append(entry);
    }

    pub(crate) fn record_pause(&self, paused: bool) {
        self.append(&PauseRecord {
            ts_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            event: if paused {
                PauseEvent::Pause
            } else {
                PauseEvent::Resume
            },
        });
    }

    pub(crate) fn record_control(
        &self,
        requested_by: &str,
        requester: Option<iroh::EndpointId>,
        state: crate::protocol::ControlState,
        status: crate::protocol::ControlStatus,
        origin: Option<crate::protocol::ControlOrigin>,
    ) {
        self.append(&ControlRecord {
            ts_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            requested_by: requested_by.into(),
            requester,
            state,
            status,
            origin,
        });
    }

    /// Notes who changed this agent's limits and how (see [`LimitsRecord`]).
    pub fn record_limits(&self, mut record: LimitsRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// Notes that the stand-in decided a question, and the kind of decision: nothing else
    /// about it (see [`StandInRecord`]).
    pub(crate) fn record_standin(&self, decision: crate::standin::Decision) {
        self.append(&StandInRecord {
            ts_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            standin: decision,
        });
    }

    /// Notes a merge hold or release (see [`MergeHoldRecord`]).
    pub fn record_merge_hold(&self, record: &MergeHoldRecord) {
        self.append(record);
    }

    /// Notes a pause or resume of a plan or a step (see [`PlanPauseRecord`]).
    pub fn record_plan_pause(&self, record: &PlanPauseRecord) {
        self.append(record);
    }

    /// Notes a pull request review this agent made, or was asked for, for a peer (see
    /// [`PeerReviewRecord`]).
    pub fn record_peer_review(&self, mut record: PeerReviewRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// Notes a pull request approval this agent made, declined or was asked for, for a peer
    /// (see [`PeerApprovalRecord`]).
    pub fn record_peer_approval(&self, mut record: PeerApprovalRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// Notes a peer's GitHub account proven, and its pause or resumption (see
    /// [`PeerAccountRecord`]).
    pub fn record_peer_account(&self, mut record: PeerAccountRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// Notes one topic or skill of the owner's that a plan step's prompt took to a peer (see
    /// [`KnowledgeShareRecord`]).
    pub fn record_knowledge_share(&self, mut record: KnowledgeShareRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// Notes what became of one of the owner's chat conversations, by its id only (see
    /// [`ConversationRecord`]).
    pub fn record_conversation(&self, mut record: ConversationRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// Notes what the owner did with an item of a chat conversation's working memory, by the
    /// ids of the item and its conversation only (see [`ChatMemoryRecord`]).
    pub fn record_chat_memory(&self, mut record: ChatMemoryRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// Notes how a change the owner made from an action in Chat ended, without its words (see
    /// [`ChatActionRecord`]).
    pub fn record_chat_action(&self, mut record: ChatActionRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// Notes a change to a plan's priority (see [`PlanPriorityRecord`]).
    pub fn record_plan_priority(&self, mut record: PlanPriorityRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// The run keeps the same timestamp and released waits as the log.
    pub fn record_plan_wait(&self, record: &PlanWaitRecord) {
        self.append(record);
    }

    /// Notes how an action the owner made from Chat through their other tools ended, without
    /// its text, arguments or result (see [`ChatToolActionRecord`]).
    pub fn record_chat_tool_action(&self, mut record: ChatToolActionRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// Notes a change to the name the web UI shows a peer by (see [`PeerNameRecord`]).
    pub fn record_peer_name(&self, mut record: PeerNameRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// Notes what the boss did of its own with a `P0` issue (see [`FixMainRecord`]).
    pub fn record_fix_main(&self, mut record: FixMainRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// Notes an owner's approval of a `.proofkin/` change, or its drop (see
    /// [`OwnerMergeRecord`]).
    pub fn record_owner_merge(&self, mut record: OwnerMergeRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// Notes a call the Inbox made to GitHub or Azure DevOps, without what it read (see
    /// [`InboxCallRecord`]).
    pub fn record_inbox_call(&self, mut record: InboxCallRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// Notes a run of one of the owner's Inbox handlers, without what the request or its
    /// proposals say (see [`InboxRunRecord`]).
    pub fn record_inbox_run(&self, mut record: InboxRunRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// Notes a change one of the owner's Inbox handlers made, or tried to make, without what it
    /// says (see [`InboxActRecord`]).
    pub fn record_inbox_act(&self, mut record: InboxActRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// Notes requests the owner deleted from their Inbox, or brought back, by their IDs only
    /// (see [`InboxDeleteRecord`]).
    pub fn record_inbox_delete(&self, mut record: InboxDeleteRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// Notes requests the owner marked done or restored, by their IDs only.
    pub fn record_inbox_done(&self, mut record: InboxDoneRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// Notes a task branch housekeeping deleted, and why (see [`BranchRemovedRecord`]).
    pub fn record_branch_removed(&self, mut record: BranchRemovedRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    /// Notes what a digital worker's owner changed about it (see [`WorkerEditRecord`]).
    pub fn record_worker_edit(&self, mut record: WorkerEditRecord) {
        record.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.append(&record);
    }

    fn append(&self, entry: &impl Serialize) {
        if let Err(e) = self.try_append(entry) {
            eprintln!(
                "warning: could not write audit log {}: {e}",
                self.path.display()
            );
        }
    }

    pub(crate) fn try_append(&self, entry: &impl Serialize) -> std::io::Result<()> {
        let _guard = self.lock.lock().unwrap();
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        let mut line = serde_json::to_vec(entry)?;
        line.push(b'\n');
        file.write_all(&line)?;
        WRITTEN.notify_waiters();
        Ok(())
    }

    /// The last `limit` task entries, oldest first. Unreadable lines are skipped.
    pub fn read(path: &Path, limit: usize) -> std::io::Result<Vec<AuditEntry>> {
        Self::read_as(path, limit)
    }

    /// The last task entry about the text whose SHA-256 is `sha256`.
    pub(crate) fn last_about(path: &Path, sha256: &str) -> std::io::Result<Option<AuditEntry>> {
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        Ok(std::io::BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .filter(|line| line.contains(sha256))
            .filter_map(|line| serde_json::from_str::<AuditEntry>(&line).ok())
            .filter(|entry| entry.prompt_sha256 == sha256)
            .last())
    }

    pub fn read_records(path: &Path, limit: usize) -> std::io::Result<Vec<AuditRecord>> {
        Self::read_as(path, limit)
    }

    fn read_as<Entry>(path: &Path, limit: usize) -> std::io::Result<Vec<Entry>>
    where
        Entry: serde::de::DeserializeOwned,
    {
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut entries: Vec<Entry> = Vec::new();
        for line in std::io::BufReader::new(file).split(b'\n') {
            // A failed read isn't the log's end: housekeeping would delete branches by it.
            entries.extend(serde_json::from_slice::<Entry>(&line?).ok());
        }
        let skip = entries.len().saturating_sub(limit);
        Ok(entries.split_off(skip))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_outcomes_without_the_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path().join("audit.jsonl"));
        let id = iroh::SecretKey::generate().public();
        let task = LlmTask::new(Provider::Copilot, "delete everything secret-xyz");
        let now = SystemTime::now();
        let ok: anyhow::Result<String> = Ok("out".into());
        let err: anyhow::Result<String> = Err(anyhow::anyhow!("model error"));
        log.record(&AuditEntry::new(
            "bob",
            &id,
            1,
            &task,
            Some(Access::Full),
            &ok,
            now,
        ));
        log.record(&AuditEntry::new(
            "bob",
            &id,
            2,
            &task,
            Some(Access::ReadOnly),
            &err,
            now,
        ));
        log.record(&AuditEntry::new("bob", &id, 3, &task, None, &err, now));

        let text = std::fs::read_to_string(log.path()).unwrap();
        assert!(!text.contains("secret-xyz"), "prompts must not be stored");
        let entries = AuditLog::read(log.path(), 10).unwrap();
        let outcomes: Vec<Outcome> = entries.iter().map(|e| e.outcome).collect();
        assert_eq!(outcomes, [Outcome::Done, Outcome::Failed, Outcome::Refused]);
        assert_eq!(entries[0].access, Some(Access::Full));
        assert_eq!(entries[0].prompt_chars, 28);
        assert_eq!(entries[0].prompt_sha256.len(), 64);
        assert_eq!(entries[1].error.as_deref(), Some("model error"));
        assert_eq!(AuditLog::read(log.path(), 1).unwrap()[0].task_id, 3);
        assert!(
            AuditLog::read(&dir.path().join("none"), 5)
                .unwrap()
                .is_empty()
        );
    }

    /// A message's images are named in its entry by name, type, size and SHA-256; their
    /// content is never written, and an entry without images says nothing of them.
    #[test]
    fn the_audit_names_a_messages_images_never_their_content() {
        use crate::images::{NewImage, check, describe};
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path().join("audit.jsonl"));
        let id = iroh::SecretKey::generate().public();
        let task = LlmTask::new(Provider::Copilot, "What is wrong on this screen?");
        let screen = b"\x89PNG\r\n\x1a\nsecret-pixels-xyz".to_vec();
        let sketch = b"GIF89a-secret-sketch-abc".to_vec();
        let images = check(&[
            NewImage::new("screen.png", screen.clone()),
            NewImage::new("sketch.gif", sketch.clone()),
        ])
        .unwrap();
        let ok: anyhow::Result<String> = Ok(String::new());
        let now = SystemTime::now();
        let entry = AuditEntry::new("bob", &id, 1, &task, Some(Access::ReadOnly), &ok, now);
        log.record(&entry.clone().with_images(&images));
        log.record(&entry);

        let text = std::fs::read_to_string(log.path()).unwrap();
        for content in [&screen, &sketch] {
            assert!(!text.contains(&String::from_utf8_lossy(&content[6..]).into_owned()));
            assert!(!text.contains(&data_encoding::BASE64.encode(content)));
        }
        let entries = AuditLog::read(log.path(), 10).unwrap();
        assert_eq!(entries[0].images, images);
        let named: Vec<(&str, &str, u64, String)> = entries[0]
            .images
            .iter()
            .map(|i| {
                (
                    i.name.as_str(),
                    i.media_type.as_str(),
                    i.size,
                    i.sha256.clone(),
                )
            })
            .collect();
        assert_eq!(
            named,
            [
                (
                    "screen.png",
                    "image/png",
                    screen.len() as u64,
                    crate::evidence::sha256_hex(&screen)
                ),
                (
                    "sketch.gif",
                    "image/gif",
                    sketch.len() as u64,
                    crate::evidence::sha256_hex(&sketch)
                ),
            ]
        );
        assert_eq!(
            describe(&entries[0].images),
            format!(
                "screen.png (25 bytes, sha256 {}), sketch.gif (24 bytes, sha256 {})",
                crate::evidence::sha256_hex(&screen),
                crate::evidence::sha256_hex(&sketch)
            )
        );
        assert!(entries[1].images.is_empty());
        let without = text.lines().nth(1).unwrap();
        assert!(!without.contains("images"), "{without}");
    }

    #[test]
    fn automatic_merges_are_known_by_their_flag_or_older_records_text() {
        let id = iroh::SecretKey::generate().public();
        let task = LlmTask::new(Provider::Copilot, "Open a pull request from p2p/boss/1: x");
        let ok: anyhow::Result<String> = Ok(String::new());
        let mut entry = AuditEntry::new(
            "boss",
            &id,
            7,
            &task,
            Some(Access::Full),
            &ok,
            SystemTime::now(),
        );
        assert!(!entry.is_automatic_merge(), "a task");
        entry.origin = Some("step ship of run 20261202-000000-00000".into());
        assert!(!entry.is_automatic_merge(), "a plan step");
        entry.automatic_merge = true;
        assert!(entry.is_automatic_merge());
        // Recorded before the flag: only its words say what it was.
        let older: AuditEntry = serde_json::from_value(serde_json::json!({
            "ts_ms": 1, "peer": "boss", "peer_id": id.to_string(), "task_id": 7,
            "provider": "copilot", "share": "app", "access": "full", "outcome": "done",
            "duration_ms": 1, "prompt_sha256": "0".repeat(64), "prompt_chars": 1, "error": null,
            "origin": format!("{MERGE_RECORD}https://github.com/acme/app/pull/7 for its owner (step ship, head abc, GitHub account boss)."),
            "team": false, "model": null,
        }))
        .unwrap();
        assert!(!older.automatic_merge && older.is_automatic_merge());
    }

    #[test]
    fn usage_is_recorded_without_text_and_summed_per_peer_and_provider() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path().join("audit.jsonl"));
        let id = iroh::SecretKey::generate().public();
        let ok: anyhow::Result<String> = Ok("the secret answer".into());
        let used = |input, premium| Usage {
            input_tokens: Some(input),
            output_tokens: Some(10),
            premium_requests: premium,
            ..Usage::default()
        };
        let record = |peer: &str, provider, usage: Option<Usage>| {
            let task = LlmTask::new(provider, "summarize secret-xyz");
            let mut entry = AuditEntry::new(
                peer,
                &id,
                1,
                &task,
                Some(Access::ReadOnly),
                &ok,
                SystemTime::now(),
            );
            entry.usage = usage;
            log.record(&entry);
        };
        record("bob", Provider::Copilot, Some(used(100, Some(1.0))));
        record("bob", Provider::Copilot, Some(used(50, Some(0.33))));
        record("bob", Provider::Codex, Some(used(7, None)));
        record("bob", Provider::Copilot, None);
        record("amy", Provider::Copilot, Some(used(1, Some(1.0))));

        let text = std::fs::read_to_string(log.path()).unwrap();
        assert!(!text.contains("secret"), "no prompt or output text: {text}");
        assert!(
            text.contains(
                r#""usage":{"input_tokens":100,"output_tokens":10,"premium_requests":1.0}"#
            )
        );
        let entries = AuditLog::read(log.path(), 10).unwrap();
        assert_eq!(
            entries[3].usage, None,
            "none reported: none recorded, not zero"
        );
        let totals = usage_totals(&entries);
        let summed: Vec<(&str, Provider, usize, Option<u64>)> = totals
            .iter()
            .map(|t| (t.peer.as_str(), t.provider, t.tasks, t.usage.input_tokens))
            .collect();
        assert_eq!(
            summed,
            [
                ("amy", Provider::Copilot, 1, Some(1)),
                ("bob", Provider::Copilot, 2, Some(150)),
                ("bob", Provider::Codex, 1, Some(7)),
            ]
        );
        assert_eq!(totals[1].usage.premium_requests, Some(1.33));
        assert_eq!(totals[2].usage.premium_requests, None);
    }

    #[test]
    fn merge_holds_are_read_back_as_merge_hold_records_and_said_in_words() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path().join("audit.jsonl"));
        log.record_pause(true);
        let held = MergeHoldRecord {
            ts_ms: 1,
            merge_hold: MergeHoldEvent::Hold,
            by: "you".into(),
            from: None,
            run: Some("r1".into()),
            step: Some("ship".into()),
            pull: Some("https://github.com/o/r/pull/7".into()),
            carried: None,
        };
        let thawed = MergeHoldRecord {
            ts_ms: 2,
            merge_hold: MergeHoldEvent::Thaw,
            by: "you".into(),
            from: None,
            run: None,
            step: None,
            pull: None,
            carried: None,
        };
        log.record_merge_hold(&held);
        log.record_merge_hold(&thawed);
        let read: Vec<MergeHoldRecord> = AuditLog::read_records(log.path(), 10)
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                AuditRecord::MergeHold(hold) => Some(hold),
                _ => None,
            })
            .collect();
        assert_eq!(read, [held.clone(), thawed.clone()]);
        assert!(AuditLog::read(log.path(), 10).unwrap().is_empty());
        assert_eq!(
            held.text(),
            "Merge held by you: step ship of run r1 (https://github.com/o/r/pull/7)"
        );
        assert_eq!(
            thawed.text(),
            "All merges released (single holds stay) by you"
        );
    }

    /// Issue #2454: a hold a resumed run carried over is audited naming the run, and the plan,
    /// it carried it over from, and read back so; a step hold says it is one.
    #[test]
    fn a_carried_hold_is_audited_naming_the_earlier_plans_run() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path().join("audit.jsonl"));
        let carried = |merge_hold, step: &str, plan| MergeHoldRecord {
            ts_ms: 1,
            merge_hold,
            by: "you".into(),
            from: Some(MergeHoldFrom::WebUi),
            run: Some("r2".into()),
            step: Some(step.into()),
            pull: None,
            carried: Some(HoldCarried {
                run: "r1".into(),
                plan,
            }),
        };
        let records = [
            carried(MergeHoldEvent::Hold, "ship", Some(1953)),
            carried(MergeHoldEvent::StepHold, "ok", None),
        ];
        for record in &records {
            log.record_merge_hold(record);
        }
        let read: Vec<MergeHoldRecord> = AuditLog::read_records(log.path(), 10)
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                AuditRecord::MergeHold(hold) => Some(hold),
                _ => None,
            })
            .collect();
        assert_eq!(read, records);
        let said: Vec<String> = records.iter().map(MergeHoldRecord::text).collect();
        assert_eq!(
            said,
            [
                "Merge held by you from the web UI: step ship of run r2, carried over from plan \
                 1953's run r1",
                "Step held by you from the web UI: step ok of run r2, carried over from run r1",
            ]
        );
    }

    #[test]
    fn a_merge_hold_record_keeps_where_it_came_from_and_says_it_in_words() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path().join("audit.jsonl"));
        let release = |from| MergeHoldRecord {
            ts_ms: 1,
            merge_hold: MergeHoldEvent::Release,
            by: "you".into(),
            from: Some(from),
            run: None,
            step: Some("ship".into()),
            pull: Some("https://github.com/o/r/pull/1190".into()),
            carried: None,
        };
        let records = [
            release(MergeHoldFrom::WebUi),
            release(MergeHoldFrom::CommandLine),
            release(MergeHoldFrom::Api),
        ];
        for record in &records {
            log.record_merge_hold(record);
        }
        let line = std::fs::read_to_string(log.path()).unwrap();
        assert!(line.contains(r#""from":"web_ui""#), "{line}");
        assert!(line.contains(r#""from":"command_line""#), "{line}");
        let read: Vec<MergeHoldRecord> = AuditLog::read_records(log.path(), 10)
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                AuditRecord::MergeHold(hold) => Some(hold),
                _ => None,
            })
            .collect();
        assert_eq!(read, records);
        let said: Vec<String> = records.iter().map(MergeHoldRecord::text).collect();
        assert_eq!(
            said,
            [
                "Merge hold released by you from the web UI: step ship \
                 (https://github.com/o/r/pull/1190)",
                "Merge hold released by you from the command line: step ship \
                 (https://github.com/o/r/pull/1190)",
                "Merge hold released by you from the API: step ship \
                 (https://github.com/o/r/pull/1190)",
            ]
        );
    }

    /// Issue #4359: a pause or resume of a plan or a step is read back as it was written, and
    /// said in words with what it holds and where it came from: the web UI's page, when it
    /// named one, the CLI, the API, a lead session by its title, or an Idea by its ID. Another
    /// GitHub account that asked is named.
    #[test]
    fn a_plan_pause_record_keeps_where_it_came_from_and_says_it_in_words() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path().join("audit.jsonl"));
        let record = |plan_pause, by: &str, from, place, step: Option<&str>| PlanPauseRecord {
            ts_ms: 1,
            plan_pause,
            by: by.into(),
            from,
            place,
            plan: 12,
            run: "r1".into(),
            step: step.map(Into::into),
            held: "what it holds".into(),
        };
        let (pause, resume) = (PlanPauseEvent::Pause, PlanPauseEvent::Resume);
        let page = |page| Some(PausePlace::Page(page));
        let lead = "lead session \"Fix the build\"";
        let idea = Some(PausePlace::Idea("idea-3".into()));
        let records = [
            record(pause, "you", PlanActionFrom::WebUi, None, None),
            record(
                resume,
                "you",
                PlanActionFrom::WebUi,
                page(UiPage::Tasks),
                None,
            ),
            record(
                pause,
                "you",
                PlanActionFrom::WebUi,
                page(UiPage::Lead),
                Some("ship"),
            ),
            record(
                resume,
                "you",
                PlanActionFrom::CommandLine,
                None,
                Some("ship"),
            ),
            record(pause, "you", PlanActionFrom::Api, None, None),
            record(pause, lead, PlanActionFrom::Lead, None, Some("ship")),
            record(resume, "you", PlanActionFrom::Idea, idea, None),
            record(pause, "a token", PlanActionFrom::CommandLine, None, None),
            record(pause, "peer bob", PlanActionFrom::WebUi, None, None),
        ];
        for record in &records {
            log.record_plan_pause(record);
        }
        let read: Vec<PlanPauseRecord> = AuditLog::read_records(log.path(), 10)
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                AuditRecord::PlanPause(pause) => Some(pause),
                _ => None,
            })
            .collect();
        assert_eq!(read, records);
        let said: Vec<String> = records.iter().map(PlanPauseRecord::text).collect();
        assert_eq!(
            said,
            [
                "Paused plan 12 (from the web UI): what it holds.",
                "Resumed plan 12 (from the web UI, Tasks page): what it holds.",
                "Paused step ship of plan 12 (from the web UI, Lead page): what it holds.",
                "Resumed step ship of plan 12 (from the CLI): what it holds.",
                "Paused plan 12 (from the API): what it holds.",
                "Paused step ship of plan 12 (from lead session \"Fix the build\"): what it holds.",
                "Resumed plan 12 (from idea-3): what it holds.",
                "Paused plan 12 (from the CLI): what it holds.",
                "Paused plan 12 (by peer bob, from the web UI): what it holds.",
            ]
        );
    }
}
