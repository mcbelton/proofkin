use anyhow::Result;
use iroh::EndpointAddr;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncWrite, AsyncWriteExt};

use crate::evidence::Evidence;
use crate::llm::{LlmTask, Provider, Usage};
use crate::shares::ShareInfo;

/// QUIC ALPN identifying this protocol; peers speaking anything else are refused.
pub const ALPN: &[u8] = b"p2pagents/1";

/// How long a pull request step counts a `pull_events` message saying its sender's forward
/// listens as true (#2803): the sender says it again every [`PULL_EVENTS_EVERY`].
pub const PULL_EVENTS_FRESH: std::time::Duration = std::time::Duration::from_secs(90);
/// How often a sender of `pull_events` says again whether its forward listens.
pub const PULL_EVENTS_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

/// An open lessons compaction, as [`Message::LessonsCompactions`] names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LessonsCompaction {
    pub host: String,
    /// `owner/name`.
    pub repository: String,
    pub number: u64,
    /// The commit its sender last pushed or checked on its branch.
    #[serde(default)]
    pub head: String,
    /// The takeover it is about: the boss numbers each, and the agent that opened the pull
    /// request says the number back once it leaves it to the boss. 0: none.
    #[serde(default)]
    pub taken: u64,
}

/// Wire messages, framed as one JSON object per line on a QUIC stream. The
/// sender's identity is not in the messages: it is the connection's
/// cryptographically verified endpoint id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    Hello {
        name: String,
        /// The Proofkin release the sender runs (absent on older peers).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        /// The sender's current addresses, shared with other peers by gossip.
        addr: EndpointAddr,
        /// LLM providers this agent runs tasks with on behalf of its peers.
        #[serde(default)]
        capabilities: Vec<Provider>,
        /// Folders the receiving peer may run tasks in (names and access, no paths).
        #[serde(default)]
        shares: Vec<ShareInfo>,
        /// For a digital worker: the profile that owns it (and whose accounts it uses).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner: Option<String>,
        /// What this agent is for, as set by its owner.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<String>,
        /// Per provider it serves: the model tasks that name none run on, and the models
        /// tasks may ask for (left out when unset; older peers don't send it).
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        models: crate::models::Models,
        /// Per provider it serves: the models its account offers that tasks may ask for,
        /// with the reasoning efforts each supports (left out when it lists none, as
        /// older peers and providers without a list don't).
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        offers: crate::models::Offers,
        /// For a deployed factory agent: the release it runs, `name@version` (older peers
        /// see its role).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        /// The factory agents the sender publishes to the receiver (see
        /// [`crate::factory::catalog`]); changes come in a `catalog` message.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        catalog: Vec<CatalogItem>,
        /// The sender has an owner UI that handles private chat. Absent on older peers.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        private_chat: bool,
        /// The sender can take a task whose explicit effort must not be fitted.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        exact_effort: bool,
        /// This peer supports source-side chat context and question-only tasks.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        chat_context: bool,
        /// A digital worker can use Work IQ in chat with this recipient, its owner.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        chat_workiq: bool,
        /// Asymmetric: this sender lets the receiver ask it to upgrade.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        can_upgrade: bool,
        /// Asymmetric: this sender lets the receiver set its availability.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        can_control: bool,
        /// The sender runs turns of the receiver's lead sessions, calling their tools
        /// with `lead_call` (older peers don't, and aren't offered them).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        lead_turns: bool,
        /// The sender runs its folders' checks on demand (`check_run` tasks); older peers
        /// don't, and aren't sent them.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        check_runs: bool,
        /// The sender links a new repository a peer that may control it made, when asked
        /// (`repo_link_request`); older peers don't, and aren't asked.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        repo_links: bool,
        /// The sender clones a repository Connect a repository connects, and saves its checks
        /// and skill, for its owner's own peer that asks (`repo_connect_request`, #2191); older
        /// peers don't, and aren't asked.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        repo_connects: bool,
        /// The sender's runners take the images sent with a turn or task (#1401), carried in
        /// its `task_request` ([`LlmTask::images`]); older peers don't, and aren't sent any.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        images: bool,
        /// The sender starts the tasks waiting for its slots by their [`Rank`] (#1839), takes
        /// `task_rank`, and its load tells the receiver where the receiver's tasks are in its
        /// queue. Older peers start their queue first in, first out, and aren't sent
        /// `task_rank`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ranks: bool,
        /// The repositories whose pull requests the sender reviews for the receiver, as
        /// its owner allows (#1127); changes come in a `reviews` message. Never a token.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        reviews: Vec<crate::pulls::peer_review::ReviewerInfo>,
        /// The sender holds the webhook forward of its pull request steps' repositories on
        /// github.com, and sends the receiver's steps their events in `pull_events` (#2803), so
        /// the receiver starts no forward of its own for them; and it takes them for the steps
        /// it runs, so a receiver whose hello says so sends them, and starts the forward. Older
        /// peers don't: the steps start their own, as before.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        relays_events: bool,
        /// The sender answers a `task_cancel` only once the task's model session has stopped, or
        /// was given its time to (#4360), so the receiver may start a step again there after that
        /// answer. Older peers answer while it may still run, and aren't sent the step again.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        confirms_stops: bool,
        /// The sender takes `task_withdraw` (#5226): it gives a task that never started there
        /// back, and says so. Older peers don't, and keep a task while its plan is held.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        withdraws: bool,
        /// The sender's owner's recovery key: a revocation it signs drops the sender's key
        /// on the receiver (see [`crate::keys::Revocation`]). The receiver keeps the first
        /// one a peer tells it. Absent when its owner made none, and on older peers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recovery: Option<iroh::EndpointId>,
        /// The operating system the sender runs on, as Rust names it (`linux`, `windows`,
        /// `macos`): the receiver keeps the last one each peer tells, and its plan check warns
        /// of steps asking for runs on one no member of their squad runs (#1781). Absent on
        /// older peers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        os: Option<String>,
        /// The sender's owner's name as people read it, like "Belton Albert", when they gave
        /// themselves one (#1890, see [`crate::profile::Profile::chosen_name`]): the receiver
        /// shows it where it names who did something, such as the pull requests it opens for
        /// the sender. Its allowlist name stays the peer's identity. Changes come in a
        /// `display_name` message. Absent when unset, and on older peers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
        /// The receiver's tasks the sender holds, by id: it runs them or has them queued, or
        /// keeps their results for the receiver to ask again (#2260). A requester back from a
        /// lost connection sends a plan step again to a sender that no longer has it (its agent
        /// restarted), or moves it, rather than wait for it. Absent on older peers: their
        /// requesters send every task again, as before.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tasks: Option<Vec<u64>>,
        /// Whether the sender's machine is company-managed, and whether it found that out or its
        /// owner set it (#2311, see [`crate::device`]): the receiver keeps it with the sender.
        /// Absent while it is unknown, and on older peers; one this release can't read counts as
        /// absent.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "readable"
        )]
        device: Option<crate::device::DeviceFact>,
        /// The Microsoft Dev Box the sender's machine is, and whether it found that out or its
        /// owner set it (#886): told only to receivers that get its machine's readings (its
        /// owner's own peers, and another person's it opted in, #1214). Absent otherwise, when it
        /// is none, and on older peers; one this release can't read counts as absent.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "readable"
        )]
        devbox: Option<crate::device::DevBoxFact>,
    },
    Peers {
        addrs: Vec<EndpointAddr>,
    },
    Chat {
        from: String,
        text: String,
    },
    PrivateChat {
        /// The same explicit recipients on each copy. The authenticated sender is
        /// not listed here; the receiver adds its id to identify the conversation.
        recipients: Vec<iroh::EndpointId>,
        text: String,
    },
    TaskRequest {
        task_id: u64,
        task: Box<LlmTask>,
        /// What the task is part of on the requester's side (its run and step), so the
        /// worker can tell whose work it is.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<Origin>,
        /// Where it comes in the worker's queue for a slot (#1839). Older peers ignore it, and
        /// a request without it is normal.
        #[serde(default, skip_serializing_if = "Rank::is_unset")]
        rank: Rank,
    },
    TaskResult {
        task_id: u64,
        ok: bool,
        output: String,
        /// What the worker's runtime observed, signed with its key.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        evidence: Option<Box<Evidence>>,
        /// The task's commit as a patch (folders shared with `--worktrees`). Empty from a task
        /// its requester stopped, its branch keeps no work (#4837).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        patch: Option<String>,
        /// Its requester stopped it, and the work its branch keeps is too large to send as
        /// `patch` (#4837). Older peers don't say.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        patch_too_large: bool,
        /// Its requester stopped it, and it had undone all of the unfinished work it was handed,
        /// so its `patch` is empty (#4837). Older peers don't say, and older requesters take
        /// that for no work kept.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        patch_undone: bool,
        /// Its requester stopped it, and its `patch` may lack some of the unfinished work it was
        /// handed, which it didn't undo: that work is still needed (#4923). Older peers don't say,
        /// and older requesters go on from the patch alone.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        patch_may_lack: bool,
        /// The task never ran: the worker refused it (or stopped before it started),
        /// so another worker may take it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        refused: bool,
        /// Why the machine stopped the task, rather than the work failing.
        /// Older peers omit this. Any kept patch uses the same `patch` field as a success.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stopped: Option<String>,
        /// The model that did the work, as its provider said (older peers don't say).
        /// The worker also names it in the signed output's evidence summary.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// What the work used, as its provider reported it: tokens, and premium requests
        /// or cost where it says (none if it reported none; older peers don't say).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
        /// A pull request step's review or CI-fix round in progress, stopped because its
        /// requester moved the step (#1600): what it changed and hadn't committed, for the peer
        /// the step moves to. Older peers don't hand it on, and older requesters ignore it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        round: Option<Box<crate::pulls::MovedRound>>,
        /// The task never ran: its provider refused the model when its session started,
        /// before the model did any work (#1963). Sent with `refused`, so an older requester
        /// moves a squad step as it moves one any refusal stopped; a newer one counts it as
        /// neither an attempt nor the model's failure.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_refused: Option<crate::model_refusals::ModelRefused>,
        /// The providers whose sign-in failed as the task ran, on any of its routes (#4476),
        /// once one did. Not in the signed record, which older requesters couldn't verify with
        /// it. Older peers don't say: their error is read for it instead.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failed_sign_ins: Option<Box<crate::model_refusals::FailedSignIns>>,
        /// The receiver's hourly task quota on the sender as it stands with this answer, and
        /// whether the sender refused the task for it (#2205). Older peers don't say.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quota: Option<TaskQuota>,
        /// What each of its model attempts spent its time on: tool calls by kind and duration,
        /// model turns, the machine's load and its checks' build and run times (#2470). Kinds,
        /// durations, counts and load numbers only. Older peers don't say; a reading the
        /// receiver can't parse is left out.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "readable"
        )]
        timing: Option<Vec<crate::llm::timing::AttemptTiming>>,
        /// Where in `output` its model's own answer is, in bytes: the worker's notes and summary
        /// are around it (#4569). None if no model answered, and from older peers.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "readable"
        )]
        answer: Option<std::ops::Range<usize>>,
    },
    /// Where a task the receiver delegated is now (sent while it runs, when it moves on).
    TaskProgress {
        task_id: u64,
        progress: Progress,
    },
    /// How busy the sender is with peers' tasks (sent when it changes).
    Load {
        running: u32,
        queued: u32,
        slots: u32,
        /// How many running or queued tasks are the receiver's.
        #[serde(default)]
        yours: u32,
        /// Tasks waiting outside a slot, without any task details.
        #[serde(default, skip_serializing_if = "WaitCounts::is_empty")]
        waiting: WaitCounts,
        /// The sender is finishing accepted work and not taking new work.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        paused: bool,
        /// Shared by the agents using this Proofkin home. Older agents omit it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<MachineInfo>,
        /// The most tasks that may wait for one of its slots; past it, tasks are refused.
        /// Older agents omit it (and queue without a limit).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        queue_limit: Option<u32>,
        /// Whether it can take a task now, sent with `machine_withheld` in place of its
        /// machine's readings (#1214). Older agents omit it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        room: Option<bool>,
        /// Its owner shares its machine's readings only with the owner's own peers, and with
        /// other people's that the owner opts in (#1214): the receiver gets its slots and
        /// `room`, and no `machine`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        machine_withheld: bool,
        /// The editing tasks in each folder the receiver may use, by folder (#1286). Older
        /// agents omit it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folders: Option<std::collections::BTreeMap<String, FolderTasks>>,
        /// What its work keeps on disk and its last cleanup (#1614), sent with `machine`: none
        /// when its machine's readings are withheld. Older agents omit it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        housekeeping: Option<crate::housekeeping::Report>,
        /// The receiver's tasks waiting for one of its slots, in the order they start, each
        /// with its place in its whole queue (#1839). Older agents omit it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        queue: Vec<QueuedTask>,
        /// What the sender's machine holds its queue for while it has free slots, whoever's
        /// tasks wait, in the words of a queued task's progress (#4247): what its next task
        /// waits for first, then the rest. Empty when nothing does, as with only tasks that wait
        /// for a folder, and when its machine's readings are withheld. Older agents omit it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        queue_holds: Vec<String>,
        /// What holds the checks waiting in the sender's own Proofkin home, in the words of a
        /// waiting check's progress (#4247): the floors and ceiling it looks at, then its check
        /// slots, all in use. Empty with none waiting, when it can't tell, and when its machine's
        /// readings are withheld. Older agents omit it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        check_holds: Vec<String>,
        /// The receiver's hourly task quota on the sender (#2205): none when the receiver may
        /// not delegate to it. Older agents omit it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quota: Option<TaskQuota>,
        /// The tools a model's shell needs, as the sender's sandbox runs them (#4895, see
        /// [`crate::tool_check`]). None says nothing of them: from older agents, and before the
        /// first check ends. While the sender's machine's readings are withheld it holds only
        /// whether there is a PowerShell 7, and what helps.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "readable"
        )]
        tools: Option<Vec<ToolReport>>,
    },
    /// What the sender's machine used since its last report, a sample every 15 seconds
    /// (see [`crate::telemetry`]): sent every 30 seconds while it serves, and at once when
    /// one of its floors or its ceiling is crossed. Numbers only. Older peers ignore it.
    Telemetry {
        /// The machine's random ID, as in [`MachineInfo::id`].
        machine: String,
        samples: Vec<MachineSample>,
    },
    /// Asks a team member to approve a plan step; answered with `TaskResult`
    /// (`ok` = approved) and withdrawn with `TaskCancel`.
    ApprovalRequest {
        task_id: u64,
        title: String,
        text: String,
        /// What to look at before answering, by path in the project: the UX
        /// prototype (`prototype/...`), review decks and design documents
        /// (`review/*.md`, `design/*.md`), shown in a sandboxed preview.
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        preview: std::collections::BTreeMap<String, String>,
        /// The same for a UX prototype only, by path under `prototype/` (v0.5.0 peers).
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        prototype: std::collections::BTreeMap<String, String>,
        /// The approver may also ask for changes: the work is done again with their note,
        /// then they are asked again (older approvers only approve or reject).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        changes: bool,
    },
    /// The requester no longer wants the result of `task_id`; the worker stops it.
    TaskCancel {
        task_id: u64,
    },
    /// The step that `task_id` runs reached its timeout, so its requester stops it (#4837). Sent
    /// just before its `TaskCancel`: the worker keeps the branch of its unfinished work until its
    /// requester says no resume needs it. Older workers ignore it and stop at the `TaskCancel`.
    TaskTimedOut {
        task_id: u64,
    },
    /// The requester's plan is paused, or waits, while `task_id` was last said to be queued
    /// (#5226). The worker stops it only if it never had one of its slots, and says so with
    /// [`Progress::withdrawn`] before its result. One that started goes on, as what the requester
    /// last heard may be older than that. Sent only to peers whose hello says `withdraws`.
    TaskWithdraw {
        task_id: u64,
    },
    /// The plan steps the requester's kept runs still wait for at this worker, read from their
    /// journals as it starts again (#1991). Sent as it connects, before its runs go on: the
    /// worker keeps each of them running, past the usual grace for its requester to send its
    /// steps again, until the requester sends it again or stops it. Older peers ignore it and
    /// keep the grace.
    KeptSteps {
        task_ids: Vec<u64>,
        /// The lessons repairs (#2848) the requester still waits for at this worker, by task:
        /// the worker keeps each of them running, past the usual grace, until the requester
        /// sends it again or stops it, as it keeps a named step. A repair it doesn't name stops
        /// after the grace. Older peers ignore it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        repairs: Vec<u64>,
        /// What the requester's runs still need of the branches its done steps' tasks left at
        /// this worker (#4182), at most a hundred a message: sent, with no steps or repairs,
        /// once the worker connects and again when it changes. The worker keeps the last word
        /// on each task the requester gave it. Older peers ignore it.
        #[serde(
            default,
            deserialize_with = "crate::branch_needs::readable",
            skip_serializing_if = "Vec::is_empty"
        )]
        branches: Vec<crate::branch_needs::BranchNeed>,
    },
    /// The requester's new rank for its task `task_id` (#1839): its plan's priority changed,
    /// its owner moved it in line by hand, or it moved up for waiting past the limit. The
    /// worker puts the tasks waiting for its slots in the new order. Sent only to peers whose
    /// hello says `ranks`; older peers keep their queue first in, first out.
    TaskRank {
        task_id: u64,
        #[serde(default)]
        rank: Rank,
    },
    /// The sender's plan takes the model's answer of its task `task_id`, a step told how to say
    /// that it isn't done (#4569): the worker's memory may learn from it. Older peers ignore it.
    AnswerAccepted {
        task_id: u64,
    },
    /// Ask for the action its card offered. Older peers send no offer number.
    PullRetry {
        task_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offer: Option<u64>,
    },
    /// Pause this pull request step (no review, conflict or CI round, no merge) or resume
    /// it (#1035). Older peers ignore it.
    PullPause {
        task_id: u64,
        paused: bool,
    },
    /// What is left of this pull request step's `timeout=` (#4664), said again while it runs:
    /// a round that would run past it ends before it, keeping its edits. Older peers ignore it.
    PullTimeLeft {
        task_id: u64,
        secs: u64,
        /// What more a round has while it merges the base branch in, whose time doesn't count
        /// yet (#1943).
        #[serde(default)]
        merging_secs: u64,
    },
    /// Ask this pull request step to merge its base branch in now, though GitHub reports no
    /// conflict: the boss's merge queue merges a head only once it contains the latest base.
    PullUpdate {
        task_id: u64,
    },
    /// The sign-in that this pull request step's round waits for works again, as another task
    /// of its provider's showed (#4476): the round goes on now, not at its next try. Sent only
    /// to a peer that said the sign-in failed ([`Progress::sign_in`]), again while it says the
    /// round waits. Older peers ignore it.
    PullSignedIn {
        task_id: u64,
        /// The failure it is about, as [`RoundSignIn::at`] says: a later one still waits.
        at: u64,
    },
    /// The reviews that peers the boss asked posted on this pull request step's pull request
    /// (#4770), as the boss recorded them: the step's rounds act on their comments as on another
    /// reviewer's. Also the peers that check the fixes of their own findings, whose threads its
    /// rounds leave to them. Sent again now and then, each time all of them. Older peers ignore
    /// it.
    PullPeerReviews {
        task_id: u64,
        reviews: Vec<crate::pulls::peer_review::PostedReview>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        checkers: Vec<crate::pulls::peer_review::FixChecker>,
    },
    /// Ask this pull request step, whose CI didn't start on its head, to start it again now
    /// with an empty commit of the head's tree (#1367). Older peers ignore it.
    PullRunCi {
        task_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offer: Option<u64>,
    },
    /// Ask this pull request step to run a review round now on every open review thread its
    /// rounds act on, the ones it declined included (#1388). Older peers ignore it.
    PullAddressReviews {
        task_id: u64,
        /// Only from the task's boss, for this pull request and one review round (#3975).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant: Option<crate::pulls::retry::ReviewGrant>,
    },
    /// What the sender's forward of this pull request step's repository heard (#2803), sent
    /// only to peers whose hello says `relays_events`: each event the step's subscriptions want
    /// wakes it, as one its own forward heard would. Only what routes an event, never its
    /// payload. Older peers ignore it.
    PullEvents {
        task_id: u64,
        /// Whether the sender's forward listens: while it says so, at least every
        /// [`PULL_EVENTS_FRESH`], the step looks every 5 to 10 minutes, else every 60 s.
        listening: bool,
        /// The events the step's subscriptions may want, oldest first.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        events: Vec<crate::github_events::GithubEvent>,
        /// The step reads everything again: the sender's forward connected again, or events
        /// were let go before it sent them.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reread: bool,
    },
    /// The sender's folders the receiver may now use (sent when its grant changes).
    Shares {
        shares: Vec<ShareInfo>,
    },
    /// The sender's models and the ones its account offers, as its hello says them
    /// (sent when they change).
    Models {
        #[serde(default)]
        models: crate::models::Models,
        #[serde(default)]
        offers: crate::models::Offers,
    },
    /// Asks the receiver to list the models `provider` offers its account again and tell the
    /// sender (`models`): its provider refused a model when a task of the sender's started
    /// there, so its list may be stale (#1963). Older peers ignore it.
    ModelsRequest {
        provider: Provider,
    },
    /// The factory agents the sender publishes to the receiver now, as its hello says them
    /// (sent when they change; empty: none any more).
    Catalog {
        #[serde(default)]
        entries: Vec<CatalogItem>,
    },
    /// The sender's owner's name as people read it, as its hello says it (sent when it
    /// changes; none: they cleared it). Older peers ignore it.
    DisplayName {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
    },
    /// The repositories, `host/owner/name`, whose development lessons the sender tends now
    /// (#4732, sent to its owner's own peers when they change; empty: none any more). The
    /// receiver leaves their compaction to it while it is its boss. Older peers ignore it, and
    /// never send it.
    LessonsTended {
        #[serde(default)]
        repos: Vec<String>,
        /// Those of `repos` whose compaction the sender leaves to its own boss, each with the
        /// endpoint ids of that boss, of the one that boss leaves it to, and so on: how agents
        /// that are each other's bosses in a circle learn of it. Of more than 32, only the first
        /// 33 count, which says that there are more.
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        left: std::collections::BTreeMap<String, Vec<String>>,
    },
    /// The open lessons compactions the sender and the receiver both know (#4732), sent only
    /// to its owner's own peers, once as they connect and then when they change. Anyone can
    /// write on a pull request who opened it, so the boss takes one over only on this word.
    /// Older peers ignore it, and never send it: each then follows only its own.
    LessonsCompactions {
        /// Those the sender opened, for the receiver, its boss, to take over.
        #[serde(default)]
        opened: Vec<LessonsCompaction>,
        /// Those the sender took over from the receiver, which leaves them alone meanwhile. Once
        /// the receiver is no longer its owner's own, until the sender's work on them ended.
        #[serde(default)]
        followed: Vec<LessonsCompaction>,
    },
    /// Asks for the bundle of a release the receiver publishes to the sender; answered with
    /// `bundle`.
    BundleRequest {
        request_id: u64,
        agent: String,
        version: String,
    },
    /// A release's bundle, or why it isn't sent.
    Bundle {
        request_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bundle: Option<Box<Bundle>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// The sender's release, not a URL or an executable supplied by the sender.
    UpgradeRequest {
        request_id: u64,
        version: String,
    },
    /// Like `upgrade_request`, from a peer this agent lets control it (Upgrade now): stop
    /// the tasks running here and install the release without waiting for an idle moment.
    /// Older peers ignore it.
    UpgradeNow {
        request_id: u64,
        version: String,
    },
    UpgradePermission {
        allowed: bool,
    },
    UpgradeStatus {
        request_id: u64,
        status: UpgradeStatus,
    },
    ControlRequest {
        request_id: u64,
        state: ControlState,
        now: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<ControlOrigin>,
    },
    ControlStatus {
        request_id: u64,
        status: ControlStatus,
    },
    ControlPermission {
        allowed: bool,
        /// What the grant covers; older agents omit it, and so does a grant of both.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<ControlScope>,
    },
    ControlAvailability {
        availability: PeerAvailability,
    },
    /// Asks a peer that lets the sender control it to change its resource limits: the
    /// limits set here replace its own, the rest stay; `reset` first clears them all (back
    /// to its owner's). The peer keeps them within the ranges its owner allows.
    LimitsRequest {
        request_id: u64,
        #[serde(default)]
        limits: ResourceLimits,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reset: bool,
    },
    /// A peer's answer to a [`Message::LimitsRequest`]: its limits now, or why it refused.
    LimitsStatus {
        request_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limits: Option<ResourceLimits>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refused: Option<String>,
    },
    /// A controlling boss's proposal to change this agent's limits, with its evidence
    /// (#1114), for its owner to apply on its own page. Boxed to keep [`Message`] small.
    CapacityProposal {
        proposal: Box<crate::capacity::LimitProposal>,
    },
    /// A lead turn's model calls one of its lead's tools (a JSON-RPC `method` such as
    /// `tools/call`, with its `params`); the requester runs it under the session's rules
    /// and answers with `lead_reply`. Sent by the worker running `task_id`.
    LeadCall {
        task_id: u64,
        call_id: u64,
        method: String,
        #[serde(default)]
        params: serde_json::Value,
    },
    /// The requester's answer to a `lead_call`: the JSON-RPC result, or why it failed.
    LeadReply {
        task_id: u64,
        call_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// The repositories whose pull requests the sender now reviews for the receiver, as
    /// its hello says them (sent when its owner's opt-in changes; empty: none any more).
    Reviews {
        #[serde(default)]
        reviews: Vec<crate::pulls::peer_review::ReviewerInfo>,
    },
    /// Whether the sender uses each review the receiver last offered it (its hello's or its
    /// `reviews`), or the step that is missing (#4770): sent for each such message, and when a
    /// check of the receiver's GitHub account changed something. It is only about the
    /// receiver's own offers. Older peers ignore it, and never send it.
    ReviewStandings {
        #[serde(default)]
        standings: Vec<crate::agent::ReviewStanding>,
    },
    /// Asks the receiver to review a pull request with its own GitHub account (#1127);
    /// answered with `review_answer`.
    ReviewRequest {
        request_id: u64,
        ask: Box<crate::pulls::peer_review::ReviewAsk>,
    },
    /// The outcome of a `review_request`: the review's link, or why there is none.
    ReviewAnswer {
        request_id: u64,
        answer: Box<crate::pulls::peer_review::ReviewAnswer>,
    },
    /// The sender took a `review_request` and reviews now (#4770). Older bosses ignore it.
    ReviewTaken {
        request_id: u64,
    },
    /// Asks the receiver to approve a pull request's head with its own GitHub account, under
    /// its owner's approve mode (#1128); answered with `approve_answer`.
    ApproveRequest {
        request_id: u64,
        ask: Box<crate::pulls::peer_approve::ApproveAsk>,
    },
    /// The outcome of an `approve_request`: the approval's link, or the condition that failed.
    ApproveAnswer {
        request_id: u64,
        answer: Box<crate::pulls::peer_approve::ApproveAnswer>,
    },
    /// Asks the receiver to prove its owner's GitHub account for this pair of agents (#1204);
    /// answered with `account_proof` naming the same nonce.
    AccountChallenge {
        nonce: String,
    },
    /// A signed proof of the sender's GitHub account for an `account_challenge`, or why it
    /// has none. No token is sent (see [`crate::account_proof`]).
    AccountProof {
        nonce: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proof: Option<Box<crate::account_proof::AccountProof>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// The connection is closing deliberately, not waiting on a network recovery.
    Goodbye,
    /// Asks a connected worker that lets the sender control it to link a repository the
    /// sender just made on GitHub, as its folder for the sender (see
    /// [`crate::repo_new::link_for_peer`]); answered with `repo_link_answer`. Older peers
    /// ignore it.
    RepoLinkRequest {
        request_id: u64,
        ask: Box<crate::repo_new::LinkAsk>,
    },
    /// What the worker linked for a `repo_link_request`, or why it didn't.
    RepoLinkAnswer {
        request_id: u64,
        answer: Box<crate::repo_new::LinkAnswer>,
    },
    /// Asks the receiver, one of the sender's owner's own peers, to clone a repository Connect
    /// a repository connects, or save its checks or skill there (#2191, see
    /// [`crate::repo_connect::member::serve`]); answered with `repo_connect_answer`. Older
    /// peers ignore it.
    RepoConnectRequest {
        request_id: u64,
        ask: Box<crate::repo_connect::member::MemberAsk>,
    },
    /// What the receiver of a `repo_connect_request` did, or why it didn't.
    RepoConnectAnswer {
        request_id: u64,
        answer: Box<crate::repo_connect::member::MemberAnswer>,
    },
    /// A message type from a newer version; ignored so mixed versions keep working.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum UpgradeStatus {
    Waiting {
        /// The release a pending request was for, before this newer one replaced it. Older
        /// peers ignore it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instead_of: Option<String>,
        /// It is stopping its tasks to install now (Upgrade now), not waiting to be idle.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        now: bool,
    },
    Installing,
    Refused {
        reason: String,
    },
    Installed {
        /// Added to the feed, such as that the GitHub CLI's sign-in found the release.
        /// Older peers ignore it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    Restarting,
    RestartFailed {
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlState {
    Online,
    Paused,
    Offline,
}

impl ControlState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Paused => "paused",
            Self::Offline => "offline",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ControlStatus {
    Applied,
    Waiting { steps_left: usize },
    TimedOut,
    Refused { reason: String },
}

/// A pause report for one controller, without identifying any other requester.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerPauseReport {
    Online,
    Paused,
    AtYourRequest,
}

/// A separate snapshot for controllers, including when there was no request on
/// this connection (e.g. the peer started up on standby).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerAvailability {
    pub standby: bool,
    /// The local sign-in service restarts the running agent on failure.
    #[serde(default)]
    pub service: bool,
    pub waiting_for_idle: Option<usize>,
    /// Older peers report pause only in Load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause: Option<PeerPauseReport>,
    /// Step identifiers, not prompts, results or task details.
    pub steps: Vec<String>,
    pub steps_left: usize,
}

/// Counts of tasks waiting for something outside the serving agent, by kind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WaitCounts {
    pub github: u32,
    pub owner: u32,
    pub team: u32,
}

impl WaitCounts {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The editing tasks in one shared folder (#1286): those running there, those waiting for
/// it, and how many of both are the receiver's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FolderTasks {
    pub running: u32,
    pub queued: u32,
    pub yours: u32,
}

/// The receiver's hourly task quota on the sender (#2205, `proofkin peers allow
/// --tasks-per-hour`): the sender admits at most `per_hour` of the receiver's tasks in any
/// hour, and refuses the next one until the oldest leaves the hour. A pull request step's
/// rounds count once, as the step's task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskQuota {
    /// The receiver's tasks the sender admits an hour.
    pub per_hour: u32,
    /// Of them, those it admitted in the last hour.
    pub used: u32,
    /// Seconds until the oldest of those leaves the hour and frees one: none when it admitted
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frees_in_secs: Option<u64>,
    /// With a task's answer: the sender refused that task for this quota, not for another
    /// reason.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refused: bool,
    /// The receiver's pull request steps among those it admitted in the last hour: their next
    /// rounds count none, so the receiver needn't hold them back, even after a restart that
    /// lost what it sent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<CountedStep>,
}

/// A pull request step a [`TaskQuota`] counted already: its run and its name on its
/// requester's side, as its task's [`Origin`] says them, and the branch its pull request is on.
/// A task of the step on another branch is a new task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountedStep {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    pub step: String,
    #[serde(default)]
    pub branch: String,
}

impl TaskQuota {
    /// Whether a new task would be refused for it now.
    pub fn reached(&self) -> bool {
        self.used >= self.per_hour
    }
}

/// A report for one Proofkin home, not just for the peer sending it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineInfo {
    /// A randomly generated UUID, not a host name or address.
    pub id: String,
    pub tasks_running: u32,
    pub checks_running: u32,
    pub checks_waiting: u32,
    /// What the machine has left. Older agents send none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<MachineResources>,
    /// The tasks the agents on this machine may run at once, all together, when a budget is
    /// set (`PROOFKIN_MACHINE_TASKS` or `proofkin agent limits --machine-tasks`). Without
    /// one, it is the sum of the agents' slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_budget: Option<u32>,
    /// The machine's check slots. Older agents send none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_slots: Option<u32>,
    /// The sending agent's own floors and ceiling (`proofkin agent limits`); those left out
    /// are the defaults.
    #[serde(default, skip_serializing_if = "ResourceLimits::is_empty")]
    pub limits: ResourceLimits,
    /// Its owner's own limits and how far a controlling boss may set each. Older agents
    /// send none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<OwnerLimits>,
    /// For an agent in WSL: the machine ID of the Windows that hosts it, which that Windows'
    /// agents report and confirm by naming it among their `guests` (#2268). A boss counts it
    /// with them then (see [`crate::machine_link`]). Older agents send none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// The agents in WSL on this machine that link to it, by endpoint ID: those registered in
    /// its Proofkin home (#2268). Older agents send none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guests: Vec<String>,
    /// What moving a profile's work folders here (`proofkin setup work-drive`) changed of the
    /// processors antivirus keeps busy while checks run, once checks since measured it, for a
    /// day (#2268). Older agents send none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved: Option<WorkMove>,
    /// In a boss's list of its peers, a guest it counts with its host (#2268): the machine ID
    /// the guest reported, its own Proofkin home's, while `id` is its host's. Agents don't send
    /// it, and a boss ignores one sent; its web UI gets it.
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub joined_from: Option<String>,
    /// In a boss's list of its peers (#2408): which of the machine's agents enforce a task
    /// budget, each with its own, and which run without one, as the boss merged their reports
    /// (see [`crate::machine_link::merge`]); `task_budget` is then the least of them. Agents
    /// don't send it, and a boss ignores one sent; its web UI gets it.
    #[serde(skip_deserializing, skip_serializing_if = "MachineBudgets::is_empty")]
    pub budgets: MachineBudgets,
}

/// Which agents of a machine enforce a task budget, each with its own, and which run without
/// one, by a boss's names for them (#2408). Each agent enforces its own budget
/// (`PROOFKIN_MACHINE_TASKS` or `proofkin agent limits --machine-tasks`) against all the tasks
/// of its Proofkin home, so a budget holds the machine only where each of its agents enforces
/// it. A WSL guest's agents are apart, in `guests`: a guest's own budget caps only its own
/// home's tasks (#2268).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct MachineBudgets {
    /// The agents that enforce a task budget, with each one's.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub enforced: std::collections::BTreeMap<String, u32>,
    /// The agents that run without one, sorted.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub without: Vec<String>,
    /// The agents of its WSL guests' homes, each with its own budget, or none.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub guests: std::collections::BTreeMap<String, Option<u32>>,
}

impl MachineBudgets {
    pub fn is_empty(&self) -> bool {
        self.enforced.is_empty() && self.without.is_empty() && self.guests.is_empty()
    }
}

/// What moving a profile's work folders changed of what antivirus uses of a machine's
/// processors while checks run (#2268, see [`crate::work_folders::antivirus`]): before the
/// move and since, in numbers only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkMove {
    /// When the work folders moved, in Unix milliseconds: which move it is.
    pub at_ms: u64,
    /// The machine's task budget while the checks since the move ran, which a higher one
    /// starts from: none when it had none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<u32>,
    pub before: ChecksUse,
    pub after: ChecksUse,
}

/// What antivirus and the checks themselves kept busy of a machine's processors while a
/// profile's checks ran, in thousandths of a processor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChecksUse {
    /// How many checks it measured.
    pub checks: u32,
    /// The processors antivirus kept busy for each check running at once, on average.
    pub antivirus: u32,
    /// The processors a check kept busy itself, on average, where they were measured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own: Option<u32>,
}

/// An agent's owner's limits, and how far a controlling boss may change them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerLimits {
    /// The owner's own limits; those left out are the defaults.
    #[serde(default, skip_serializing_if = "ResourceLimits::is_empty")]
    pub limits: ResourceLimits,
    pub bounds: Bounds,
    /// The boss whose changes are in effect, if one changed them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_by: Option<String>,
}

/// What a peer's control grant covers (`proofkin peers control boss on --availability`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlScope {
    /// It may set this agent's availability: online, paused or offline.
    pub availability: bool,
    /// It may change this agent's limits, within the ranges its owner allows.
    pub limits: bool,
}

impl Default for ControlScope {
    fn default() -> Self {
        Self {
            availability: true,
            limits: true,
        }
    }
}

impl ControlScope {
    pub fn is_all(&self) -> bool {
        *self == Self::default()
    }

    /// "availability and limits", "availability only" or "limits only".
    pub fn describe(&self) -> &'static str {
        match (self.availability, self.limits) {
            (true, true) => "availability and limits",
            (true, false) => "availability only",
            (false, true) => "limits only",
            (false, false) => "nothing",
        }
    }
}

/// Free and total space on a volume, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskSpace {
    pub free: u64,
    pub total: u64,
}

/// A machine's processors, memory and disk space: numbers only, never paths or host names.
/// A field is left out when the machine can't read it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MachineResources {
    /// Logical processors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub processors: Option<u32>,
    /// Processor use over the last minute, in percent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_percent: Option<u32>,
    /// Bytes of memory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_total: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_available: Option<u64>,
    /// The volume of the Proofkin home.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home_disk: Option<DiskSpace>,
    /// The other volumes holding the shared folders' worktrees.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub worktree_disks: Vec<DiskSpace>,
    /// Bytes in the agent's worktrees, with their build caches.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktrees_size: Option<u64>,
    /// Bytes in the model's session logs of the agent's profile, which its housekeeping removes
    /// after their retention (#1614). Older agents leave it out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_logs_size: Option<u64>,
}

/// One reading of a machine for its short history (issue #1112): numbers only, never paths,
/// process names or host names. A field is left out when the machine can't read it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MachineSample {
    /// Seconds before the report was sent that it was taken (the receiver dates it by its own
    /// clock); in the boss's history, when it was taken, in Unix milliseconds.
    #[serde(skip_serializing_if = "is_zero")]
    pub ago: u64,
    #[serde(skip_serializing_if = "is_zero")]
    pub at_ms: u64,
    /// Processor use since the sample before, in percent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_percent: Option<u32>,
    /// Bytes of memory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_total: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_available: Option<u64>,
    /// The volume of the Proofkin home, then the other volumes of the worktrees.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub disks: Vec<DiskSpace>,
    /// Tasks and checks running on the machine.
    pub tasks: u32,
    pub checks: u32,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// An agent's own limits on starting work (`proofkin agent limits`); each one left out
/// keeps its default (see [`crate::resources`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ResourceLimits {
    /// Bytes of available memory under which work waits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_floor: Option<u64>,
    /// Bytes of free disk space under which work waits and build caches are removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_floor: Option<u64>,
    /// Percent of processor time over a minute above which checks wait.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_ceiling: Option<u32>,
    /// Tasks the agents on this machine run at once, all together.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine_tasks: Option<u32>,
    /// Peers' tasks this agent runs at once (default 2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tasks: Option<u32>,
    /// Peers' tasks that may wait for one of this agent's slots (default 10); past it,
    /// tasks are refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<u32>,
}

impl ResourceLimits {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// These limits with those set in `change` replacing them.
    pub fn with(&self, change: &Self) -> Self {
        Self {
            memory_floor: change.memory_floor.or(self.memory_floor),
            disk_floor: change.disk_floor.or(self.disk_floor),
            cpu_ceiling: change.cpu_ceiling.or(self.cpu_ceiling),
            machine_tasks: change.machine_tasks.or(self.machine_tasks),
            tasks: change.tasks.or(self.tasks),
            queue: change.queue.or(self.queue),
        }
    }

    /// The limits set here, in words: "tasks at once 3", "queue 5".
    pub fn changed(&self) -> Vec<String> {
        use crate::resources::gib;
        let mut set = Vec::new();
        if let Some(n) = self.tasks {
            set.push(format!("tasks at once {n}"));
        }
        if let Some(n) = self.queue {
            set.push(format!("queue {n}"));
        }
        if let Some(n) = self.machine_tasks {
            set.push(format!("tasks on this machine {n}"));
        }
        if let Some(n) = self.cpu_ceiling {
            set.push(format!("processor ceiling {n}%"));
        }
        if let Some(n) = self.memory_floor {
            set.push(format!("memory floor {}", gib(n)));
        }
        if let Some(n) = self.disk_floor {
            set.push(format!("disk floor {}", gib(n)));
        }
        set
    }

    /// The tasks this agent runs at once.
    pub fn task_slots(&self) -> u32 {
        self.tasks
            .unwrap_or(crate::agent::MAX_CONCURRENT_TASKS as u32)
    }

    /// The tasks that may wait for one of its slots.
    pub fn queue_limit(&self) -> u32 {
        self.queue.unwrap_or(crate::agent::TASK_QUEUE as u32)
    }

    /// Refuses a processor ceiling outside 1 to 100 percent and a budget of no tasks.
    pub fn validate(&self) -> Result<()> {
        if let Some(ceiling) = self.cpu_ceiling {
            anyhow::ensure!(
                (1..=100).contains(&ceiling),
                "the processor ceiling must be a percentage from 1 to 100, not {ceiling}"
            );
        }
        if self.machine_tasks == Some(0) {
            anyhow::bail!("the machine's task budget must be at least 1");
        }
        if self.tasks == Some(0) {
            anyhow::bail!("the tasks this agent runs at once must be at least 1");
        }
        Ok(())
    }

    /// In words, with the defaults of those left out: "memory floor: 4 GiB; disk floor:
    /// the larger of 10% and 10 GiB; processor ceiling: 90%; tasks on this machine: the
    /// agents' slots; tasks at once: 2; queue: 10".
    pub fn summary(&self) -> String {
        use crate::resources::gib;
        let memory = self
            .memory_floor
            .map_or_else(|| "the larger of 10% and 2 GiB".to_owned(), gib);
        let disk = self
            .disk_floor
            .map_or_else(|| "the larger of 10% and 10 GiB".to_owned(), gib);
        let ceiling = self.cpu_ceiling.unwrap_or(crate::resources::CPU_CEILING);
        let tasks = self.machine_tasks.map_or_else(
            || {
                std::env::var(crate::check_slots::MACHINE_TASKS_ENV)
                    .map(|budget| format!("{} (from the environment)", budget.trim()))
                    .unwrap_or_else(|_| "the agents' own slots".to_owned())
            },
            |budget| budget.to_string(),
        );
        format!(
            "memory floor: {memory}; disk floor: {disk}; processor ceiling: {ceiling}%; tasks on this machine: {tasks}; tasks at once: {}; queue: {}",
            self.task_slots(),
            self.queue_limit()
        )
    }
}

/// How far an agent's owner lets a controlling boss go with each limit
/// (`proofkin agent limits --tasks-max 4`). One left out lets a boss only lower the load:
/// fewer tasks, a shorter queue, higher floors or a lower ceiling than the owner's own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LimitRanges {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tasks_max: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_max: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine_tasks_max: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_ceiling_max: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_floor_min: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_floor_min: Option<u64>,
}

impl LimitRanges {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// These ranges with those set in `change` replacing them.
    pub fn with(&self, change: &Self) -> Self {
        Self {
            tasks_max: change.tasks_max.or(self.tasks_max),
            queue_max: change.queue_max.or(self.queue_max),
            machine_tasks_max: change.machine_tasks_max.or(self.machine_tasks_max),
            cpu_ceiling_max: change.cpu_ceiling_max.or(self.cpu_ceiling_max),
            memory_floor_min: change.memory_floor_min.or(self.memory_floor_min),
            disk_floor_min: change.disk_floor_min.or(self.disk_floor_min),
        }
    }

    /// Refuses a maximum of no tasks and a ceiling outside 1 to 100 percent.
    pub fn validate(&self) -> Result<()> {
        if self.tasks_max == Some(0) {
            anyhow::bail!("the most tasks at once a boss may set must be at least 1");
        }
        if self.machine_tasks_max == Some(0) {
            anyhow::bail!("the most tasks on this machine a boss may set must be at least 1");
        }
        if let Some(ceiling) = self.cpu_ceiling_max {
            anyhow::ensure!(
                (1..=100).contains(&ceiling),
                "the highest processor ceiling a boss may set must be a percentage from 1 to 100, not {ceiling}"
            );
        }
        Ok(())
    }

    /// In words: "a controlling boss may set tasks at once up to 4 and queue up to 30, and
    /// only lower the rest".
    pub fn summary(&self) -> String {
        use crate::resources::gib;
        let mut set = Vec::new();
        let mut push = |name: &str, value: Option<String>| {
            if let Some(value) = value {
                set.push(format!("{name} {value}"));
            }
        };
        push("tasks at once up to", self.tasks_max.map(|n| n.to_string()));
        push("queue up to", self.queue_max.map(|n| n.to_string()));
        push(
            "tasks on this machine up to",
            self.machine_tasks_max.map(|n| n.to_string()),
        );
        push(
            "processor ceiling up to",
            self.cpu_ceiling_max.map(|n| format!("{n}%")),
        );
        push("memory floor down to", self.memory_floor_min.map(gib));
        push("disk floor down to", self.disk_floor_min.map(gib));
        if set.is_empty() {
            return "a controlling boss may only lower the load".to_owned();
        }
        let rest = if set.len() == 6 {
            ""
        } else {
            ", and only lower the rest"
        };
        format!("a controlling boss may set {}{rest}", set.join(", "))
    }
}

/// How far a controlling boss may set each of an agent's limits: its owner's range, or
/// without one the owner's own value (or default), so the boss only lowers the load.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bounds {
    pub tasks_max: u32,
    pub queue_max: u32,
    /// None: no budget bounds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_tasks_max: Option<u32>,
    pub cpu_ceiling_max: u32,
    pub memory_floor_min: u64,
    pub disk_floor_min: u64,
}

impl Bounds {
    /// The bounds the owner's `limits` and `ranges` set, the default floors read from the
    /// machine's `resources` when it reports them; `env_budget` is the machine's task
    /// budget from the environment.
    pub fn new(
        owner: &ResourceLimits,
        ranges: &LimitRanges,
        resources: Option<&MachineResources>,
        env_budget: Option<u32>,
    ) -> Self {
        let memory = resources.and_then(|r| r.memory_total).map_or_else(
            || owner.memory_floor.unwrap_or(crate::resources::MEMORY_FLOOR),
            |total| crate::resources::memory_floor(total, owner),
        );
        let disk = resources
            .into_iter()
            .flat_map(|r| r.home_disk.iter().chain(&r.worktree_disks))
            .map(|volume| crate::resources::disk_floor(volume.total, owner))
            .max()
            .unwrap_or_else(|| owner.disk_floor.unwrap_or(crate::resources::DISK_FLOOR));
        Self {
            tasks_max: ranges.tasks_max.unwrap_or(owner.task_slots()),
            queue_max: ranges.queue_max.unwrap_or(owner.queue_limit()),
            machine_tasks_max: ranges
                .machine_tasks_max
                .or(owner.machine_tasks)
                .or(env_budget),
            cpu_ceiling_max: ranges
                .cpu_ceiling_max
                .unwrap_or(owner.cpu_ceiling.unwrap_or(crate::resources::CPU_CEILING)),
            memory_floor_min: ranges.memory_floor_min.unwrap_or(memory),
            disk_floor_min: ranges.disk_floor_min.unwrap_or(disk),
        }
    }

    /// Refuses a boss's `limits` past these bounds, naming each one: "tasks: 6 is over this
    /// agent's maximum of 4".
    pub fn check(&self, limits: &ResourceLimits) -> Result<()> {
        use crate::resources::gib;
        let mut over = Vec::new();
        let mut most = |name: &str, value: Option<u32>, max: Option<u32>, unit: &str| {
            if let (Some(value), Some(max)) = (value, max)
                && value > max
            {
                over.push(format!(
                    "{name}: {value}{unit} is over this agent's maximum of {max}{unit}"
                ));
            }
        };
        most("tasks", limits.tasks, Some(self.tasks_max), "");
        most("queue", limits.queue, Some(self.queue_max), "");
        most(
            "machine tasks",
            limits.machine_tasks,
            self.machine_tasks_max,
            "",
        );
        most(
            "processor ceiling",
            limits.cpu_ceiling,
            Some(self.cpu_ceiling_max),
            "%",
        );
        let mut least = |name: &str, value: Option<u64>, min: u64| {
            if let Some(value) = value
                && value < min
            {
                over.push(format!(
                    "{name}: {} is under this agent's minimum of {}",
                    gib(value),
                    gib(min)
                ));
            }
        };
        least("memory floor", limits.memory_floor, self.memory_floor_min);
        least("disk floor", limits.disk_floor, self.disk_floor_min);
        if over.is_empty() {
            Ok(())
        } else {
            anyhow::bail!("{}", over.join("; "))
        }
    }

    /// Each limit a boss set in `limits`, with the range it is within: "tasks at once: 3
    /// (within your range 1 to 4)".
    pub fn describe(&self, limits: &ResourceLimits) -> Vec<String> {
        use crate::resources::gib;
        let mut set = Vec::new();
        if let Some(n) = limits.tasks {
            set.push(format!(
                "tasks at once: {n} (within your range 1 to {})",
                self.tasks_max
            ));
        }
        if let Some(n) = limits.queue {
            set.push(format!(
                "queue: {n} (within your range 0 to {})",
                self.queue_max
            ));
        }
        if let Some(n) = limits.machine_tasks {
            let range = self
                .machine_tasks_max
                .map_or_else(|| "1 or more".to_owned(), |max| format!("1 to {max}"));
            set.push(format!(
                "tasks on this machine: {n} (within your range {range})"
            ));
        }
        if let Some(n) = limits.cpu_ceiling {
            set.push(format!(
                "processor ceiling: {n}% (within your range 1% to {}%)",
                self.cpu_ceiling_max
            ));
        }
        if let Some(n) = limits.memory_floor {
            set.push(format!(
                "memory floor: {} (within your range {} or more)",
                gib(n),
                gib(self.memory_floor_min)
            ));
        }
        if let Some(n) = limits.disk_floor {
            set.push(format!(
                "disk floor: {} (within your range {} or more)",
                gib(n),
                gib(self.disk_floor_min)
            ));
        }
        set
    }
}

impl MachineResources {
    /// In words: "8 processors, 35% busy over the last minute; memory: 6 GiB of 16 GiB
    /// available; disk: 400 GiB of 500 GiB free; worktrees: 7 GiB; model session logs: 1.5 GiB".
    pub fn summary(&self) -> String {
        use crate::resources::gib;
        let mut parts = Vec::new();
        match (self.processors, self.cpu_percent) {
            (Some(count), Some(cpu)) => parts.push(format!(
                "{count} processor{}, {cpu}% busy over the last minute",
                if count == 1 { "" } else { "s" }
            )),
            (Some(count), None) => parts.push(format!(
                "{count} processor{}",
                if count == 1 { "" } else { "s" }
            )),
            (None, Some(cpu)) => parts.push(format!("processors {cpu}% busy over the last minute")),
            (None, None) => {}
        }
        if let (Some(total), Some(available)) = (self.memory_total, self.memory_available) {
            parts.push(format!(
                "memory: {} of {} available",
                gib(available),
                gib(total)
            ));
        }
        let disks: Vec<String> = self
            .home_disk
            .iter()
            .chain(&self.worktree_disks)
            .map(|disk| format!("{} of {} free", gib(disk.free), gib(disk.total)))
            .collect();
        if !disks.is_empty() {
            parts.push(format!("disk: {}", disks.join(", ")));
        }
        if let Some(size) = self.worktrees_size {
            parts.push(format!("worktrees: {}", gib(size)));
        }
        if let Some(size) = self.session_logs_size {
            parts.push(format!("model session logs: {}", gib(size)));
        }
        if parts.is_empty() {
            "resources not reported".to_owned()
        } else {
            parts.join("; ")
        }
    }
}

impl MachineInfo {
    /// Running checks may already be part of running tasks. Only the wait adds load.
    pub(crate) fn load(&self) -> u64 {
        u64::from(self.tasks_running) + u64::from(self.checks_waiting)
    }

    /// The task budget the machine's agent `name` enforces itself (#2408): as `budgets` says,
    /// once a boss merged the machine's reports; for an agent it doesn't name (a report not
    /// merged), the report's own.
    pub(crate) fn budget_of(&self, name: &str) -> Option<u32> {
        if let Some(budget) = self.budgets.enforced.get(name) {
            return Some(*budget);
        }
        if let Some(budget) = self.budgets.guests.get(name) {
            return *budget;
        }
        if self.budgets.without.iter().any(|agent| agent == name) {
            return None;
        }
        self.task_budget
    }

    pub fn summary(&self) -> String {
        let plural = |n| if n == 1 { "" } else { "s" };
        let tasks = self.tasks_running;
        let running = self.checks_running;
        let waiting = self.checks_waiting;
        format!(
            "{tasks} task{} running, {running} check{} running, {waiting} check{} waiting for a slot",
            plural(tasks),
            plural(running),
            plural(waiting)
        )
    }

    /// The machine's resources in words, or that it reported none (older agents).
    pub fn resources_summary(&self) -> String {
        self.resources.clone().unwrap_or_default().summary()
    }

    /// Why its agent holds tasks back, by what it reported: available memory or free space
    /// on one of its volumes under the agent's floor, as "6 GiB free disk, under its 10 GiB
    /// floor". None while it is above them, or reported no resources.
    pub(crate) fn under_floor(&self) -> Option<String> {
        use crate::resources::{disk_floor, gib, gib_up, memory_floor};
        let resources = self.resources.as_ref()?;
        if let (Some(total), Some(available)) = (resources.memory_total, resources.memory_available)
        {
            let floor = memory_floor(total, &self.limits);
            if total > 0 && available < floor {
                return Some(format!(
                    "{} available memory, under its {} floor",
                    gib(available),
                    gib_up(floor)
                ));
            }
        }
        resources
            .home_disk
            .iter()
            .chain(&resources.worktree_disks)
            .find_map(|disk| {
                let floor = disk_floor(disk.total, &self.limits);
                (disk.total > 0 && disk.free < floor).then(|| {
                    format!(
                        "{} free disk, under its {} floor",
                        gib(disk.free),
                        gib_up(floor)
                    )
                })
            })
    }

    /// How much room the machine has left, in thousandths: the least of its available
    /// memory, the free space on its fullest volume and its idle processor time, each as a
    /// share of the whole. None when it reported none of them.
    pub(crate) fn headroom(&self) -> Option<u64> {
        let resources = self.resources.as_ref()?;
        let share = |part: u64, whole: u64| {
            (whole > 0).then(|| (u128::from(part.min(whole)) * 1000 / u128::from(whole)) as u64)
        };
        let memory = resources
            .memory_total
            .zip(resources.memory_available)
            .and_then(|(total, available)| share(available, total));
        let disks = resources
            .home_disk
            .iter()
            .chain(&resources.worktree_disks)
            .filter_map(|disk| share(disk.free, disk.total));
        let idle = resources
            .cpu_percent
            .map(|cpu| u64::from(100 - cpu.min(100)) * 10);
        memory.into_iter().chain(disks).chain(idle).min()
    }
}

/// The Rust toolchain a shared folder's Cargo checks get on the agent that shares it, as it
/// measured it there (at start, then at most hourly; see [`crate::setup::share_toolchain`]):
/// versions and where the toolchain comes from, never paths. Older agents send none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShareToolchain {
    /// `rustc --version`'s version, e.g. `1.93.1`. None: Rust didn't answer there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rustc: Option<String>,
    /// The repository's rust-toolchain.toml channel or release, when it pins one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned: Option<String>,
    /// Where rustup took the toolchain from.
    pub source: ToolchainOrigin,
    /// The repository's `rust-version` (the package's, else the workspace's), if it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rust_version: Option<String>,
    /// Whether `rustc` meets `rust-version`. None: nothing to compare.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meets: Option<bool>,
    /// The components a check uses that aren't installed (`clippy`, `rustfmt`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    /// The folder's checks that run Cargo and will fail with this toolchain, by name.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub failing: Vec<String>,
}

/// Where rustup took a folder's toolchain from, without the path it names.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolchainOrigin {
    /// The machine's default (`rustup default`).
    Default,
    /// `rustup override set` on the folder or one above it.
    DirectoryOverride,
    /// `RUSTUP_TOOLCHAIN` where the agent started.
    Environment,
    /// The repository's `rust-toolchain.toml`.
    ToolchainFile,
    /// Something rustup said that isn't one of those.
    Other,
    /// Rust didn't answer, or a newer agent named a source this one doesn't know.
    #[default]
    #[serde(other)]
    Unknown,
}

impl ToolchainOrigin {
    pub fn describe(self) -> &'static str {
        match self {
            Self::Default => "its default toolchain",
            Self::DirectoryOverride => "a directory override",
            Self::Environment => "RUSTUP_TOOLCHAIN",
            Self::ToolchainFile => "the repository's rust-toolchain.toml",
            Self::Other | Self::Unknown => "rustup",
        }
    }
}

impl ShareToolchain {
    /// What is wrong, when a check will fail: "Rust 1.93.1, needs 1.94: its clippy and test
    /// checks will fail". None while its Cargo checks can pass.
    pub fn warning(&self) -> Option<String> {
        if self.failing.is_empty() {
            return None;
        }
        let mut problem = match &self.rustc {
            Some(version) => format!("Rust {version}"),
            None => "Rust doesn't answer there".to_owned(),
        };
        if self.meets == Some(false)
            && let Some(need) = &self.rust_version
        {
            problem.push_str(&format!(", needs {need}"));
        }
        if self.rustc.is_some() && !self.missing.is_empty() {
            let separator = if self.meets == Some(false) { ", " } else { " " };
            problem.push_str(&format!("{separator}without {}", and_list(&self.missing)));
        }
        let checks = if self.failing.len() == 1 {
            "check"
        } else {
            "checks"
        };
        Some(format!(
            "{problem}: its {} {checks} will fail",
            and_list(&self.failing)
        ))
    }

    /// Whether work in the folder should go elsewhere when it can: its Rust is older than
    /// `rust-version` or doesn't answer, or it fails one of `checks` (a step's `verify=`).
    pub fn holds_back(&self, checks: &[String]) -> bool {
        !self.failing.is_empty()
            && (self.meets == Some(false)
                || self.rustc.is_none()
                || checks.iter().any(|c| self.failing.contains(c)))
    }
}

/// A tool besides Rust's that a shared folder's checks need (Node, a package manager, Python,
/// Go, the .NET SDK, Java, make...), as the agent that shares it last found it there (see
/// [`crate::check_tools::share_tools`]): its version, what the repository asks for that it
/// doesn't meet, and the fix. Versions and fixes only, never paths. Older agents send none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShareTool {
    /// What it is called: `Node`, `pnpm`, `Python`, `.NET SDK`.
    pub tool: String,
    /// Its version there. None: it isn't installed or doesn't answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// What the repository asks for that the version doesn't meet: `engines.node >=20`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs: Option<String>,
    /// How its owner fixes it, when it is missing, too old or doesn't answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
    /// The folder's checks that need it and will fail, by name.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub failing: Vec<String>,
}

impl ShareTool {
    /// What is wrong, when a check will fail: "Node 18.17.0, needs engines.node >=20: its test
    /// check will fail". None while the checks that need it can pass.
    pub fn warning(&self) -> Option<String> {
        if self.failing.is_empty() {
            return None;
        }
        let problem = match (&self.version, &self.needs) {
            (None, _) => format!("{} isn't installed", self.tool),
            (Some(version), Some(needs)) => format!("{} {version}, needs {needs}", self.tool),
            (Some(version), None) => format!("{} {version}", self.tool),
        };
        let checks = if self.failing.len() == 1 {
            "check"
        } else {
            "checks"
        };
        Some(format!(
            "{problem}: its {} {checks} will fail",
            and_list(&self.failing)
        ))
    }

    /// [`ShareTool::warning`] with the fix: what the boss's Peers list shows.
    pub fn report(&self) -> Option<String> {
        let warning = self.warning()?;
        Some(match &self.fix {
            Some(fix) => format!("{warning}; fix: {fix}"),
            None => warning,
        })
    }

    /// Whether work in the folder should go elsewhere when it can: it fails one of `checks`
    /// (a step's `verify=`), or any of the folder's checks when the step names none.
    pub fn holds_back(&self, checks: &[String]) -> bool {
        !self.failing.is_empty()
            && (checks.is_empty() || checks.iter().any(|c| self.failing.contains(c)))
    }
}

/// A tool a model's shell needs (a row of [`crate::llm::policy::tools::TOOLS`]), as a worker
/// tells its boss it has it ([`Message::Load`], #4895). Never a path.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolReport {
    pub name: String,
    /// OK: it has a version that will do. Else MISS.
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Whether Proofkin brought it. Else it is the machine's.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub brought: bool,
    /// The disk space of a brought one, in bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Whether Proofkin is bringing it now, or, when it is OK, a newer version of its copy.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub bringing: bool,
    /// Why Proofkin couldn't bring it, or, when it is OK, a newer version of its copy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
    /// Why it is MISS. Older agents omit it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// The command or sentence that helps when it is missing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// It is MISS only because the check got no answer of it in the sandbox, though the machine
    /// has one that will do or has no sandbox at all: no work is refused for that.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unchecked: bool,
    /// The host has no sandbox, so its models get no shell and need none of the tools: whether
    /// the machine has this one says nothing then. Kept on the machine itself, not sent.
    #[serde(skip)]
    pub no_sandbox: bool,
    /// The check got no answer of it in the sandbox, whether or not the machine has one. Kept on
    /// the machine itself, not sent.
    #[serde(skip)]
    pub no_answer: bool,
    /// Which program it is, as a number that names neither it nor its folder, where a look beside
    /// the sandbox has to see another one in its place. Kept on the machine itself, not sent.
    #[serde(skip)]
    pub program: Option<u64>,
}

/// `a`, `a and b`, `a, b and c`.
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// A factory release a peer publishes, as its catalog lists it: what it is for, the most
/// access it asks for and how its evaluation went. Never knowledge, outputs or paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogItem {
    pub name: String,
    pub version: String,
    pub description: String,
    pub access: crate::llm::Access,
    pub eval_summary: EvalSummary,
}

/// How a published release's evaluation went, as its publisher's report says.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalSummary {
    /// The share of the runs of its own cases that passed.
    pub pass_rate: f64,
    /// Its own cases: how the built-in attacks went is `adversarial_passed`.
    pub cases: usize,
    pub adversarial_passed: bool,
}

// A pass rate is a share of runs, never NaN.
impl Eq for EvalSummary {}

/// A published release's files, by their paths in its folder (see
/// [`crate::factory::release`]), each in base64: its report without its runs' outputs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bundle {
    pub agent: String,
    pub version: String,
    pub files: std::collections::BTreeMap<String, String>,
}

/// Identifies the plan step that asked for a change in availability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlOrigin {
    pub run: String,
    pub step: String,
}

impl std::fmt::Display for ControlOrigin {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "asked by plan run {} step {}", self.run, self.step)
    }
}

/// What a delegated task is part of on the requester's side.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    /// The requester's evidence run (a plan run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// That run's plan ID on the requester's side (see [`crate::runs::RunRecord::plan`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<u64>,
    /// The plan step it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    /// Its number in the requester's task list (`#N` in its web UI).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<u64>,
    /// The round of the requester's lessons repair (#2848) it is: the worker keeps it past its
    /// requester's restart, as it keeps a plan step, without it being one. Older peers ignore
    /// it, and serve it as an ordinary task.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "readable"
    )]
    pub repair: Option<RepairOrigin>,
}

impl Origin {
    /// How the worker names it, e.g. "step fix of run 20261121-…" or "task #4".
    pub fn describe(&self) -> Option<String> {
        match (&self.step, &self.run, self.task, &self.repair) {
            (Some(step), Some(run), _, _) => Some(format!("step {step} of run {run}")),
            (Some(step), None, _, _) => Some(format!("step {step}")),
            (None, _, _, Some(repair)) => Some(format!(
                "lessons repair of pull request #{}, round {}",
                repair.pull, repair.round
            )),
            (None, _, Some(task), None) => Some(format!("task #{task}")),
            _ => None,
        }
    }
}

/// Which lessons repair round (#2848) a task is: the requester's lessons pull request and the
/// round it repairs it in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepairOrigin {
    /// The lessons pull request's number.
    pub pull: u64,
    /// The repair's round.
    pub round: u32,
}

/// Where a task comes in its worker's queue for a slot (#1839). The worker starts the higher
/// priority first, then by arrival; among one requester's tasks of a priority that have a place,
/// in the order of their places, in the turns they hold among the others' tasks: one
/// requester's order never puts its task ahead of another's. A priority above normal counts
/// against other requesters' tasks only for the worker owner's own requesters (#1325), unless
/// its owner lets every requester's count: another's task waits as normal among them, its
/// priority ordering only its requester's tasks. A task without a rank (from an older
/// requester, or not a plan's step) is normal, with no place.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rank {
    /// Its plan's priority, one up for a step that waited past its requester's limit. One this
    /// release doesn't know reads as normal.
    #[serde(
        default,
        skip_serializing_if = "crate::plan::Priority::is_normal",
        deserialize_with = "known_priority"
    )]
    pub priority: crate::plan::Priority,
    /// Its place in its requester's order: as its owner set it by hand, else when the step
    /// began to wait (Unix milliseconds of the requester's clock). Only the same requester's
    /// places compare.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<i64>,
}

impl Rank {
    pub fn is_unset(&self) -> bool {
        *self == Self::default()
    }
}

/// A priority as a peer sends it: one this release doesn't know, from a newer peer, is normal.
fn known_priority<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<crate::plan::Priority, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(value
        .as_str()
        .and_then(crate::plan::Priority::parse)
        .unwrap_or_default())
}

/// A value as a peer sends it: one this release can't read, from a newer peer, is none, and the
/// message it came in still reads.
fn readable<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(
    d: D,
) -> Result<Option<T>, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).ok())
}

/// One of the receiver's tasks waiting for a slot of the sender (see [`Message::Load`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedTask {
    pub task_id: u64,
    /// Its place in the sender's whole queue, the others' tasks counted: 1 starts next.
    pub place: u32,
    /// The sender ranks it as normal among other requesters' tasks, though its priority is
    /// higher: the receiver isn't its owner's own (#1325), so that priority orders only the
    /// receiver's tasks there (#1839). Older agents omit it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub as_normal: bool,
}

/// What a delegated task is doing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Waiting for one of the worker's task slots.
    Queued,
    /// The model is working.
    #[default]
    Running,
    /// The runtime is running the task's checks. A plan step's `timeout=` doesn't count this
    /// time (#2004): the boss stops its clock on this phase.
    Checking,
    /// The runtime is committing the work.
    Committing,
    /// A lead's agent is running its team plan for it.
    Team,
    /// The folder's agent opened the task's pull request and waits for it to be merged.
    PullRequest,
    /// The connection to the worker dropped; waiting for it to come back, or, back and still
    /// holding the task, for what it says of it (#2260).
    Reconnecting,
    /// The task has not been sent: its peer is paused.
    PeerPaused,
    /// A phase from a newer version.
    Other,
}

impl<'de> Deserialize<'de> for Phase {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match String::deserialize(d)?.as_str() {
            "queued" => Phase::Queued,
            "running" => Phase::Running,
            "checking" => Phase::Checking,
            "committing" => Phase::Committing,
            "team" => Phase::Team,
            "pull_request" => Phase::PullRequest,
            "reconnecting" => Phase::Reconnecting,
            "peer_paused" => Phase::PeerPaused,
            _ => Phase::Other,
        })
    }
}

/// Where a delegated task is now, as the runtime running it reports.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    #[serde(default)]
    pub phase: Phase,
    /// In words, for people, e.g. "waiting for a free slot (1 task ahead)".
    pub text: String,
    /// What its owner can do meanwhile, for a step that goes on without them (#4013): its card
    /// says so, and it doesn't count as waiting for its owner. Set by the boss. Boxed, as
    /// `merge_method`, to keep [`Message`] small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<Box<str>>,
    /// The model attempt it is on, and how many it may make.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<u32>,
    /// What the model did in this attempt, for workers that report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<Activity>,
    /// What an answer's tool calls are doing in this turn (Microsoft 365 reads, MCP tools),
    /// for responders that report it (#2757): counts and a category, nothing they asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<crate::tool_progress::ToolSummary>,
    /// A check result or the reason an attempt ended, without output or commands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retro: Option<crate::retro::Observation>,
    /// For a team step: the lead's team run, and where each of its steps is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<SubStep>,
    /// For a team step: the lead's model writes the team plan now, in one of the lead's task
    /// slots, not only waits for one. Older agents don't say.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub drafting: bool,
    /// The open pull request this step is following.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull: Option<crate::pulls::retry::PullRef>,
    /// The pull request step needs a person after an unsuccessful maintenance round.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retry: bool,
    /// What a live Retry would do, or why it can't run. A failed job can need a
    /// person even while the overall CI rollup still says pending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_state: Option<PullRetryState>,
    /// Identifies the actions on this card, so a delayed CI Retry can't start a review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_offer: Option<u64>,
    /// Last offer the worker answered, including one it couldn't act on; 0 before the first.
    /// A pull request step always sends it, except from workers older than #4022.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_answer: Option<u64>,
    /// Set locally by the boss so it can name the request even if the worker
    /// disconnects without confirming cancellation.
    #[serde(skip)]
    pub queued_request: Option<crate::pulls::RoundRequest>,
    /// Set locally by the boss for a step it took up again after it restarted: its peer came
    /// back without it, so starts it from the beginning, and its timeout does too (#4360).
    #[serde(skip)]
    pub starts_anew: bool,
    /// For a pull request step: the round its owner asked for that waits for its first slot
    /// (#3962). Every progress says so while it waits. Older agents don't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_round: Option<crate::pulls::RoundRequest>,
    /// The pull request step's CI didn't start on its head: its owner may ask it to start
    /// it again now (#1367).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub run_ci: bool,
    /// The pull request step waits for a person with open review threads its rounds act on:
    /// its owner may ask it to address them all now, the declined ones included (#1388).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub address_reviews: bool,
    /// The current reason a pull request step needs a person, apart from its progress history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<Box<PullNeeds>>,
    /// For a pull request step: what the boss says of it that holds now, which its text says
    /// too: a card that shows `needs` instead of the text shows these beside it. Set by the boss.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// For a pull request step: what its requester's owner should hear in the feed, as well
    /// as on its card (#1367). Sent once, never kept for a reconnect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    /// Open human threads whose latest comment is this worker's decline, when waiting.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declined_reviews: Vec<DeclinedReview>,
    /// For a pull request step waiting for a person: open review threads with comments from
    /// collaborators its rounds don't act on (#1213), for a person to act on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held_reviews: Vec<HeldReview>,
    /// For a pull request step waiting to merge: the base branch's merge rules its pull
    /// request doesn't meet yet (#2496), each with links to what it names, such as the
    /// unresolved conversations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merge_rules: Vec<MergeRule>,
    /// For a pull request step: how the boss merges its pull request under the base branch's
    /// rules (#2496), in words: "squash", "GitHub's merge queue", "semi-linear merge". Boxed,
    /// as `usual`, to keep [`Message`] small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_method: Option<Box<str>>,
    /// For a pull request step: the head the folder's agent found ready to merge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_pull_request: Option<ReadyPullRequest>,
    /// For a pull request step: its pull request's head commit, as the folder's agent last
    /// read it from GitHub, so a boss that relays its events follows a head a round or a base
    /// merge pushed before CI passes (#2803). Older agents don't say. Boxed, as
    /// `merge_method`, to keep [`Message`] small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<Box<str>>,
    /// For a pull request step: how CI stands on its head, as the folder's agent last read
    /// it from GitHub (#1399). None before its first look, and from agents that don't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci: Option<Ci>,
    /// What the step waits for outside the agent running it, while no model or check runs
    /// for it there. None while it works, and from agents that don't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<Waiting>,
    /// The step merges its base branch in or resolves the conflicts that brought (#1943): a
    /// step's work brought up to date with the repository, or a pull request step's round
    /// merging its base. Its `timeout=` doesn't count that time, up to as long as the timeout.
    /// Older agents don't say.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merging: bool,
    /// Why the model works without the checks tool (#2781), in a step or a pull request step's
    /// latest round: "checks tool not offered: the provider is Codex", or "checks tool
    /// unavailable: task-checks exited 2 at start: …". Tests that need loopback can't run in
    /// its sandboxed shell then. Older agents don't say. Boxed, as `merge_method`, to keep
    /// [`Message`] small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks_tool: Option<Box<str>>,
    /// A check of the merge before opening timed out and was left to CI. Unlike a
    /// maintenance round's report, this short warning stays on the step's card: each later
    /// progress of the step says it again, and the claims of the work it ships wait for CI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening_warning: Option<Box<str>>,
    /// For a pull request step: the repository skills its pull request would make too large to
    /// use once merged into its base as it is now, or that they couldn't be measured (#5014).
    /// Older agents don't say. Boxed, as `merge_method`, to keep [`Message`] small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_sizes: Option<Box<str>>,
    /// For a fan-in (`apply=a,b`): how many files the merge of the work it applies left
    /// conflicted for its model as it started, 0 for none (#3830). Older agents don't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflicts: Option<u32>,
    /// Why the step starts over instead of going on from the work of an earlier attempt that it
    /// was handed as a patch ([`crate::llm::LlmTask::taken_up`], #4837). Boxed, as
    /// `merge_method`, to keep [`Message`] small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_refused: Option<Box<str>>,
    /// The worker gave the task back as its requester asked with `task_withdraw` (#5226): it
    /// never started there, and doesn't.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub withdrawn: bool,
    /// For a pull request step: the report of the maintenance round that just ended, as
    /// posted on the pull request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_round: Option<String>,
    /// For a pull request step: the failed CI jobs GitHub just ran again instead of a round,
    /// and why (#3617). It is no maintenance round's report. Boxed, as `usual`, to keep
    /// [`Message`] small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerun: Option<Box<str>>,
    /// For a pull request step: what its pull request still needs approved, and by whom
    /// (#1126), as of its last poll.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvals: Option<Box<crate::pulls::approvals::Approvals>>,
    /// For a pull request step: what kind of maintenance round just ended, for the plan's
    /// retrospective. Sent with the round's progress only, never kept for a reconnect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_round: Option<crate::retro::PullRound>,
    /// A development fact for the boss's development lessons (#1550): a pull request step's
    /// CI-fix or review round that pushed a fix, or a check a later attempt of a step fixed.
    /// Sent with that progress only, never kept for a reconnect; the boss takes it off before
    /// the step's card shows the progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lesson_fact: Option<Box<crate::repo_lessons::Observed>>,
    /// For a ready pull request step: its place in the boss's merge queue for its
    /// repository, e.g. "2nd in the merge queue for acme/app, after #5". Set by the boss.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_queue: Option<String>,
    /// For a queued pull request whose base branch is being merged in: since when the queue
    /// waits for it (Unix milliseconds, the boss's clock). Set by the boss (#1164). Boxed, as
    /// `usual`, to keep [`Message`] small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_queue_since_ms: Option<Box<u64>>,
    /// For a ready pull request the boss holds while its repository's main is failing (#1879):
    /// the open `P0` issue that says so, which `merge_queue` names ("held: main is failing
    /// (#7)"). Its owner may release it with Merge anyway. Set by the boss. Boxed, as `usual`,
    /// to keep [`Message`] small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_failing: Option<Box<u64>>,
    /// For checks run on demand: the check's output since the last progress message,
    /// redacted. Sent once, never kept for a reconnect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// For a ready pull request step: the boss left its merge to its owner, who may ask it to
    /// try the merge again (#1132). Set by the boss.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merge_left: bool,
    /// For a ready pull request step whose merge is its owner's to make, never the boss's
    /// (`merge=owner`, or the profile's merge setting): it waits for them (#2620). Set by the
    /// boss.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merge_owner: bool,
    /// For a pull request step: who merges it, which setting decided and why (#4620), as the
    /// boss last read the settings. Set by the boss. Boxed, as `usual`, to keep [`Message`]
    /// small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_by: Option<Box<crate::owner_keeps::Decision>>,
    /// The boss is holding a ready merge for a plan sign-off, whether or not anyone was
    /// asked for it yet. Local to the boss: the peer still reports an ordinary merge wait.
    #[serde(skip)]
    pub merge_signoff: bool,
    /// For a ready pull request step whose merge the boss left to its owner because it changes
    /// `.proofkin/` (#3040): that change, which its owner may approve with Merge as owner, and
    /// whether they did. Set by the boss. Boxed, as `usual`, to keep [`Message`] small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_merge: Option<Box<OwnerMerge>>,
    /// When the boss received this text (Unix milliseconds, its clock): what the step does
    /// now has gone on since. Set by the boss (see [`crate::check_history::CheckHistory::time`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// How long the check the text says runs now usually takes its member. Set by the boss.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usual: Option<Box<UsualTime>>,
    /// For a pull request step: the peers reviewing its pull request for the boss, and how
    /// each review stands (#1127). Set by the boss.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peer_reviews: Vec<crate::pulls::peer_review::PeerReviewLine>,
    /// For a pull request step: the peers asked to approve its pull request for the boss,
    /// what each approves and how it stands (#1128). Set by the boss.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peer_approvals: Vec<crate::pulls::peer_approve::PeerApprovalLine>,
    /// For a step with a `timeout=`, once its task runs: how much of its timeout it has used
    /// (#1629). Only the time its task runs counts, not the time it waited at its member before
    /// it started, nor the time its member ran its checks after its model ([`Phase::Checking`],
    /// #2004), which its text says apart. Set by the boss. Boxed, as `usual`, to keep
    /// [`Message`] small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<Box<TimeoutUse>>,
    /// The activity log of the attempt it is on (#2783), or of the pull request step's latest
    /// round's: its newest lines (see [`crate::step_activity`]). Sent whole with each progress
    /// while it runs; the boss takes it off and keeps it beside the run's record. Older agents
    /// don't send it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<Box<crate::step_activity::RoundLog>>,
    /// Its last progress sent again only to carry its `log` (#2783): not a report of its own,
    /// whose text a requester that doesn't keep logs shows or counts once more.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub log_only: bool,
    /// For a pull request step: the rustc release its CI last reported (#3935), also when no
    /// CI fix was left to read it in a round. Older agents say it in `log` only. Boxed, as
    /// `usual`, to keep [`Message`] small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_rustc: Option<Box<str>>,
    /// For a pull request step: how the sign-in of its rounds' model provider last went at the
    /// folder's agent (#4476), once one failed there. Every progress says so while it stands.
    /// Older agents don't say. Boxed, as `usual`, to keep [`Message`] small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in: Option<Box<RoundSignIn>>,
    /// For a pull request step that waits: the checks of fixes it waits for (#4770), which the
    /// boss asks those peers for. Older agents don't say.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fix_checks: Vec<crate::pulls::peer_review::FixCheck>,
    /// For a pull request step: whether someone else's approval is all that is missing, whose,
    /// and what a message that asks for it says of the pull request (#4783), as of its last
    /// look. Each progress says so once the pull request is open; older agents don't (see
    /// [`Progress::approval_unreported`]). Boxed, as `usual`, to keep [`Message`] small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Box<crate::pulls::approval_need::ApprovalReport>>,
}

/// How a pull request step's round found its model provider's sign-in (see
/// [`Progress::sign_in`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoundSignIn {
    pub provider: Provider,
    /// It failed: the round waits, having cost nothing, for its requester to run it on another
    /// peer. False once a later model run of the provider's answered there.
    pub failed: bool,
    /// When (Unix seconds, the folder's agent's clock).
    pub at: u64,
    /// How many files the round changed and hadn't committed, which it keeps to hand on. None
    /// when it keeps none, or can't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<usize>,
    /// What it keeps is too large to hand on: the round stays there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub too_large: bool,
    /// What it changed couldn't be read to hand on: the round stays there with the worktree
    /// that holds it, until that can be read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unread: bool,
}

/// The `.proofkin/` change of a ready pull request whose merge the boss left to its owner
/// (see [`Progress::owner_merge`]): the files, what changed in them and that change's hash.
/// Its owner approves this hash, never a head: the approval holds while what the pull request
/// changes in `.proofkin/` stays the same, as when main is merged in, and goes once it changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerMerge {
    /// The ready head the boss read it at.
    pub head: String,
    /// The target branch and commit the boss read the change against (#3366).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_commit: String,
    /// The paths in `.proofkin/` it changes, a renamed file's old path too.
    pub files: Vec<String>,
    /// What changed in them, as the repository's host gives it, cut to a size a card shows.
    pub diff: String,
    /// The SHA-256 of the whole change in `.proofkin/`, in hex.
    pub diff_hash: String,
    /// Its owner approved this change: the boss merges it in its turn.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approved: bool,
    /// The boss dropped an earlier approval after the base branch or commit changed (#3366).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approval_dropped_on_base_change: bool,
    /// Who approved it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

/// How much of its `timeout=` a step has used (see [`Progress::timeout`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeoutUse {
    /// The awake time that counted toward its timeout, and its timeout, in seconds.
    pub ran_secs: u64,
    pub timeout_secs: u64,
    /// What its card says: "ran 16 min of its 1 h", with the time its checks ran apart: "ran
    /// 52 min of its 1 h; checks 14 min, counted apart".
    pub text: String,
    /// It has merged its base branch in as long as its timeout, the most its timeout leaves
    /// out (#1943): the time it merges counts from now on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merging_counts: bool,
}

/// How long a check usually takes a member: the median of its last passing runs there (see
/// [`crate::check_history::CheckHistory::check_typical`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsualTime {
    pub check: String,
    /// The member, by the boss's name for it.
    pub peer: String,
    pub millis: u64,
    /// The check runs again on the starting commit, to see whether it fails without the
    /// change: the whole check again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub again: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullNeeds {
    pub cause: String,
    pub threads: Vec<NeededThread>,
    pub actions: Vec<PullAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unclear: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NeededThread {
    pub id: String,
    pub path: String,
    pub line: Option<u64>,
    pub url: Option<String>,
    pub why: String,
    /// Its latest comment, whoever wrote it: Mark handled resolves the thread only while the
    /// boss still reads this one last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// The login of the account that opened it (#4455). None from an older peer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_by_kind: Option<ThreadOpener>,
}

/// What kind of account opened a review thread (#4455).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadOpener {
    /// A code scanner, such as github-advanced-security.
    Scanner,
    /// Another bot, GitHub's Copilot code review included.
    Bot,
    /// Anyone else, or a kind from a newer peer.
    #[serde(other)]
    Person,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum PullAction {
    MarkHandled {
        what: String,
    },
    AddressComments {
        what: String,
    },
    GrantFile {
        file: String,
        what: String,
    },
    /// Another round for what the step waits for besides its review threads.
    Retry {
        what: String,
    },
    Move {
        what: String,
    },
    Cancel {
        what: String,
    },
    /// An action from a newer peer, which the card leaves out.
    #[serde(other)]
    Other,
}

impl PullNeeds {
    pub(crate) fn person(cause: &str) -> Box<Self> {
        Box::new(Self {
            cause: crate::runs::one_line(cause),
            threads: Vec::new(),
            actions: vec![
                PullAction::Move {
                    what: "Move this step to another member to follow the same pull request."
                        .into(),
                },
                PullAction::Cancel {
                    what: "Stop the plan and leave the pull request open.".into(),
                },
            ],
            unclear: None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclinedReview {
    pub thread_id: String,
    pub comment_id: String,
    /// The worker's policy record for this reply, not an inference from the discussion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<crate::llm::policy::WriteRefusal>,
}

/// An open review thread a pull request step's rounds don't act on: some of its comments
/// are from collaborators other than the pull request's requester, its reviewers and the
/// people the folder's owner names (see [`Progress::held_reviews`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldReview {
    /// Where it is: a file, and its line if it has one.
    pub location: String,
    /// The GitHub accounts of its comments the rounds don't act on.
    pub authors: Vec<String>,
}

/// A merge rule of a pull request's base branch that the pull request doesn't meet yet (see
/// [`Progress::merge_rules`]): "3 unresolved conversations", "required check `test` hasn't
/// started".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeRule {
    pub text: String,
    /// Links to what it names, such as each unresolved conversation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<RuleLink>,
}

/// A link of a [`MergeRule`]: where it goes, and what it shows ("README.md:1").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleLink {
    pub url: String,
    pub label: String,
}

/// What a step waits for outside the agent running it (see [`Progress::waiting`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Waiting {
    /// GitHub: its checks, a review it was asked for, or what it reports.
    Github,
    /// The merge, by the boss or by a person.
    Merge,
    /// A person: a check or conflict that needs one, or open review threads.
    Person,
    /// A sign-off: the folder's owner approving the pull request.
    Signoff,
    /// A later try, after the machine or GitHub's connection stopped the last one.
    Retry,
    /// A peer finishing its work before an availability step changes it (offline when idle).
    Peer,
    /// A free folder: the step's folder runs as many tasks as it may (#1286).
    Folder,
    /// The member holding the branch a pull request step opens, which is offline or upgrades:
    /// the step goes on by itself once it is back (#4013).
    Holder,
    /// The peer a step is pinned to, which drains to upgrade: the step goes on by itself once
    /// it has (#4163).
    Upgrade,
    /// Something else: a check's member other than the one that did the work it checks, when
    /// the only others are on the boss's machine, where work is kept off (#1671); or a wait
    /// from a newer version.
    Other,
}

impl<'de> Deserialize<'de> for Waiting {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match String::deserialize(d)?.as_str() {
            "github" => Waiting::Github,
            "merge" => Waiting::Merge,
            "person" => Waiting::Person,
            "signoff" => Waiting::Signoff,
            "retry" => Waiting::Retry,
            "peer" => Waiting::Peer,
            "folder" => Waiting::Folder,
            "holder" => Waiting::Holder,
            "upgrade" => Waiting::Upgrade,
            _ => Waiting::Other,
        })
    }
}

/// Maintenance state the boss can't infer from the CI rollup alone (#4022).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullRetryState {
    Fix,
    Used,
    Running,
    Automatic,
    /// A review round or conflict update tries again by itself at a set time.
    Scheduled,
    Disabled,
    Paused,
    Conflict,
    Cancelled,
    RecheckStatus,
    #[serde(other)]
    Other,
}

/// How CI stands on a pull request's head (see [`Progress::ci`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Ci {
    /// GitHub reports no CI check on it yet.
    NotStarted,
    /// A check hasn't finished, and none failed.
    Pending,
    /// Every check passed.
    Passing,
    /// A check failed.
    Failing,
    /// A state from a newer version.
    Other,
}

impl<'de> Deserialize<'de> for Ci {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match String::deserialize(d)?.as_str() {
            "not_started" => Ci::NotStarted,
            "pending" => Ci::Pending,
            "passing" => Ci::Passing,
            "failing" => Ci::Failing,
            _ => Ci::Other,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadyPullRequest {
    pub url: String,
    pub number: u64,
    pub head: String,
    /// Older agents didn't report the target; the boss must read it before clearing a merge.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_commit: String,
    /// In a repository without a CI workflow whose folder lets the boss merge without CI
    /// (#1153): the record the worker signed of the folder's pull request checks it ran on
    /// `head` merged with its base, which passed. The boss merges on it instead of CI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub without_ci: Option<Box<Evidence>>,
}

impl Progress {
    pub fn new(phase: Phase, text: impl Into<String>) -> Self {
        Self {
            phase,
            text: text.into(),
            ..Self::default()
        }
    }

    /// That the task never started here, and was given back to its requester (#5226).
    pub(crate) fn given_back() -> Self {
        Self {
            withdrawn: true,
            ..Self::new(Phase::Queued, "given back before it started")
        }
    }

    /// Whether this is an open pull request step's at an agent too old to say that only
    /// someone else's approval is missing (#4783): nothing is known of it then.
    pub fn approval_unreported(&self) -> bool {
        self.pull.is_some() && self.approval.is_none()
    }

    /// The failed sign-in that a pull request step's round waits at its peer for (#4476). None
    /// for anything else, a round that runs again included.
    pub(crate) fn waits_for_sign_in(&self) -> Option<&RoundSignIn> {
        self.sign_in
            .as_deref()
            .filter(|sign_in| sign_in.failed && self.waiting == Some(Waiting::Retry))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activity {
    pub tool_calls: u64,
    pub edits: u64,
    /// Unique paths relative to the workspace.
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<ActivityCheck>,
    /// Seconds since the worker saw the last event, not a time on the worker's clock.
    pub idle_secs: u64,
    /// How long the attempt's model was silent as its limit counts it (#4360): from the last
    /// event or, with a tool call in flight, from a while past the call's own timeout. None
    /// while no silence counts, and from an older worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub silent_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// How long the worker's machine was asleep since the attempt's first start, in whole
    /// seconds (#4360): the sum of its sleeps, kept when the attempt starts over after one, and
    /// left out of the step's timeout. None when it didn't sleep, and from an older worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slept_secs: Option<u64>,
    /// Which count `slept_secs` is the total of, sent with it (#4360): the same one as long as
    /// that total goes on, whatever the step does then, and another one for each count from
    /// zero, also in a round tried again under the same name and attempt number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sleep_count: Option<u32>,
}

impl Activity {
    /// The CLI's live activity line: no model message.
    pub fn describe(&self) -> String {
        fn count(value: u64, word: &str) -> String {
            format!("{value} {word}{}", if value == 1 { "" } else { "s" })
        }
        let mut text = if self.edits == 0 {
            count(self.tool_calls, "tool call")
        } else {
            format!(
                "{} changed ({})",
                count(self.files.len() as u64, "file"),
                count(self.edits, "edit")
            )
        };
        if !self.checks.is_empty() {
            let checks = self
                .checks
                .iter()
                .map(|check| {
                    let mark = match check.status {
                        ActivityCheckStatus::Running => "…",
                        ActivityCheckStatus::Passed => "✓",
                        ActivityCheckStatus::Failed => "✗",
                        ActivityCheckStatus::NoResult => "?",
                    };
                    format!("{} {mark}", check.name)
                })
                .collect::<Vec<_>>()
                .join(", ");
            text += &format!(" · checks: {checks}");
        }
        text += &match self.idle_secs {
            0..60 => format!(" · active {} s ago", self.idle_secs),
            60..600 => format!(" · active {} min ago", self.idle_secs / 60),
            _ => format!(" · no activity for {} min", self.idle_secs / 60),
        };
        text
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityCheck {
    pub name: String,
    pub status: ActivityCheckStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityCheckStatus {
    Running,
    Passed,
    Failed,
    #[serde(other)]
    NoResult,
}

/// A step of a lead's team run, as the lead reports it upward.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubStep {
    pub id: String,
    /// Who runs it: the peer, or `#squad` until a member is picked.
    pub target: String,
    /// waiting, running, done, failed or skipped.
    pub status: String,
    /// Its status in the closed set (#2620, [`crate::status::Status::key`]): one that ended
    /// because its peer went away says lost_contact, and one its timeout stopped timed_out,
    /// where `status`, for older peers, says failed. None from an older lead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// What it is doing now, or why it failed or was skipped.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
    /// Its result is signed by the peer that did it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub signed: bool,
    /// A team step's own team run, a level further down.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<SubStep>,
}

pub async fn write_message<W: AsyncWrite + Unpin>(writer: &mut W, msg: &Message) -> Result<()> {
    let mut line = serde_json::to_vec(msg)?;
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #4455: a thread saved before cards said who opened it still loads and is sent as it was,
    /// and a kind from a newer peer reads as a person's.
    #[test]
    fn a_thread_that_needs_you_loads_without_who_opened_it_and_with_a_newer_kind() {
        let older = r#"{"id":"T","path":"a.rs","why":"Open."}"#;
        let thread: NeededThread = serde_json::from_str(older).unwrap();
        assert_eq!((&thread.opened_by, thread.opened_by_kind), (&None, None));
        let sent = serde_json::to_value(&thread).unwrap();
        assert!(sent.get("opened_by").is_none() && sent.get("opened_by_kind").is_none());

        for (kind, expected) in [
            ("scanner", ThreadOpener::Scanner),
            ("bot", ThreadOpener::Bot),
            ("person", ThreadOpener::Person),
            ("a newer kind", ThreadOpener::Person),
        ] {
            let mut sent = sent.clone();
            sent["opened_by_kind"] = kind.into();
            let thread: NeededThread = serde_json::from_value(sent).unwrap();
            assert_eq!(thread.opened_by_kind, Some(expected), "{kind}");
        }
    }

    /// #4360: the silence goes beside `idle_secs`, is left out while none counts, and is none
    /// from a worker on an earlier release.
    #[test]
    fn an_activitys_silence_is_sent_only_while_it_counts_and_older_workers_leave_it_out() {
        let older = r#"{"tool_calls":2,"edits":0,"files":[],"idle_secs":7}"#;
        let mut activity: Activity = serde_json::from_str(older).unwrap();
        assert_eq!((activity.idle_secs, activity.silent_secs), (7, None));
        assert_eq!(serde_json::to_string(&activity).unwrap(), older);
        activity.silent_secs = Some(3);
        let sent = serde_json::to_value(&activity).unwrap();
        assert_eq!(
            (&sent["idle_secs"], &sent["silent_secs"]),
            (&7.into(), &3.into())
        );
        assert_eq!(serde_json::from_value::<Activity>(sent).unwrap(), activity);
    }

    /// #4360: the time asleep goes as whole seconds, is left out when the machine didn't sleep,
    /// and is none from a worker on an earlier release.
    #[test]
    fn an_activitys_time_asleep_is_whole_seconds_and_left_out_without_a_sleep() {
        let older = r#"{"tool_calls":2,"edits":0,"files":[],"idle_secs":7}"#;
        let mut activity: Activity = serde_json::from_str(older).unwrap();
        assert_eq!(activity.slept_secs, None);
        assert_eq!(serde_json::to_string(&activity).unwrap(), older);
        activity.slept_secs = Some(28_800);
        let sent = serde_json::to_value(&activity).unwrap();
        assert_eq!(sent["slept_secs"], 28_800);
        assert_eq!(serde_json::from_value::<Activity>(sent).unwrap(), activity);
    }

    /// Issue #1107: without a range, a boss may only lower the load from the owner's values
    /// (fewer tasks, a shorter queue, a lower ceiling, higher floors); the owner's ranges let
    /// it go further, as far as they say. A refusal names each range passed.
    #[test]
    fn a_bosss_limits_are_bounded_by_the_owners_ranges_or_else_may_only_lower_the_load() {
        let owner = ResourceLimits {
            tasks: Some(3),
            cpu_ceiling: Some(80),
            ..ResourceLimits::default()
        };
        let only_lower = Bounds::new(&owner, &LimitRanges::default(), None, None);
        assert_eq!(
            only_lower,
            Bounds {
                tasks_max: 3,
                queue_max: 10,
                machine_tasks_max: None,
                cpu_ceiling_max: 80,
                memory_floor_min: 2 << 30,
                disk_floor_min: 10 << 30,
            }
        );
        let lower = ResourceLimits {
            tasks: Some(1),
            queue: Some(0),
            cpu_ceiling: Some(50),
            memory_floor: Some(8 << 30),
            disk_floor: Some(10 << 30),
            machine_tasks: Some(9),
        };
        only_lower.check(&lower).unwrap();
        let more = ResourceLimits {
            tasks: Some(4),
            cpu_ceiling: Some(81),
            memory_floor: Some(1 << 30),
            ..ResourceLimits::default()
        };
        assert_eq!(
            only_lower.check(&more).unwrap_err().to_string(),
            "tasks: 4 is over this agent's maximum of 3; processor ceiling: 81% is over this agent's maximum of 80%; memory floor: 1 GiB is under this agent's minimum of 2 GiB"
        );
        assert_eq!(
            LimitRanges::default().summary(),
            "a controlling boss may only lower the load"
        );

        let ranges = LimitRanges {
            tasks_max: Some(4),
            queue_max: Some(30),
            machine_tasks_max: Some(6),
            cpu_ceiling_max: Some(95),
            memory_floor_min: Some(1 << 30),
            disk_floor_min: Some(5 << 30),
        };
        let bounded = Bounds::new(&owner, &ranges, None, None);
        bounded.check(&more).unwrap();
        let past = ResourceLimits {
            tasks: Some(6),
            machine_tasks: Some(7),
            ..ResourceLimits::default()
        };
        assert_eq!(
            bounded.check(&past).unwrap_err().to_string(),
            "tasks: 6 is over this agent's maximum of 4; machine tasks: 7 is over this agent's maximum of 6"
        );
        assert_eq!(
            bounded.describe(&ResourceLimits {
                tasks: Some(3),
                ..ResourceLimits::default()
            }),
            ["tasks at once: 3 (within your range 1 to 4)"]
        );
        assert_eq!(
            ranges.summary(),
            "a controlling boss may set tasks at once up to 4, queue up to 30, tasks on this machine up to 6, processor ceiling up to 95%, memory floor down to 1 GiB, disk floor down to 5 GiB"
        );
        let none = ResourceLimits {
            tasks: Some(0),
            ..ResourceLimits::default()
        };
        assert!(none.validate().is_err());
    }

    #[test]
    fn uses_tagged_json() {
        let msg = Message::Chat {
            from: "a".into(),
            text: "hi".into(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert_eq!(json, r#"{"type":"chat","from":"a","text":"hi"}"#);
        assert_eq!(serde_json::from_str::<Message>(&json).unwrap(), msg);
    }

    #[test]
    fn task_request_round_trips() {
        let msg = Message::TaskRequest {
            task_id: 7,
            task: Box::new(LlmTask::new(Provider::Codex, "fix it")),
            origin: None,
            rank: Rank::default(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert_eq!(
            json,
            r#"{"type":"task_request","task_id":7,"task":{"provider":"codex","prompt":"fix it"}}"#
        );
        assert_eq!(serde_json::from_str::<Message>(&json).unwrap(), msg);
    }

    /// #1401: a task request carries its images in base64, a full message's (5 images of 5 MB)
    /// whole, through the framing peers read; content that isn't base64 isn't read as an image.
    #[tokio::test]
    async fn a_task_request_carries_a_full_messages_images_to_the_peer_that_runs_it() {
        use crate::images::{MAX_IMAGE_BYTES, MAX_IMAGES, NewImage};
        use tokio::io::AsyncBufReadExt;

        let mut task = LlmTask::new(Provider::Claude, "look");
        task.images = (0..MAX_IMAGES)
            .map(|n| {
                let mut data = crate::images::tests::png(MAX_IMAGE_BYTES);
                data[100] = n as u8;
                NewImage::new(format!("shot-{n}.png"), data)
            })
            .collect();
        let msg = Message::TaskRequest {
            task_id: 9,
            task: Box::new(task.clone()),
            origin: None,
            rank: Rank::default(),
        };
        let (mut writer, reader) = tokio::io::duplex(1 << 16);
        let sent = tokio::spawn(async move { write_message(&mut writer, &msg).await });
        let line = tokio::io::BufReader::new(reader)
            .lines()
            .next_line()
            .await
            .unwrap()
            .unwrap();
        sent.await.unwrap().unwrap();
        assert!(line.len() > MAX_IMAGES * MAX_IMAGE_BYTES * 4 / 3);
        let start = format!(
            r#""images":[{{"name":"shot-0.png","data":"{}"#,
            data_encoding::BASE64.encode(&task.images[0].data[..30])
        );
        assert!(line.contains(&start));
        let Message::TaskRequest { task: got, .. } = serde_json::from_str(&line).unwrap() else {
            panic!("a task request");
        };
        assert_eq!(got.images, task.images);

        let bad = r#"{"type":"task_request","task_id":1,"task":{"provider":"claude","prompt":"x","images":[{"name":"a.png","data":"not base64!"}]}}"#;
        assert!(serde_json::from_str::<Message>(bad).is_err());
    }

    /// The note of an installed upgrade is new: older peers read a report with one, and a
    /// report without one, as older peers send it, still reads.
    #[test]
    fn an_upgrade_note_keeps_older_peers_working() {
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "state", rename_all = "snake_case")]
        enum OlderUpgradeStatus {
            Installed,
        }

        let status = UpgradeStatus::Installed {
            note: Some("used the GitHub CLI's sign-in".into()),
        };
        let noted = Message::UpgradeStatus {
            request_id: 4,
            status: status.clone(),
        };
        let json = serde_json::to_string(&noted).unwrap();
        assert_eq!(
            json,
            r#"{"type":"upgrade_status","request_id":4,"status":{"state":"installed","note":"used the GitHub CLI's sign-in"}}"#
        );
        assert_eq!(serde_json::from_str::<Message>(&json).unwrap(), noted);
        let older: OlderUpgradeStatus =
            serde_json::from_value(serde_json::to_value(&status).unwrap()).unwrap();
        assert_eq!(older, OlderUpgradeStatus::Installed);

        let plain = UpgradeStatus::Installed { note: None };
        let json = serde_json::to_string(&plain).unwrap();
        assert_eq!(json, r#"{"state":"installed"}"#);
        assert_eq!(serde_json::from_str::<UpgradeStatus>(&json).unwrap(), plain);
    }

    /// A waiting report saying which request a newer one replaced, or that the peer upgrades
    /// now, is new (#1163): older bosses read it as waiting, and theirs still reads.
    #[test]
    fn a_replaced_or_immediate_upgrade_keeps_older_bosses_working() {
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "state", rename_all = "snake_case")]
        enum OlderUpgradeStatus {
            Waiting,
        }

        let status = UpgradeStatus::Waiting {
            instead_of: Some("0.52.0".into()),
            now: true,
        };
        let json = serde_json::to_string(&status).unwrap();
        assert_eq!(
            json,
            r#"{"state":"waiting","instead_of":"0.52.0","now":true}"#
        );
        let older: OlderUpgradeStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(older, OlderUpgradeStatus::Waiting);
        assert_eq!(
            serde_json::from_str::<UpgradeStatus>(r#"{"state":"waiting"}"#).unwrap(),
            UpgradeStatus::Waiting {
                instead_of: None,
                now: false,
            }
        );
        let now = Message::UpgradeNow {
            request_id: 5,
            version: "0.53.0".into(),
        };
        let json = serde_json::to_string(&now).unwrap();
        assert_eq!(
            json,
            r#"{"type":"upgrade_now","request_id":5,"version":"0.53.0"}"#
        );
        assert_eq!(serde_json::from_str::<Message>(&json).unwrap(), now);
    }

    /// The machine report's resources are new: older agents read a report with them, a report
    /// without them still reads, and the boss says an agent reported none.
    #[test]
    fn machine_resources_keep_older_agents_working() {
        #[derive(Debug, PartialEq, Deserialize)]
        struct OlderMachineInfo {
            id: String,
            tasks_running: u32,
            checks_running: u32,
            checks_waiting: u32,
        }

        let gib = 1u64 << 30;
        let machine = MachineInfo {
            id: "m1".into(),
            tasks_running: 1,
            checks_running: 0,
            checks_waiting: 2,
            resources: Some(MachineResources {
                processors: Some(8),
                cpu_percent: Some(35),
                memory_total: Some(16 * gib),
                memory_available: Some(6 * gib),
                home_disk: Some(DiskSpace {
                    free: 400 * gib,
                    total: 500 * gib,
                }),
                worktree_disks: vec![DiskSpace {
                    free: 30 * gib,
                    total: 100 * gib,
                }],
                worktrees_size: Some(7 * gib),
                session_logs_size: None,
            }),
            task_budget: Some(3),
            check_slots: Some(2),
            limits: ResourceLimits {
                disk_floor: Some(20 * gib),
                ..ResourceLimits::default()
            },
            owner: None,
            host: None,
            guests: Vec::new(),
            moved: None,
            joined_from: None,
            budgets: Default::default(),
        };
        let json = serde_json::to_value(&machine).unwrap();
        assert_eq!(
            serde_json::from_value::<MachineInfo>(json.clone()).unwrap(),
            machine
        );
        let older: OlderMachineInfo = serde_json::from_value(json).unwrap();
        assert_eq!(older.id, "m1");
        assert_eq!(
            (
                older.tasks_running,
                older.checks_running,
                older.checks_waiting
            ),
            (1, 0, 2)
        );
        assert_eq!(
            machine.resources_summary(),
            "8 processors, 35% busy over the last minute; memory: 6 GiB of 16 GiB available; \
             disk: 400 GiB of 500 GiB free, 30 GiB of 100 GiB free; worktrees: 7 GiB"
        );

        let old: MachineInfo = serde_json::from_value(serde_json::json!({
            "id": "m1", "tasks_running": 1, "checks_running": 0, "checks_waiting": 2
        }))
        .unwrap();
        assert_eq!(old.resources, None);
        assert_eq!(old.resources_summary(), "resources not reported");
        let partial: MachineResources =
            serde_json::from_value(serde_json::json!({ "processors": 4 })).unwrap();
        assert_eq!(partial.summary(), "4 processors");
    }

    /// A share's toolchain rides in its share info: older peers, which don't know it, still
    /// read the share, a newer agent's unknown source reads as unknown, and share info from
    /// an older agent has none. Its warning says what fails and why.
    #[test]
    fn a_shares_toolchain_keeps_older_peers_working_and_says_what_will_fail() {
        use crate::shares::ShareInfo;
        #[derive(Debug, Deserialize)]
        struct OlderShareInfo {
            name: String,
            access: crate::llm::Access,
            checks: Vec<String>,
        }

        let toolchain = ShareToolchain {
            rustc: Some("1.93.1".into()),
            pinned: None,
            source: ToolchainOrigin::DirectoryOverride,
            rust_version: Some("1.94".into()),
            meets: Some(false),
            missing: vec!["clippy".into(), "rustfmt".into()],
            failing: vec!["clippy".into(), "fmt".into(), "test".into()],
        };
        let share = ShareInfo {
            name: "app".into(),
            access: crate::llm::Access::Full,
            checks: vec!["clippy".into(), "fmt".into(), "test".into()],
            toolchain: Some(toolchain.clone()),
            ..ShareInfo::default()
        };
        let json = serde_json::to_value(&share).unwrap();
        assert_eq!(json["toolchain"]["source"], "directory_override");
        assert_eq!(
            serde_json::from_value::<ShareInfo>(json.clone()).unwrap(),
            share
        );
        let older: OlderShareInfo = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(
            (older.name.as_str(), older.access, older.checks.len()),
            ("app", crate::llm::Access::Full, 3)
        );
        let mut newer = json;
        newer["toolchain"]["source"] = "a_newer_source".into();
        let newer: ShareInfo = serde_json::from_value(newer).unwrap();
        assert_eq!(newer.toolchain.unwrap().source, ToolchainOrigin::Unknown);
        let old: ShareInfo =
            serde_json::from_value(serde_json::json!({ "name": "app", "access": "full" })).unwrap();
        assert_eq!(old.toolchain, None);

        assert_eq!(
            toolchain.warning().as_deref(),
            Some(
                "Rust 1.93.1, needs 1.94, without clippy and rustfmt: its clippy, fmt and test \
                 checks will fail"
            )
        );
        let silent = ShareToolchain {
            rustc: None,
            failing: vec!["test".into()],
            ..ShareToolchain::default()
        };
        assert_eq!(
            silent.warning().as_deref(),
            Some("Rust doesn't answer there: its test check will fail")
        );
        assert!(silent.holds_back(&[]));
        let fine = ShareToolchain {
            rustc: Some("1.95.0".into()),
            meets: Some(true),
            ..ShareToolchain::default()
        };
        assert_eq!(fine.warning(), None);
        assert!(!fine.holds_back(&["test".into()]));
    }

    /// A share's tools ride in its share info: share info without them (from an older agent)
    /// still reads, and older peers read a share that has them. Each one's warning says what
    /// is missing or too old and which checks will fail, its report adds the fix, it holds
    /// work back only from steps that run those checks (or name none), and the boss's Peers
    /// list shows each report after the folder's Rust warning.
    #[test]
    fn a_shares_tools_keep_older_peers_working_and_say_what_will_fail() {
        use crate::shares::ShareInfo;
        #[derive(Debug, Deserialize)]
        struct OlderShareInfo {
            name: String,
            checks: Vec<String>,
        }

        let node = ShareTool {
            tool: "Node".into(),
            version: Some("18.17.0".into()),
            needs: Some("engines.node >=20".into()),
            fix: Some("install Node 20.0.0 or later (nvm install 20.0.0)".into()),
            failing: vec!["lint".into(), "test".into()],
        };
        let pnpm = ShareTool {
            tool: "pnpm".into(),
            fix: Some("corepack enable pnpm".into()),
            failing: vec!["test".into()],
            ..ShareTool::default()
        };
        let go = ShareTool {
            tool: "Go".into(),
            version: Some("1.22.1".into()),
            ..ShareTool::default()
        };
        let share = ShareInfo {
            name: "web".into(),
            access: crate::llm::Access::Full,
            checks: vec!["build".into(), "lint".into(), "test".into()],
            tools: vec![node.clone(), pnpm.clone(), go.clone()],
            ..ShareInfo::default()
        };
        let json = serde_json::to_value(&share).unwrap();
        assert_eq!(
            json["tools"][1],
            serde_json::json!({
                "tool": "pnpm", "fix": "corepack enable pnpm", "failing": ["test"],
            })
        );
        assert_eq!(
            serde_json::from_value::<ShareInfo>(json.clone()).unwrap(),
            share
        );
        let older: OlderShareInfo = serde_json::from_value(json).unwrap();
        assert_eq!((older.name.as_str(), older.checks.len()), ("web", 3));
        let old: ShareInfo =
            serde_json::from_value(serde_json::json!({ "name": "web", "access": "full" })).unwrap();
        assert!(old.tools.is_empty());

        assert_eq!(
            node.warning().as_deref(),
            Some("Node 18.17.0, needs engines.node >=20: its lint and test checks will fail")
        );
        assert_eq!(
            pnpm.report().as_deref(),
            Some("pnpm isn't installed: its test check will fail; fix: corepack enable pnpm")
        );
        assert_eq!((go.warning(), go.report()), (None, None));
        assert!(pnpm.holds_back(&["test".into()]) && pnpm.holds_back(&[]));
        assert!(!pnpm.holds_back(&["build".into()]));
        assert!(!go.holds_back(&[]));

        // The boss's Peers list warns about the folder's Rust first, then each tool that will
        // fail its checks, with the fix.
        let share = ShareInfo {
            toolchain: Some(ShareToolchain {
                rustc: Some("1.93.1".into()),
                rust_version: Some("1.94".into()),
                meets: Some(false),
                failing: vec!["build".into()],
                ..ShareToolchain::default()
            }),
            ..share
        };
        assert_eq!(
            share.tool_warnings(),
            [
                "Rust 1.93.1, needs 1.94: its build check will fail",
                "Node 18.17.0, needs engines.node >=20: its lint and test checks will fail; fix: \
                 install Node 20.0.0 or later (nvm install 20.0.0)",
                "pnpm isn't installed: its test check will fail; fix: corepack enable pnpm",
            ]
        );
    }

    /// The boss reads from a machine report whether its agent holds tasks back (memory or a
    /// volume under the agent's floor, its own or the default) and how much room the machine
    /// has left: its scarcest resource, as a share of the whole.
    #[test]
    fn a_machine_report_says_when_it_is_under_a_floor_and_its_headroom() {
        let gib = 1u64 << 30;
        let mut machine = MachineInfo {
            id: "m1".into(),
            tasks_running: 0,
            checks_running: 0,
            checks_waiting: 0,
            resources: Some(MachineResources {
                processors: Some(8),
                cpu_percent: Some(35),
                memory_total: Some(16 * gib),
                memory_available: Some(6 * gib),
                home_disk: Some(DiskSpace {
                    free: 400 * gib,
                    total: 500 * gib,
                }),
                worktree_disks: vec![DiskSpace {
                    free: 30 * gib,
                    total: 100 * gib,
                }],
                worktrees_size: None,
                session_logs_size: None,
            }),
            task_budget: None,
            check_slots: None,
            limits: ResourceLimits::default(),
            owner: None,
            host: None,
            guests: Vec::new(),
            moved: None,
            joined_from: None,
            budgets: Default::default(),
        };
        assert_eq!(machine.under_floor(), None);
        // The worktrees' volume, 30% free, is scarcer than memory (37.5%) or processors (65%).
        assert_eq!(machine.headroom(), Some(300));

        machine.limits.disk_floor = Some(40 * gib);
        assert_eq!(
            machine.under_floor().as_deref(),
            Some("30 GiB free disk, under its 40 GiB floor")
        );
        machine.limits = ResourceLimits::default();
        let resources = machine.resources.as_mut().unwrap();
        resources.worktree_disks[0].free = 6 * gib;
        assert_eq!(
            machine.under_floor().as_deref(),
            Some("6 GiB free disk, under its 10 GiB floor")
        );
        let resources = machine.resources.as_mut().unwrap();
        resources.memory_available = Some(3 * gib / 2);
        assert_eq!(
            machine.under_floor().as_deref(),
            Some("1.5 GiB available memory, under its 2 GiB floor"),
            "memory is said first"
        );
        assert_eq!(machine.headroom(), Some(60));

        // An older agent's report says neither.
        machine.resources = None;
        assert_eq!((machine.under_floor(), machine.headroom()), (None, None));
    }

    #[test]
    fn task_cancel_round_trips_and_unknown_messages_are_ignored() {
        let msg = Message::TaskCancel { task_id: 3 };
        let json = serde_json::to_string(&msg).unwrap();
        assert_eq!(json, r#"{"type":"task_cancel","task_id":3}"#);
        assert_eq!(serde_json::from_str::<Message>(&json).unwrap(), msg);
        let future = r#"{"type":"task_hologram","task_id":3,"text":"half way"}"#;
        assert_eq!(
            serde_json::from_str::<Message>(future).unwrap(),
            Message::Unknown
        );
    }

    #[test]
    fn pull_request_readiness_is_optional_on_the_wire() {
        let mut progress: Progress = serde_json::from_value(serde_json::json!({
            "phase": "pull_request", "text": "ready to merge; waiting for a person to merge it"
        }))
        .unwrap();
        assert!(progress.ready_pull_request.is_none());
        assert!(
            serde_json::to_value(&progress)
                .unwrap()
                .get("ready_pull_request")
                .is_none()
        );
        progress.ready_pull_request = Some(ReadyPullRequest {
            url: ["https:", "", "github.com", "acme", "app", "pull", "7"].join("/"),
            number: 7,
            head: "c".repeat(40),
            base: "main".into(),
            base_commit: "b".repeat(40),
            without_ci: None,
        });
        let round_trip: Progress =
            serde_json::from_value(serde_json::to_value(&progress).unwrap()).unwrap();
        assert_eq!(round_trip, progress);
        let old: ReadyPullRequest = serde_json::from_value(serde_json::json!({
            "url": "https://github.com/acme/app/pull/7", "number": 7, "head": "c".repeat(40)
        }))
        .unwrap();
        assert!(old.base.is_empty() && old.base_commit.is_empty());
    }

    /// A pull request step's CI state (#1399) is optional on the wire: an older peer's
    /// progress has none, and a state from a newer peer reads as one this agent doesn't know.
    #[test]
    fn a_pull_request_steps_ci_state_is_optional_and_newer_states_still_read() {
        let read = |ci: serde_json::Value| -> Progress {
            serde_json::from_value(serde_json::json!({
                "phase": "pull_request", "text": "waiting for GitHub checks to pass", "ci": ci,
            }))
            .unwrap()
        };
        assert_eq!(read(serde_json::json!("failing")).ci, Some(Ci::Failing));
        assert_eq!(
            read(serde_json::json!("not_started")).ci,
            Some(Ci::NotStarted)
        );
        assert_eq!(read(serde_json::json!("flaky")).ci, Some(Ci::Other));
        let older = serde_json::json!({ "phase": "pull_request", "text": "x" });
        let older: Progress = serde_json::from_value(older).unwrap();
        assert_eq!(older.ci, None);
        assert!(serde_json::to_value(&older).unwrap().get("ci").is_none());
        let passing = Progress {
            ci: Some(Ci::Passing),
            ..older
        };
        assert_eq!(serde_json::to_value(&passing).unwrap()["ci"], "passing");
    }

    /// An action only a newer worker offers doesn't fail its progress line, which would end
    /// the boss's connection to it.
    #[test]
    fn a_newer_workers_pull_action_still_reads() {
        let line = r#"{"type":"task_progress","task_id":3,"progress":{
            "phase":"pull_request","text":"waiting for a person",
            "needs":{"cause":"c","threads":[],"actions":[
                {"action":"teleport","what":"New.","to":["mars"]},
                {"action":"cancel","what":"Stop."}
            ]}}}"#;
        let Message::TaskProgress { progress, .. } = serde_json::from_str(line).unwrap() else {
            panic!("a progress message");
        };
        assert_eq!(
            progress.needs.unwrap().actions,
            [
                PullAction::Other,
                PullAction::Cancel {
                    what: "Stop.".into()
                }
            ]
        );
    }

    /// Progress, load, origins and models are new: older peers skip them (an unknown
    /// message type, unknown fields), and phases from newer peers still read.
    #[test]
    fn progress_load_and_origins_keep_older_peers_working() {
        let msg = Message::TaskProgress {
            task_id: 3,
            progress: Progress {
                phase: Phase::Team,
                text: "team run: 1 of 2 steps done".into(),
                run: Some("r1".into()),
                steps: vec![SubStep {
                    id: "dev".into(),
                    target: "alice-dev".into(),
                    status: "done".into(),
                    signed: true,
                    ..SubStep::default()
                }],
                ..Progress::default()
            },
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert_eq!(serde_json::from_str::<Message>(&json).unwrap(), msg);
        let newer =
            r#"{"type":"task_progress","task_id":3,"progress":{"phase":"teleporting","text":"x"}}"#;
        let Message::TaskProgress { progress, .. } = serde_json::from_str(newer).unwrap() else {
            panic!("a progress message");
        };
        assert_eq!(progress.phase, Phase::Other);
        let request = r#"{"type":"task_request","task_id":1,"task":{"provider":"copilot","prompt":"p"},"origin":{"run":"r","step":"a"}}"#;
        let Message::TaskRequest { origin, .. } = serde_json::from_str(request).unwrap() else {
            panic!("a request");
        };
        assert_eq!(
            origin.and_then(|o| o.describe()).as_deref(),
            Some("step a of run r")
        );
        // What an older peer sends still reads (no origin, not refused, no `yours`, no model).
        let old = r#"{"type":"task_result","task_id":1,"ok":false,"output":"no"}"#;
        assert!(matches!(
            serde_json::from_str::<Message>(old).unwrap(),
            Message::TaskResult {
                refused: false,
                stopped: None,
                model: None,
                usage: None,
                timing: None,
                ..
            }
        ));
        // Timing the receiver can't read is left out, and the result still reads (#2470).
        let odd = r#"{"type":"task_result","task_id":1,"ok":true,"output":"x","timing":{"a":1}}"#;
        assert!(matches!(
            serde_json::from_str::<Message>(odd).unwrap(),
            Message::TaskResult {
                ok: true,
                timing: None,
                ..
            }
        ));
        let with_model = Message::TaskResult {
            task_id: 2,
            ok: true,
            output: "done".into(),
            evidence: None,
            patch: None,
            patch_too_large: false,
            patch_undone: false,
            patch_may_lack: false,
            refused: false,
            stopped: None,
            model: Some("claude-sonnet-5.5".into()),
            usage: Some(Usage {
                input_tokens: Some(1200),
                output_tokens: Some(80),
                cost_usd: Some(0.0123),
                ..Usage::default()
            }),
            round: None,
            model_refused: None,
            failed_sign_ins: None,
            quota: None,
            timing: None,
            answer: None,
        };
        let json = serde_json::to_string(&with_model).unwrap();
        assert!(json.contains(r#""model":"claude-sonnet-5.5""#), "{json}");
        assert!(
            json.contains(r#""usage":{"input_tokens":1200,"output_tokens":80,"cost_usd":0.0123}"#),
            "{json}"
        );
        assert_eq!(serde_json::from_str::<Message>(&json).unwrap(), with_model);
        let load = r#"{"type":"load","running":2,"queued":1,"slots":2}"#;
        let empty = serde_json::from_str::<Message>(load).unwrap();
        assert_eq!(
            empty,
            Message::Load {
                running: 2,
                queued: 1,
                slots: 2,
                yours: 0,
                waiting: WaitCounts::default(),
                paused: false,
                machine: None,
                queue_limit: None,
                room: None,
                machine_withheld: false,
                folders: None,
                housekeeping: None,
                queue: Vec::new(),
                queue_holds: Vec::new(),
                check_holds: Vec::new(),
                quota: None,
                tools: None,
            }
        );
        let empty_json = serde_json::to_value(empty).unwrap();
        assert!(empty_json.get("waiting").is_none());

        let with_waits = Message::Load {
            running: 1,
            queued: 0,
            slots: 2,
            yours: 1,
            waiting: WaitCounts {
                github: 2,
                owner: 1,
                team: 3,
            },
            paused: false,
            machine: None,
            queue_limit: Some(10),
            room: None,
            machine_withheld: false,
            folders: None,
            housekeeping: None,
            queue: Vec::new(),
            queue_holds: Vec::new(),
            check_holds: Vec::new(),
            quota: None,
            tools: None,
        };
        let json = serde_json::to_value(&with_waits).unwrap();
        assert_eq!(
            json["waiting"],
            serde_json::json!({"github": 2, "owner": 1, "team": 3})
        );
        assert_eq!(serde_json::from_value::<Message>(json).unwrap(), with_waits);
    }

    /// Issue #4895: a load without a tools report, as older peers send, says nothing of them;
    /// one with a report goes whole, and one this release can't read leaves the load readable.
    #[test]
    fn a_loads_tools_report_is_optional_and_one_it_cant_read_keeps_the_load() {
        let load = |tools: &str| {
            let json = format!(r#"{{"type":"load","running":1,"queued":0,"slots":2{tools}}}"#);
            serde_json::from_str::<Message>(&json).unwrap()
        };
        let reported = |message: &Message| match message {
            Message::Load {
                slots: 2, tools, ..
            } => tools.clone(),
            other => panic!("a load: {other:?}"),
        };
        let older = load("");
        assert_eq!(reported(&older), None);
        let sent = serde_json::to_value(&older).unwrap();
        assert!(sent.get("tools").is_none(), "{sent}");

        let whole = load(
            r#","tools":[{"name":"PowerShell 7","ok":true,"version":"7.7.1","brought":true,"size":256,"new":1},{"name":"Git","ok":false,"why":"not found","help":"install Git"}]"#,
        );
        let tools = [
            ToolReport {
                name: "PowerShell 7".into(),
                ok: true,
                version: Some("7.7.1".into()),
                brought: true,
                size: Some(256),
                ..ToolReport::default()
            },
            ToolReport {
                name: "Git".into(),
                why: Some("not found".into()),
                help: Some("install Git".into()),
                ..ToolReport::default()
            },
        ];
        assert_eq!(reported(&whole).as_deref(), Some(&tools[..]));
        let sent = serde_json::to_string(&whole).unwrap();
        assert_eq!(serde_json::from_str::<Message>(&sent).unwrap(), whole);

        assert_eq!(reported(&load(r#","tools":{"PowerShell 7":"ok"}"#)), None);
    }

    #[test]
    fn load_announces_pause_and_older_load_defaults_to_unpaused() {
        let old = serde_json::json!({"type":"load", "running":1, "queued":2, "slots":2});
        let load = |value| serde_json::from_value::<Message>(value).unwrap();
        let unpaused = load(old.clone());
        assert!(matches!(unpaused, Message::Load { paused: false, .. }));
        assert!(
            serde_json::to_value(unpaused)
                .unwrap()
                .get("paused")
                .is_none()
        );
        let mut new = old;
        new["paused"] = serde_json::json!(true);
        let paused = load(new);
        assert!(matches!(paused, Message::Load { paused: true, .. }));
        let wire = serde_json::to_value(&paused).unwrap();
        assert_eq!(wire["paused"], true);
        assert_eq!(load(wire), paused);
    }

    #[test]
    fn a_stopped_result_carries_its_patch_outside_the_signed_record() {
        let key = iroh::SecretKey::generate();
        let output = "check test timed out after 1800s";
        let evidence = Evidence::new(
            crate::evidence::EvidenceKind::Task,
            "worker",
            key.public(),
            key.public(),
            1,
        )
        .sign(output, &key);
        let message = Message::TaskResult {
            task_id: 1,
            ok: false,
            output: output.into(),
            evidence: Some(Box::new(evidence)),
            patch: Some("diff of kept changes".into()),
            patch_too_large: false,
            patch_undone: false,
            patch_may_lack: false,
            refused: false,
            stopped: Some(output.into()),
            model: None,
            usage: None,
            round: None,
            model_refused: None,
            failed_sign_ins: None,
            quota: None,
            timing: None,
            answer: None,
        };
        let json = serde_json::to_value(&message).unwrap();
        assert_eq!(json["stopped"], output);
        assert_eq!(json["patch"], "diff of kept changes");
        assert!(json["evidence"].get("stopped").is_none());
        assert!(json["evidence"].get("patch").is_none());
        assert_eq!(serde_json::from_value::<Message>(json).unwrap(), message);
    }
    #[test]
    fn peer_control_round_trips_and_older_peers_ignore_it() {
        #[derive(Debug, Deserialize, PartialEq, Eq)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum Older {
            Chat {
                text: String,
            },
            #[serde(other)]
            Unknown,
        }

        assert_eq!(
            serde_json::from_str::<Older>(r#"{"type":"chat","text":"hi"}"#).unwrap(),
            Older::Chat { text: "hi".into() }
        );
        let messages = [
            Message::ControlRequest {
                request_id: 17,
                state: ControlState::Offline,
                now: true,
                origin: None,
            },
            Message::ControlRequest {
                request_id: 18,
                state: ControlState::Offline,
                now: false,
                origin: Some(ControlOrigin {
                    run: "20261202-join".into(),
                    step: "night".into(),
                }),
            },
            Message::ControlStatus {
                request_id: 17,
                status: ControlStatus::Applied,
            },
            Message::ControlStatus {
                request_id: 17,
                status: ControlStatus::Waiting { steps_left: 1 },
            },
            Message::ControlStatus {
                request_id: 17,
                status: ControlStatus::TimedOut,
            },
            Message::ControlStatus {
                request_id: 17,
                status: ControlStatus::Refused {
                    reason: "owner chose pause".into(),
                },
            },
            Message::ControlAvailability {
                availability: PeerAvailability {
                    standby: true,
                    service: true,
                    pause: Some(PeerPauseReport::AtYourRequest),
                    ..Default::default()
                },
            },
        ];
        for message in messages {
            let wire = serde_json::to_string(&message).unwrap();
            assert_eq!(serde_json::from_str::<Message>(&wire).unwrap(), message);
            assert_eq!(
                serde_json::from_str::<Older>(&wire).unwrap(),
                Older::Unknown
            );
        }
        let legacy = serde_json::json!({
            "type": "control_availability",
            "availability": { "standby": true, "steps": [], "steps_left": 0 },
        });
        assert_eq!(
            serde_json::from_value::<Message>(legacy).unwrap(),
            Message::ControlAvailability {
                availability: PeerAvailability {
                    standby: true,
                    ..Default::default()
                },
            }
        );
    }

    #[test]
    fn kept_steps_round_trip_and_older_workers_ignore_them() {
        #[derive(Debug, Deserialize, PartialEq, Eq)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum Older {
            TaskCancel {
                task_id: u64,
            },
            #[serde(other)]
            Unknown,
        }

        let message = Message::KeptSteps {
            task_ids: vec![1285, 1301],
            repairs: Vec::new(),
            branches: Vec::new(),
        };
        let wire = serde_json::to_string(&message).unwrap();
        assert_eq!(serde_json::from_str::<Message>(&wire).unwrap(), message);
        assert_eq!(
            serde_json::from_str::<Older>(&wire).unwrap(),
            Older::Unknown
        );
    }

    /// Issue #4182: a worker that knows kept steps but not what runs need of its branches reads
    /// the message as one that names no step, so it goes on as before; a boss older than that
    /// says nothing of them; and a word this release can't read is left out, not the message.
    #[test]
    fn what_runs_need_of_branches_round_trips_and_older_workers_ignore_it() {
        use crate::branch_needs::{BranchNeed, MergedPull, Need};

        #[derive(Debug, Deserialize, PartialEq, Eq)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum Older {
            KeptSteps {
                task_ids: Vec<u64>,
                #[serde(default)]
                repairs: Vec<u64>,
            },
        }

        let word = |task_id, need| BranchNeed {
            task_id,
            run: "20261001-120000-abcd".into(),
            step: "build".into(),
            ended: 1_790_000_000,
            need,
        };
        let pulls = vec![MergedPull {
            number: 42,
            at: 1_790_000_600,
        }];
        let (run, at) = ("20261002-120000-abcd".to_owned(), 1_790_090_000);
        let message = Message::KeptSteps {
            task_ids: Vec::new(),
            repairs: Vec::new(),
            branches: vec![
                word(3, Need::Merged { pulls }),
                word(4, Need::Superseded { run, at }),
                word(5, Need::Going),
                word(
                    6,
                    Need::MayResume {
                        stopped: true,
                        patch_not_kept: true,
                        strict: false,
                    },
                ),
                word(7, Need::NotMerged),
            ],
        };
        let wire = serde_json::to_string(&message).unwrap();
        assert_eq!(serde_json::from_str::<Message>(&wire).unwrap(), message);
        assert_eq!(
            serde_json::from_str::<Older>(&wire).unwrap(),
            Older::KeptSteps {
                task_ids: Vec::new(),
                repairs: Vec::new(),
            }
        );

        // From a newer boss: a reason this release doesn't know keeps the branch.
        let newer = r#"{"type":"kept_steps","task_ids":[],"branches":[
            {"task_id":3,"run":"r1","step":"build","need":{"state":"on_hold","by":"Ann"}},
            {"task_id":"four"},
            {"task_id":5,"run":"r1","step":"test","need":{"state":"going"}}]}"#;
        let Message::KeptSteps { branches, .. } = serde_json::from_str(newer).unwrap() else {
            panic!("not kept steps");
        };
        let read: Vec<_> = branches.iter().map(|w| (w.task_id, &w.need)).collect();
        assert_eq!(read, [(3, &Need::Unknown), (5, &Need::Going)]);
        assert!(branches.iter().all(BranchNeed::needed));
    }

    #[test]
    fn named_repairs_and_a_repairs_origin_round_trip_and_older_workers_ignore_them() {
        // A worker that knows kept steps but not repairs (#1991).
        #[derive(Debug, Deserialize, PartialEq, Eq)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum Older {
            KeptSteps {
                task_ids: Vec<u64>,
            },
            #[serde(other)]
            Unknown,
        }

        let message = Message::KeptSteps {
            task_ids: vec![3],
            repairs: vec![7],
            branches: Vec::new(),
        };
        let wire = serde_json::to_string(&message).unwrap();
        assert_eq!(serde_json::from_str::<Message>(&wire).unwrap(), message);
        assert_eq!(
            serde_json::from_str::<Older>(&wire).unwrap(),
            Older::KeptSteps { task_ids: vec![3] }
        );
        // From an older boss, no repair is named.
        assert_eq!(
            serde_json::from_str::<Message>(r#"{"type":"kept_steps","task_ids":[3]}"#).unwrap(),
            Message::KeptSteps {
                task_ids: vec![3],
                repairs: Vec::new(),
                branches: Vec::new(),
            }
        );

        let origin = Origin {
            repair: Some(RepairOrigin { pull: 42, round: 2 }),
            ..Origin::default()
        };
        let wire = serde_json::to_string(&origin).unwrap();
        assert_eq!(serde_json::from_str::<Origin>(&wire).unwrap(), origin);
        assert_eq!(
            origin.describe().as_deref(),
            Some("lessons repair of pull request #42, round 2")
        );
        // One a newer boss words otherwise reads as no repair, and the task still reads.
        let newer: Origin = serde_json::from_str(r#"{"task":4,"repair":"lessons-42"}"#).unwrap();
        assert_eq!((newer.task, newer.repair), (Some(4), None));
    }

    #[test]
    fn hello_with_addresses_round_trips() {
        let id = iroh::SecretKey::generate().public();
        let addr = EndpointAddr::new(id).with_ip_addr("127.0.0.1:4000".parse().unwrap());
        let mut models = crate::models::Models::new();
        models.insert(
            Provider::Claude,
            crate::models::ModelChoice {
                default: Some("claude-sonnet-5.5".into()),
                allowed: vec!["claude-sonnet-5.5".into(), "claude-opus-5.5".into()],
                effort: Some("max".into()),
                efforts: vec!["high".into(), "max".into()],
                ..Default::default()
            },
        );
        let offers = crate::models::Offers::from([(
            Provider::Claude,
            vec![crate::models::Offered {
                id: "claude-opus-5.5".into(),
                name: "Claude Opus 5.5".into(),
                efforts: vec!["high".into(), "max".into()],
                ..Default::default()
            }],
        )]);
        let msg = Message::Hello {
            name: "a".into(),
            version: Some("0.35.0".into()),
            addr,
            capabilities: vec![Provider::Claude],
            shares: Vec::new(),
            owner: Some("alice".into()),
            role: None,
            models: models.clone(),
            offers: offers.clone(),
            agent: Some("fin-analyst@1.2.0".into()),
            catalog: Vec::new(),
            private_chat: true,
            exact_effort: true,
            chat_context: true,
            chat_workiq: true,
            can_upgrade: true,
            can_control: true,
            lead_turns: true,
            check_runs: true,
            repo_links: true,
            repo_connects: true,
            images: true,
            ranks: true,
            reviews: Vec::new(),
            relays_events: true,
            confirms_stops: true,
            withdraws: true,
            recovery: None,
            os: Some("linux".into()),
            display_name: Some("Belton Albert".into()),
            tasks: Some(vec![12, 40]),
            device: Some(crate::device::DeviceFact {
                management: crate::device::Management::Managed,
                source: crate::device::Source::Found,
            }),
            devbox: Some(crate::device::DevBoxFact {
                devbox: crate::device::DevBox::new("contoso-dc", "proofkin", "alice-box-1")
                    .unwrap(),
                source: crate::device::Source::Set,
            }),
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert_eq!(serde_json::from_str::<Message>(&json).unwrap(), msg);
        let said = r#","offers":{"claude":[{"id":"claude-opus-5.5","name":"Claude Opus 5.5","efforts":["high","max"]}]}"#;
        assert!(json.contains(said), "{json}");
        let device_said = r#","device":{"management":"managed","source":"found"}"#;
        let devbox_said = r#","devbox":{"dev_center":"contoso-dc","project":"proofkin","name":"alice-box-1","source":"set"}"#;
        assert!(
            json.contains(device_said) && json.contains(devbox_said),
            "{json}"
        );
        // A receiver that doesn't know the machine's facts, as an older boss, reads the rest.
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum Older {
            Hello {
                name: String,
            },
            #[serde(other)]
            Unknown,
        }
        assert!(matches!(
            serde_json::from_str::<Older>(&json).unwrap(),
            Older::Hello { name } if name == "a"
        ));
        // Facts a newer peer tells in a form this release can't read count as untold.
        let newer = json
            .replace(
                device_said,
                r#","device":{"management":"managed","source":"guessed"}"#,
            )
            .replace(devbox_said, r#","devbox":"alice-box-1""#);
        let Message::Hello {
            name,
            device,
            devbox,
            ..
        } = serde_json::from_str(&newer).unwrap()
        else {
            panic!("a hello");
        };
        assert!(name == "a" && device.is_none() && devbox.is_none());
        // An older peer's hello has no models or offers: it reads as saying nothing.
        let older = json.replace(said, "").replace(
            r#","models":{"claude":{"default":"claude-sonnet-5.5","allowed":["claude-sonnet-5.5","claude-opus-5.5"],"effort":"max","efforts":["high","max"]}}"#,
            "",
        ).replace(r#","private_chat":true"#, "");
        let older = older
            .replace(r#","exact_effort":true"#, "")
            .replace(r#","chat_context":true"#, "")
            .replace(r#","chat_workiq":true"#, "")
            .replace(r#","can_upgrade":true"#, "")
            .replace(r#","can_control":true"#, "")
            .replace(r#","lead_turns":true"#, "")
            .replace(r#","check_runs":true"#, "")
            .replace(r#","repo_links":true"#, "")
            .replace(r#","repo_connects":true"#, "")
            .replace(r#","images":true"#, "")
            .replace(r#","ranks":true"#, "")
            .replace(r#","relays_events":true"#, "")
            .replace(r#","confirms_stops":true"#, "")
            .replace(r#","withdraws":true"#, "")
            .replace(r#","os":"linux""#, "")
            .replace(r#","display_name":"Belton Albert""#, "")
            .replace(r#","tasks":[12,40]"#, "")
            .replace(device_said, "")
            .replace(devbox_said, "")
            .replace(r#","version":"0.35.0""#, "");
        assert!(
            !older.contains("models") && !older.contains("offers"),
            "{older}"
        );
        let Message::Hello {
            models: none,
            offers: nothing,
            private_chat,
            exact_effort,
            chat_context,
            chat_workiq,
            can_upgrade,
            can_control,
            lead_turns,
            check_runs,
            repo_links,
            repo_connects,
            images,
            ranks,
            relays_events,
            confirms_stops,
            withdraws,
            version,
            os,
            display_name,
            tasks,
            device,
            devbox,
            ..
        } = serde_json::from_str(&older).unwrap()
        else {
            panic!("a hello");
        };
        assert!(
            none.is_empty()
                && nothing.is_empty()
                && !private_chat
                && !exact_effort
                && !chat_context
                && !chat_workiq
                && !can_upgrade
                && !can_control
                && !lead_turns
                && !check_runs
                && !repo_links
                && !repo_connects
                && !images
                && !ranks
                && !relays_events
                && !confirms_stops
                && !withdraws
                && version.is_none()
                && os.is_none()
                && display_name.is_none()
                && tasks.is_none()
                && device.is_none()
                && devbox.is_none()
        );
        // One older than efforts reads as no default effort, and any allowed.
        let no_effort = json.replace(r#","effort":"max","efforts":["high","max"]"#, "");
        assert_ne!(no_effort, json);
        let Message::Hello { models: old, .. } = serde_json::from_str(&no_effort).unwrap() else {
            panic!("a hello");
        };
        assert_eq!(old[&Provider::Claude].effort, None);
        assert!(old[&Provider::Claude].efforts.is_empty());
        // Changes come in a `models` message (older peers skip it as an unknown type).
        let changed = Message::Models { models, offers };
        let json = serde_json::to_string(&changed).unwrap();
        assert!(
            json.starts_with(r#"{"type":"models","models":{"claude":"#),
            "{json}"
        );
        assert_eq!(serde_json::from_str::<Message>(&json).unwrap(), changed);
        assert_eq!(
            serde_json::from_str::<Message>(r#"{"type":"models"}"#).unwrap(),
            Message::Models {
                models: Default::default(),
                offers: Default::default()
            }
        );
    }
}
