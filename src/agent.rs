use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use futures_util::future::BoxFuture;
use iroh::endpoint::Connection;
use iroh::{Endpoint, EndpointAddr, EndpointId, SecretKey};
use tokio::sync::{Notify, Semaphore, mpsc, oneshot, watch};

use crate::audit::{AuditLog, Outcome};
use crate::chat_context as context;
use crate::check_slots::Machine;
use crate::evidence::Evidence;
use crate::factory::routing::Fallback;
use crate::llm::{Access, Executor, LlmTask, Provider, Usage};
use crate::protocol::{
    ALPN, MachineInfo, Message, Origin, Phase, Progress, ResourceLimits, WaitCounts,
};
use crate::shares::{DATA_SHARE, ShareInfo, ShareStore};
use crate::trust::{TrustStore, TrustedPeer};
use crate::upgrade::PeerUpdater;

mod approvals;
mod branch_needs;
mod cancelled_checks;
mod catalogs;
mod chat;
mod check_run;
mod ci_start;
mod connections;
mod delegation;
mod devbox_wakes;
mod event_relay;
mod housekeeping;
mod knowledge_shares;
mod lead;
mod lessons_repairs;
mod lessons_tended;
mod member_quotas;
mod moved_rounds;
mod offers;
mod pause;
mod peer_accounts;
mod peer_approvals;
mod peer_control;
mod peer_reviews;
mod peer_upgrade;
mod pull_requests;
mod pull_rounds;
mod queues;
mod quota;
mod refusals;
mod repo_connects;
mod repo_links;
mod saved_changes;
mod slots;
mod tasks;
mod tool_reports;
mod upgrade_holds;
mod work_drive;
mod workspace;
pub(crate) use approvals::ApprovalSteps;
pub use approvals::{Answer, ApprovalAsk, ApprovalInfo, CHANGES_ASKED};
use approvals::{IncomingApproval, MAX_APPROVAL_TEXT, MAX_OPEN_APPROVALS};
pub use catalogs::Published;
pub use chat::PrivateChat;
use connections::{accept_loop, dial, dial_with, refused_task};
pub use delegation::Delegation;
pub(crate) use delegation::{LEFT_WAIT, LeftWatch, LeftWork};
pub use devbox_wakes::DevboxWake;
#[cfg(test)]
pub(crate) use devbox_wakes::testing as devbox_testing;
pub use knowledge_shares::{
    KnowledgeAnswer, KnowledgeAsk, OWNER as KNOWLEDGE_OWNER, ReceivedKnowledge, ReceivedPart,
};
pub use lead::LeadCall;
pub use member_quotas::QuotaStand;
use offers::OfferListings;
pub(crate) use offers::{OfferListStatus, OfferListing};
pub use pause::{PauseSource, PeerPaused};
pub use peer_control::describe_status as describe_control_status;
pub(crate) use peer_control::{LimitsRefused, LimitsUnanswered};
pub use peer_reviews::{CanReview, CantReview, JudgedOffers, OfferReply, ReviewStanding};
pub(crate) use peer_upgrade::waited_text;
pub use peer_upgrade::{
    HeldBy, RESTARTING, RestartWait, Restarting, RunSection, UpgradeActivity, UpgradeDrain,
    UpgradeWait, Work, WorkKind,
};
pub use queues::{PeerQueue, QueuePlace};
use slots::Slots;
pub(crate) use tasks::PAST_LIMIT;
pub use upgrade_holds::{BranchHold, BranchHolds, PinnedWait};
pub use work_drive::{WORK_DRIVE, WorkDrive};

#[cfg(test)]
use chat::ContextReleasePause;

#[cfg(doc)]
use connections::{Dialing, Handshake};

/// Peer-delegated tasks an agent runs at once unless its owner sets another number
/// (`proofkin agent limits --tasks`); more are queued.
pub const MAX_CONCURRENT_TASKS: usize = 2;
/// Tasks that may wait for one of an agent's slots unless its owner sets another number
/// (`proofkin agent limits --queue`); more are refused.
pub const TASK_QUEUE: usize = 10;
/// Check slots and other profiles' running tasks can change between our own tasks.
const MACHINE_LOAD_INTERVAL: Duration = Duration::from_secs(1);
/// How often the agent looks whether its disk is short enough to remove build caches.
const CACHE_CLEAN_INTERVAL: Duration = Duration::from_secs(30);
const HOUR: Duration = Duration::from_secs(3600);
/// How often the agent looks whether a shared folder's toolchain is due to be measured again.
const TOOLCHAIN_POLL: Duration = Duration::from_secs(60);
/// How often the agent asks GitHub again about a shared folder's linked repository.
const GITHUB_CHECK_EVERY: Duration = HOUR;
/// How soon it asks again after a check that failed for a moment: a TLS handshake that timed
/// out, a lost connection, GitHub's server error (#1600).
const GITHUB_RECHECK: Duration = Duration::from_secs(3 * 60);
/// How long a dropped peer may take to reconnect before `PeerDisconnected` is reported.
const DISCONNECT_GRACE: Duration = Duration::from_secs(2);
/// The longest wait for a peer that is reconnecting (see [`Agent::settle_peers`]), and
/// for a connection to a dropped peer to end its handshake before it is reported gone.
const SETTLE_WAIT: Duration = Duration::from_secs(10);
/// How long a new connection's peer may take to say hello before it is closed.
const HELLO_WAIT: Duration = Duration::from_secs(30);
/// How long ordinary tasks wait for a dropped peer before they fail or stop.
pub const TASK_GRACE: Duration = Duration::from_secs(60);
/// How long a plan step waits for its requester, and how long its result is kept.
const STEP_RETENTION: Duration = Duration::from_secs(24 * 3600);
/// How long a requester has to re-send its plan steps after reconnecting.
pub const STEP_REPLAY_GRACE: Duration = Duration::from_secs(120);
/// How long a worker keeps a plan step its requester named as one its kept runs still wait
/// for (#1991), past [`STEP_REPLAY_GRACE`], for the requester to send it again: well beyond any
/// slow restart, so a named step that is never sent again doesn't run forever.
pub const STEP_NAMED_WAIT: Duration = Duration::from_secs(30 * 60);
/// How long a requester waits for a peer running its plan step, in awake time.
pub(crate) const STEP_TASK_GRACE: Duration = Duration::from_secs(900);
/// How long a worker keeps a lessons repair (#2848) while its requester is away, and its result
/// for the requester to collect: as long as the boss waits for the worker to connect again
/// (see [`crate::repo_lessons::REPAIR_AWAY`]). Once the requester is back, as long as it waits
/// for the requester to send a repair it named again.
const REPAIR_WAIT: Duration = Duration::from_secs(crate::repo_lessons::REPAIR_AWAY);

/// Maximum number of recipients in a single private message.
pub const MAX_PRIVATE_CHAT_PEERS: usize = 64;
const MAX_PRIVATE_CHAT_BYTES: usize = 8_000;

/// How the agent reaches peers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum Network {
    /// Over the internet: NAT hole punching, relays as fallback, and lookup of peers by
    /// endpoint id (n0's relay and DNS services, or the profile's own: `proofkin network`).
    #[default]
    Internet,
    /// Direct IP connections only (LAN, VPN, tests). No relays or lookup services.
    Local,
}

pub struct AgentConfig {
    /// Name this agent announces to peers.
    pub name: String,
    /// The release this agent announces and asks older peers to install.
    pub version: String,
    /// Profile holding live upgrade settings, commands and the upgrade feed.
    pub upgrade_profile: Option<crate::profile::Profile>,
    /// None for a build without the release updater.
    pub updater: Option<Arc<dyn PeerUpdater>>,
    /// The local sign-in service started this agent and restarts it on failure.
    pub service: bool,
    /// Identity; the public half is the agent's endpoint id.
    pub secret_key: SecretKey,
    pub network: Network,
    /// Self-hosted relays and lookup used instead of n0's on the internet (see
    /// [`crate::network`]); empty: n0's.
    pub services: crate::network::NetworkServices,
    /// The DNS resolver its endpoint uses; None: the system's. Tests record its lookups.
    pub dns_resolver: Option<iroh::dns::DnsResolver>,
    /// Asks GitHub about its folders' linked repositories (access, single sign-on, IP allow
    /// list, enterprise boundary), so its peers see what to fix; None: it doesn't.
    pub github_policy: Option<Arc<dyn crate::github_policy::GithubPolicy>>,
    /// How soon it asks GitHub again about a folder's linked repository after a check that
    /// failed for a moment (a TLS handshake that timed out, a lost connection): three minutes,
    /// unless tests make it shorter (#1600).
    pub github_recheck: Duration,
    /// UDP socket to bind (default: any port on all interfaces).
    pub bind: Option<SocketAddr>,
    /// Peers this agent accepts connections from and dials.
    pub trust: TrustStore,
    /// Advertise private chat only when the embedding application handles its owner events.
    pub private_chat: bool,
    /// Also consult saved grants for chat messages and context, so CLI revocations apply.
    pub chat_context_profile: Option<crate::profile::Profile>,
    /// Profile whose keep-awake setting applies to this agent's work, if managed.
    pub keep_awake_profile: Option<crate::profile::Profile>,
    /// The profile that keeps this agent's pause and its own peers' pauses.
    pub pause_profile: Option<crate::profile::Profile>,
    /// Runs LLM tasks that allowlisted peers delegate (none: no model tasks).
    pub executor: Option<Arc<dyn Executor>>,
    /// Serves on-demand checks even without a model executor or a team runner.
    pub serve_checks: bool,
    /// Where to record tasks peers ask this agent to run (none: no audit log).
    pub audit: Option<Arc<AuditLog>>,
    /// Folders peers' tasks may run in (each peer only in those granted to it).
    pub shares: ShareStore,
    /// The profile's repository links, if any, to describe those folders to peers.
    pub repos_path: Option<PathBuf>,
    /// The owner's own besides the allowlist's marks (see [`crate::trust::TrustStore::owns`]):
    /// its digital workers, for a digital worker its owner's agent, and its GitHub account. A
    /// peer that isn't the owner's own gets the owner's MCP servers only where an offer names
    /// it (see [`crate::shares::mcp_usable_by`]). With [`Self::repo_access`], read from the
    /// profile instead.
    pub own: crate::trust::Own,
    /// The owner's squads, for MCP offers that name a `#squad`.
    pub squads_path: Option<PathBuf>,
    /// The Proofkin home shared by check slots and machine load reports. None for agents
    /// that don't use a Proofkin home.
    pub machine_home: Option<PathBuf>,
    /// For an agent in WSL, its link to the Windows that hosts it, whose machine ID its machine
    /// reports as its host's (see [`crate::machine_link::host_of`]). None: it reports none.
    pub machine_host: Option<crate::machine_link::HostLink>,
    /// For a digital worker: the owner profile, shown to peers.
    pub owner: Option<String>,
    /// What this agent is for, shown to peers.
    pub role: Option<String>,
    /// Its owner's name as people read it, told to peers in its hello (see
    /// [`crate::profile::Profile::chosen_name`]); none: they read its name.
    pub display_name: Option<String>,
    /// Its providers' models: the defaults and the ones tasks may ask for, told to peers
    /// (and, see [`crate::models`], the reason a task asking for another is refused).
    pub models: crate::models::Models,
    /// Where folders shared with `--worktrees` keep their numbered worktrees and caches.
    pub worktrees_dir: PathBuf,
    /// Runs the team plans of team steps peers hand this agent (none: it refuses them).
    pub team: Option<Arc<crate::team::TeamRunner>>,
    /// Opens and follows the pull requests of peers' pull request steps, in folders whose
    /// owner allows them (none: it refuses them; see [`crate::pulls`]).
    pub pulls: Option<Arc<dyn crate::pulls::PullRequests>>,
    /// The program that serves a task's checks to its model while it works (this program;
    /// see [`crate::checks_mcp`]). None: the model gets no such tool.
    pub task_checks: Option<PathBuf>,
    /// Gives a task that asks for a folder's `workiq` MCP server Work IQ through a session
    /// of its own (see [`crate::workiq::gateway`]). None: such tasks are refused.
    pub workiq_gateway: Option<Arc<crate::workiq::gateway::Gateway>>,
    /// How long ordinary tasks wait for a dropped peer to come back (see [`TASK_GRACE`]).
    pub task_grace: Duration,
    /// How long served plan steps outlive their requester, and how long their results wait.
    pub step_retention: Duration,
    /// How long a reconnected requester has to ask again for its running plan steps.
    pub step_replay_grace: Duration,
    /// How long a reconnected requester has to ask again for the running plan steps it named
    /// as ones its kept runs wait for (see [`STEP_NAMED_WAIT`]).
    pub step_named_wait: Duration,
    /// The plan steps this agent's kept runs still wait for, by the peer each runs on, read
    /// from the runs' journals before it starts (#1991): it names them to each peer as it
    /// connects, so the peer keeps them until the runs send them again, however slow the
    /// restart.
    pub kept_steps: Vec<(EndpointId, u64)>,
    /// The lessons repair rounds this agent's lessons pull requests still wait for, by the
    /// peer each runs on, read from the lessons stores before it starts (#2848): it names
    /// them to each peer as it connects, as [`AgentConfig::kept_steps`], so the peer keeps
    /// them until the boss rejoins them, however slow the restart.
    pub kept_repairs: Vec<(EndpointId, u64)>,
    /// How much awake time to wait for a peer running a plan step to come back.
    pub step_task_grace: Duration,
    /// How long its plans' placement skips a peer for a model the peer's provider refused
    /// (#1963): [`crate::model_refusals::DEFAULT_WAIT`], unless its upgrade profile says
    /// (`proofkin plans model-refusal`) or tests make it shorter.
    pub model_refusal_wait: Duration,
    /// Where the next id for the tasks it gives peers is kept, so ids go on after a
    /// restart (none: they start at 1). A peer still running a task from before must
    /// never take a new task for it, nor a plan resumed after a restart a new one's.
    pub task_ids: Option<PathBuf>,
    /// Where this profile keeps the pull request steps it can ask to try again.
    pub pull_retries: Option<crate::profile::Profile>,
    /// The hub whose forward of each repository its pull request steps on peers need listens
    /// for them, and whose events it sends those steps (#2803): its peers then start no forward
    /// of their own for them. None sends none, and its peers' steps start their own.
    pub github_events: Option<crate::github_events::Hub>,
    /// What it remembers when it serves tasks: the knowledge put in front of each, and
    /// the lessons its verified tasks teach it (see [`crate::factory::memory`]).
    pub memory: Option<Arc<crate::factory::memory::WorkerMemory>>,
    /// For a digital worker: its owner's endpoint id. Its owner's tasks may have all its
    /// memory knows; names on its allowlist can change, so they never decide that.
    pub owner_id: Option<EndpointId>,
    /// For a deployed factory agent's worker: the release it runs (see
    /// [`crate::factory::deploy`]). Every task it serves gets the release's instructions
    /// first, within its budgets; during its canary it takes only its owner's canary tasks.
    pub deployed: Option<Arc<crate::factory::deploy::Deployed>>,
    /// What its owner publishes from their factory: each peer's catalog, and the bundles
    /// peers import (see [`crate::factory::catalog`]). None: it publishes nothing.
    pub publisher: Option<Arc<dyn crate::factory::catalog::Publisher>>,
    /// The stand-in its allowlisted peers ask in peer chat with `/ask-standin <question>`
    /// (see [`crate::standin::peers::InChat`]). None: such a message is only chat.
    pub standin: Option<Arc<crate::standin::peers::InChat>>,
    /// Measures the Rust toolchain of shared folders whose checks run Cargo, told to peers
    /// in their share info (see [`crate::setup::share_toolchain`]). None: it tells none.
    pub rust_tools: Option<Arc<dyn crate::setup::RustTools + Send + Sync>>,
    /// The PATH shared folders' checks get: the tools besides Rust's that they need (Node,
    /// Python, Go, the .NET SDK...) are looked up there and told to peers in their share info
    /// (see [`crate::check_tools::share_tools`]). None: it tells none.
    pub tool_path: Option<std::ffi::OsString>,
    /// Checks in the sandbox the tools a model's shell needs, when the agent starts and when it
    /// has another one, told to its peers. A task whose model gets a shell is refused while it
    /// finds no PowerShell 7 on Windows. None: it tells only of those that `shell_tools` misses.
    pub tool_check: Option<Arc<dyn crate::tool_check::ToolCheck>>,
    /// Looks beside the sandbox for the tools a model's shell needs (see
    /// [`crate::llm::policy::tools::look`]), often: one that isn't there isn't in the sandbox
    /// either. None: it looks for none.
    pub shell_tools: Option<ShellToolsProbe>,
    /// Looks for the drive of its work folder and toolchain caches (#5056): it takes no work
    /// while that isn't mounted. None: it has no such drive to look for.
    pub work_drive: Option<WorkDrive>,
    /// Reviews pull requests for peers its owner opts in for (see
    /// [`crate::pulls::peer_review`]). None: it reviews for no one.
    pub reviewer: Option<Arc<dyn crate::pulls::peer_review::PeerReviewer>>,
    /// How it proves its owner's GitHub account to peers and checks theirs, on connect and
    /// daily (see [`crate::account_proof`]). None: it proves and checks none.
    pub accounts: Option<crate::account_proof::AccountChecks>,
    /// Records what each peer's tasks use of its owner's model accounts, refuses them at the
    /// caps its owner set, and sums it up each week (see [`crate::peer_usage`]). None: it
    /// records nothing.
    pub peer_usage: Option<Arc<crate::peer_usage::UsageBook>>,
    /// The profile whose saved allowlist successor statements and revocations change, with
    /// the live one (see [`crate::keys`]). None: they change only the live allowlist.
    pub key_profile: Option<crate::profile::Profile>,
    /// The successor statements of this agent's earlier keys, oldest first, the last one
    /// naming its key: it shows them to each peer it dials (see [`crate::keys::rotate`]).
    pub key_successors: Vec<crate::keys::KeySuccessor>,
    /// Its owner's recovery key, told to peers in its hello (see
    /// [`crate::keys::make_recovery_key`]).
    pub recovery: Option<EndpointId>,
    /// What it tells its peers of its machine in its hello (#2311, #886, see [`crate::device`]):
    /// whether it is company-managed, to every peer, and the Microsoft Dev Box it is, to those
    /// that get its machine's readings. Its Work IQ goes to its peers' tasks only while it says
    /// the machine is managed. Default: unknown, and no Dev Box.
    pub device: crate::device::Facts,
    /// Wakes its members' Microsoft Dev Boxes when work waits for them, for the members whose
    /// waking its owner turned on (#886, see [`DevboxWake`]). None: it wakes none.
    pub devbox_waker: Option<Arc<crate::devbox_wake::Waker>>,
    /// Warn its owner when a requester delegates unusually (see [`crate::unusual`]).
    pub watch_delegation: bool,
    /// Gives other people's peers its linked repositories' folders only as far as their
    /// GitHub accounts may read and write the repositories (see [`crate::repo_access`]).
    /// None: it doesn't check.
    pub repo_access: Option<Arc<crate::repo_access::RepoAccess>>,
    /// The folder owner's GitHub account, whom its tasks' commits are authored by (see
    /// [`crate::authorship`]). None: their git identity.
    pub commit_author: Option<Arc<dyn crate::authorship::OwnerAccount>>,
    /// The profile a new repository is linked in when a peer that may control this agent
    /// asks (see [`crate::repo_new::link_for_peer`]), and the one a repository Connect a
    /// repository connects is cloned in when its owner's own peer asks (see
    /// [`crate::repo_connect::member::serve`]). None: it does neither, and doesn't say it would.
    pub repo_link_profile: Option<crate::profile::Profile>,
    /// The profile whose model session logs, and whose shared folders' task branches and
    /// worktree build caches, this agent cleans by itself, hourly and when one of its tasks
    /// ends, by its owner's limits (see [`crate::housekeeping`]). None: it cleans none.
    pub housekeeping: Option<crate::profile::Profile>,
    /// The profile whose runs it tells its workers of: what they still need of the branches
    /// their steps' tasks left there (see [`crate::branch_needs`]). None: it tells none.
    pub branch_needs: Option<crate::profile::Profile>,
    /// The profile of a digital worker, whose owner's folders say what they offer now of the MCP
    /// servers it was given from them (see [`crate::mcp::McpServer::given_from`]). None: its
    /// tasks can't use such a server.
    pub offers_profile: Option<crate::profile::Profile>,
}

impl AgentConfig {
    pub fn new(name: impl Into<String>, secret_key: SecretKey) -> Self {
        Self {
            name: name.into(),
            version: env!("CARGO_PKG_VERSION").into(),
            upgrade_profile: None,
            updater: None,
            service: false,
            secret_key,
            network: Network::Internet,
            services: Default::default(),
            dns_resolver: None,
            github_policy: None,
            github_recheck: GITHUB_RECHECK,
            bind: None,
            trust: TrustStore::default(),
            private_chat: false,
            chat_context_profile: None,
            keep_awake_profile: None,
            pause_profile: None,
            executor: None,
            serve_checks: false,
            audit: None,
            shares: ShareStore::default(),
            repos_path: None,
            own: Default::default(),
            squads_path: None,
            machine_home: None,
            machine_host: None,
            owner: None,
            role: None,
            display_name: None,
            models: crate::models::Models::new(),
            worktrees_dir: std::env::temp_dir().join("proofkin-worktrees"),
            team: None,
            pulls: None,
            task_checks: None,
            workiq_gateway: None,
            task_grace: TASK_GRACE,
            step_retention: STEP_RETENTION,
            step_replay_grace: STEP_REPLAY_GRACE,
            step_named_wait: STEP_NAMED_WAIT,
            kept_steps: Vec::new(),
            kept_repairs: Vec::new(),
            step_task_grace: STEP_TASK_GRACE,
            model_refusal_wait: crate::model_refusals::DEFAULT_WAIT,
            task_ids: None,
            pull_retries: None,
            github_events: None,
            memory: None,
            owner_id: None,
            deployed: None,
            publisher: None,
            standin: None,
            rust_tools: None,
            shell_tools: None,
            tool_path: None,
            tool_check: None,
            work_drive: None,
            reviewer: None,
            accounts: None,
            peer_usage: None,
            key_profile: None,
            key_successors: Vec::new(),
            recovery: None,
            device: crate::device::Facts::default(),
            devbox_waker: None,
            watch_delegation: false,
            repo_access: None,
            commit_author: None,
            repo_link_profile: None,
            housekeeping: None,
            branch_needs: None,
            offers_profile: None,
        }
    }
}

/// Notifications surfaced to the application embedding an [`Agent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    PeerConnected {
        name: String,
        id: EndpointId,
    },
    PeerDisconnected {
        name: String,
        id: EndpointId,
    },
    /// The first refused connection from a peer, or a batch of its later refusals.
    PeerRejected {
        id: EndpointId,
        /// None for the first refusal, otherwise the number not yet reported.
        count: Option<u64>,
    },
    /// A peer's load or its machine's load changed (see [`PeerInfo::load`]).
    PeerBusy {
        id: EndpointId,
    },
    /// A peer's account was checked (see [`crate::account_proof`]): it proved its GitHub
    /// account, or it was paused or resumed for it. `warn` when it was paused or its typed
    /// account disagrees.
    PeerAccount {
        warn: bool,
        text: String,
    },
    PauseChanged {
        paused: bool,
    },
    PeerPauseChanged {
        name: String,
        paused: bool,
        source: PauseSource,
    },
    PeerControl {
        warn: bool,
        text: String,
    },
    /// This agent reviews, or reviewed, a pull request for a peer with its own GitHub account
    /// (#1127), in words for its feed; the audit log has the review too.
    PeerReview {
        warn: bool,
        text: String,
    },
    /// What this agent did to its machine, such as removing idle worktrees' build caches
    /// while its disk was short. It is already in the agent's log.
    MachineNotice {
        text: String,
    },
    /// A request, decision or result in either direction.
    PeerUpgrade(UpgradeActivity),
    /// What a restart its owner asked for waits for changed, or it no longer waits (#1800):
    /// `begun` when it just started to.
    RestartWait {
        wait: Option<RestartWait>,
        begun: bool,
    },
    /// A peer's models, or the ones its account offers, changed (see
    /// [`PeerInfo::models`] and [`PeerInfo::offers`]).
    PeerModels {
        id: EndpointId,
    },
    /// The name a peer's owner is read by changed (see [`Agent::peer_display_names`]).
    PeerName {
        id: EndpointId,
    },
    /// A peer's shared folders changed, or what it measured of them, such as a folder's
    /// Rust toolchain (see [`PeerInfo::shares`]).
    PeerShares {
        id: EndpointId,
    },
    /// This agent's models, or the ones its accounts offer, changed (see
    /// [`Agent::set_models`] and [`Agent::set_offers`]).
    ModelsChanged,
    Chat {
        from: String,
        text: String,
        /// The peer it came from, as connected: `from` is only the name it gives.
        peer: EndpointId,
    },
    /// An owner-only message; never part of public chat or terminal logs.
    PrivateChat(PrivateChat),
    /// A peer delegated a task to this agent and it was accepted.
    TaskReceived {
        from: String,
        task_id: u64,
        provider: Provider,
        /// What it is part of on the peer's side (its run and step), if it says.
        origin: Option<Origin>,
        /// A team step: this agent's team runs it (with its folder's team plan), not
        /// a model of `provider`.
        team: bool,
    },
    /// A team step a peer handed this agent (task `task_id` from `from`) started its
    /// team run `run`, with these steps.
    TeamRun {
        from: String,
        task_id: u64,
        run: String,
        steps: Vec<crate::plan::Step>,
    },
    /// A step of that team run moved on.
    TeamStep {
        from: String,
        task_id: u64,
        step: String,
        state: Box<crate::plan::StepState>,
        review: Option<crate::plan::ReviewRound>,
    },
    /// A task received from a peer finished (done, failed or cancelled) and its
    /// result was sent back.
    TaskCompleted {
        from: String,
        task_id: u64,
        outcome: Outcome,
        /// Why a cancelled task stopped (e.g. "cancelled by boss").
        stop: Option<String>,
    },
    /// A peer's task was not run (not allowed to delegate, over its hourly limit,
    /// or a provider this agent doesn't serve).
    TaskRefused {
        from: String,
        task_id: u64,
        reason: String,
    },
    /// Someone (a peer, or this agent's own plan) asks this agent's user to approve
    /// a step; answer with [`Agent::answer_approval`].
    ApprovalRequested {
        id: u64,
        from: String,
        title: String,
    },
    /// The boss's model answered a local sign-off as the owner's delegate.
    ApprovalDelegated {
        title: String,
        provider: Provider,
        model: String,
        output: String,
    },
    /// Why the delegate left a sign-off to the owner, or no reason once it takes it up.
    ApprovalReviewChanged {
        id: u64,
        reason: Option<String>,
    },
    /// The profile's delegated sign-offs setting changed.
    DelegateSettingChanged,
    /// An approval request was answered or withdrawn.
    ApprovalClosed {
        id: u64,
    },
    /// The boss merged a plan's pull request with its own GitHub account.
    AutomaticMerge {
        text: String,
    },
    /// A pull request's merge, or every merge, was held or released (#1125).
    MergeHold {
        text: String,
    },
    /// The notice in Microsoft 365 of a sign-off that waits (titled `title`) couldn't be
    /// sent: why. It isn't sent again, and the sign-off still waits (docs/work-iq.md,
    /// section 7).
    NoticeFailed {
        title: String,
        error: String,
    },
    /// A peer reached a cap its owner set on its use of this agent's model accounts: its
    /// new tasks are refused until the cap's day or month is over (said once a day).
    UsageCapReached {
        name: String,
        text: String,
    },
    /// The week's summary of who used how much of this agent's model accounts.
    UsageSummary {
        text: String,
    },
    /// GitHub's rate limit for the token this agent checks pull requests with runs low, or
    /// ran out: it checks them less often until the limit resets.
    GithubRateLow {
        text: String,
    },
    /// A pull request step's agent says what its requester's owner should hear (#1367): its
    /// CI didn't start, or it pushed an empty commit to start it again.
    PullRequestNotice {
        text: String,
    },
    /// A plan step this agent gave a peer that came back from a lost connection without it, its
    /// agent restarted (#2260): sent to it again, or not and why, in words for the feed. `warn`
    /// when it wasn't: its plan moves it.
    LostStep {
        warn: bool,
        text: String,
    },
    /// What a peer publishes to this agent changed (see [`Agent::catalogs`]).
    Catalog {
        name: String,
        id: EndpointId,
        entries: usize,
    },
    /// The requester `name` (`id`) delegates unusually: its tasks an hour, or the access
    /// they use, is well above its usual (see [`crate::unusual`]).
    UnusualDelegation {
        name: String,
        id: EndpointId,
        text: String,
    },
    /// A peer's key changed on this allowlist, or a peer dropped this agent from its own
    /// (see [`crate::keys`]); `warn` when its owner should look.
    PeerKey {
        warn: bool,
        text: String,
    },
    /// A provider's sign-in failed on a peer (#4476): which, where, since when and how to sign
    /// in again there, for the feed. Placement skips the peer for the provider meanwhile.
    PeerSignIn {
        text: String,
    },
    /// A linked repository's folder was suspended for another person's peer, because its
    /// GitHub account can't read the repository (see [`crate::repo_access`]): why, and how to
    /// mark the peer as the owner's own if it is.
    ShareSuspended {
        text: String,
    },
    /// Once, after the upgrade that brought GitHub access checks, peers that already had a
    /// linked repository's folder were counted as the owner's own, so they keep it (see
    /// [`crate::repo_access::RepoAccess::upgrade`]): which, and how to take that back.
    PeersCountedOwn {
        text: String,
    },
}

/// A peer's result for a delegated task or approval.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Delivered {
    /// Done (and every check passed), or approved.
    pub ok: bool,
    pub output: String,
    pub evidence: Option<Evidence>,
    /// The task's commit as a patch, if it ran in a worktree and changed files.
    pub patch: Option<String>,
    /// The evidence is signed by the peer the task was sent to, for exactly this
    /// output (and patch).
    pub verified: bool,
    /// The task didn't run to the end there: the peer refused it, or stopped first.
    pub refused: bool,
    /// Why the machine stopped the task, rather than the work failing.
    pub stopped: Option<String>,
    /// The model that did the work, as the peer says (older peers don't).
    pub model: Option<String>,
    /// What the work used, as the peer's provider reported it (older peers don't say).
    pub usage: Option<Usage>,
    /// A pull request step's review or CI-fix round in progress when its requester stopped it
    /// to move the step (#1600): what the round changed and hadn't committed, handed on.
    pub round: Option<Box<crate::pulls::MovedRound>>,
    /// The task never ran: its provider refused the model when its session started (#1963).
    /// The peer is kept as unable to run that model for a while (see [`PeerInfo::refusals`]).
    /// Or its provider's sign-in failed there (#4476, [`crate::model_refusals::Refusal::sign_in`]),
    /// before or while it ran: the task may have evidence and a patch, and isn't
    /// [`Self::refused`].
    pub model_refused: Option<crate::model_refusals::Refusal>,
    /// The peer refused the task for its hourly task quota for this agent (#2205), as its answer
    /// marks it or, from an older peer, its words say. The quota it gave is kept for placement
    /// (see [`PeerLoad::quota`]): a plan step it refused waits for room, or goes to a member
    /// with room.
    pub quota_refused: bool,
    /// What each of the task's model attempts spent its time on, as the peer timed it (#2470;
    /// older peers don't say).
    pub timing: Vec<crate::llm::timing::AttemptTiming>,
    /// Where in `output` its model's own answer is, in bytes, as the peer says (#4569; older
    /// peers don't).
    pub answer: Option<std::ops::Range<usize>>,
}

/// The first id for the tasks an agent gives peers: the one kept at `path` (see
/// [`AgentConfig::task_ids`]), else 1.
fn first_task_id(path: Option<&Path>) -> u64 {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|text| text.trim().parse::<u64>().ok())
        .unwrap_or(1)
        .max(1)
}

/// A task or sign-off had no reply because its peer was unreachable or went away.
#[derive(Debug)]
pub struct PeerGone(pub String);

impl std::fmt::Display for PeerGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PeerGone {}

/// A peer gone on purpose (#1309): its owner removed it from the allowlist, or it said it was
/// stopping (its tasks ended with "… stopped before it finished the task"). A plan's steps on
/// it move at once rather than wait for it to come back. It lasts until the peer connects
/// again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Departure {
    /// Why, for a step's card: "w1 was removed from the allowlist" or "w1 stopped on purpose".
    pub why: String,
    /// Removed from the allowlist: it isn't back unless it is allowed again.
    pub removed: bool,
}

/// Whether a task's stop reason says its peer stopped on purpose before it finished it (Ctrl+C,
/// a service stop, **Stop** on a digital worker), not that it went offline or stopped to
/// install an upgrade (#1309).
fn stopped_on_purpose(stopped: &str) -> bool {
    stopped
        .strip_suffix(" stopped before it finished the task")
        .is_some_and(crate::profile::name_ok)
}

/// Looks beside the sandbox for the tools a model's shell needs, blocking (see
/// [`AgentConfig::shell_tools`]). None: it has nothing to say of them, as off Windows.
pub type ShellToolsProbe = Arc<dyn Fn() -> Option<Vec<crate::protocol::ToolReport>> + Send + Sync>;

/// How busy a peer says it is with other agents' tasks (see [`Message::Load`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct PeerLoad {
    pub running: u32,
    pub queued: u32,
    pub slots: u32,
    /// Running or queued tasks that are this agent's.
    pub yours: u32,
    #[serde(skip_serializing_if = "WaitCounts::is_empty")]
    pub waiting: WaitCounts,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    /// The most tasks that may wait for its slots; older peers don't say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_limit: Option<u32>,
    /// Whether it can take a task now, when it withholds its machine's readings from this
    /// agent (#1214).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room: Option<bool>,
    /// Its owner shares its machine's readings only with chosen peers, and not this agent:
    /// it sends its slots and `room` instead (#1214).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub machine_withheld: bool,
    /// Its hourly task quota for this agent as it stands now (#2205): none when this agent
    /// doesn't know it, as an older peer doesn't say, or, for a pull request step's round
    /// counted there already, when it doesn't hold the step back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quota: Option<QuotaStand>,
    /// It is a Windows worker that reports no PowerShell 7 for its models' shell (#4895), and
    /// why: it refuses each Copilot task whose model gets one. None when it has one or doesn't
    /// say, as older peers don't.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_powershell: Option<crate::llm::policy::tools::NoPowershell>,
}

impl PeerLoad {
    /// Its hourly quota for this agent, when it would refuse a new task for it now (#2205).
    pub fn quota_hold(&self) -> Option<QuotaStand> {
        self.quota.filter(QuotaStand::reached)
    }

    /// Whether it refuses a new task now: its slots are taken and its queue is full.
    pub fn queue_full(&self) -> bool {
        self.queue_limit
            .is_some_and(|limit| self.running >= self.slots && self.queued >= limit)
    }

    /// "worker's queue is full, 10 of 10" when [`Self::queue_full`].
    pub(crate) fn queue_full_text(&self, name: &str) -> Option<String> {
        let limit = self.queue_limit.filter(|_| self.queue_full())?;
        Some(format!(
            "{name}'s queue is full, {} of {limit}",
            self.queued
        ))
    }
}

/// What a worker answers a task past its full queue: "worker's queue is full: 10 of 10".
fn queue_full_refusal(name: &str, queued: usize, limit: usize) -> String {
    format!("{name}'s queue is full: {queued} of {limit}")
}

/// The queue a refusal's `output` says was full, as (queued, limit).
pub(crate) fn queue_full_in(output: &str) -> Option<(u32, u32)> {
    let (_, rest) = output.split_once("'s queue is full: ")?;
    let (queued, rest) = rest.split_once(" of ")?;
    let limit: String = rest.chars().take_while(char::is_ascii_digit).collect();
    Some((queued.trim().parse().ok()?, limit.parse().ok()?))
}

/// Whether a refusal's `output` says its peer is installing a Proofkin upgrade, as every
/// version that refuses tasks then says (#1264).
pub(crate) fn installing_upgrade(output: &str) -> bool {
    output.trim() == peer_upgrade::UPGRADING
}

/// Whether `output`, a peer's answer to a plan step, says the peer stopped the step because its
/// requester didn't send it again in time after reconnecting (#1991): "task stopped: {name} no
/// longer waits for it".
pub(crate) fn not_replayed(output: &str) -> bool {
    output
        .trim()
        .strip_prefix("task stopped: ")
        .and_then(|rest| rest.strip_suffix(" no longer waits for it"))
        .is_some_and(|name| !name.is_empty())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerInfo {
    /// Local alias from the allowlist.
    pub name: String,
    /// The Proofkin release its hello announced, if any.
    pub version: Option<String>,
    pub id: EndpointId,
    pub capabilities: Vec<Provider>,
    /// Folders this peer shares with us for tasks (name and access we get).
    pub shares: Vec<ShareInfo>,
    /// Set if the peer is a digital worker: the profile that owns it.
    pub owner: Option<String>,
    /// What the peer is for, as its owner describes it.
    pub role: Option<String>,
    /// For a deployed factory agent: the release it runs, `name@version`.
    pub agent: Option<String>,
    /// How busy it says it is (newer peers report it).
    pub load: Option<PeerLoad>,
    /// Whether this agent's owner has stopped sending it new work.
    pub paused: bool,
    /// Whether this peer lets us control its availability.
    pub can_control: bool,
    /// What its control grant covers: its availability, its limits or both.
    pub control_scope: crate::protocol::ControlScope,
    /// What it reports to controllers (as opposed to its normal peer load).
    pub availability: crate::protocol::PeerAvailability,
    /// The machine it shares with other profiles in its Proofkin home, if it says: in
    /// [`Agent::peers`], as this agent counts that machine (see
    /// [`crate::machine_link::merge`]): the busier report's work, the least task budget any of
    /// its agents enforces (#2408), and its own limits.
    pub machine: Option<MachineInfo>,
    /// Its providers' default models and the ones tasks may ask for (empty: it didn't
    /// say, as older peers don't, or any model).
    pub models: crate::models::Models,
    /// The models its accounts offer that tasks may ask for, with the reasoning efforts
    /// each supports (none for a provider: it lists none, as older peers and Claude and Codex
    /// don't, or it wasn't listed yet; an empty list of Copilot's: its account offers none it
    /// may run, #1963).
    pub offers: crate::models::Offers,
    /// The models its providers refused when a session of this agent's tasks started there
    /// (#1963), until it runs each again: placement skips it for a step that needs one while
    /// [`crate::model_refusals::Refusal::recent`]. A provider's sign-in that failed there
    /// (#4476) is one of them, for all of the provider's models, until a task of it succeeds.
    pub refusals: Vec<crate::model_refusals::Refusal>,
}

impl PeerInfo {
    pub fn pause(&self) -> Option<PeerPaused> {
        pause::peer_pause(
            &self.name,
            self.paused,
            self.load,
            self.availability.standby,
            self.availability.pause,
        )
    }

    /// Whether `provider`'s sign-in failed there and no task of the provider's has succeeded
    /// since (#4476), with no other model there that does its work.
    pub fn signed_out(&self, provider: Provider) -> bool {
        self.refusals.iter().any(|refusal| refusal.stops(provider))
    }

    pub fn older_than_boss(&self) -> bool {
        self.older_than(env!("CARGO_PKG_VERSION"))
    }

    /// Without a comparable release, keep the same behavior as before versions were sent.
    pub(crate) fn older_than(&self, minimum: &str) -> bool {
        self.version
            .as_deref()
            .and_then(|version| version.parse::<crate::upgrade::Version>().ok())
            .zip(minimum.parse().ok())
            .is_some_and(|(version, minimum)| version < minimum)
    }
}

struct PeerHandle {
    conn_id: u64,
    name: String,
    version: Option<String>,
    /// The permission it advertised to us, and what we last advertised to it.
    can_upgrade: bool,
    advertised_upgrade: bool,
    can_control: bool,
    advertised_control: bool,
    /// What its control grant covers, and what we last advertised ours covers.
    control_scope: crate::protocol::ControlScope,
    advertised_scope: crate::protocol::ControlScope,
    availability: Option<crate::protocol::PeerAvailability>,
    legacy_control: Option<crate::protocol::ControlState>,
    sent_availability: Option<crate::protocol::PeerAvailability>,
    /// The last load sent it in place of this machine's readings (#1214): a change in the
    /// readings alone sends it nothing.
    sent_withheld_load: Option<Message>,
    /// The editing tasks in the folders it lets this agent use, as its load last said
    /// (#1286); none from older agents.
    folders: Option<BTreeMap<String, crate::protocol::FolderTasks>>,
    standby_goodbye: bool,
    addr: EndpointAddr,
    capabilities: Vec<Provider>,
    shares: Vec<ShareInfo>,
    owner: Option<String>,
    role: Option<String>,
    /// The name its owner's peers read for them in its pull requests, as its hello says it
    /// (#1890).
    display_name: Option<String>,
    agent: Option<String>,
    load: Option<PeerLoad>,
    machine: Option<MachineInfo>,
    /// What its work keeps on disk and its last cleanup, as its load last said (#1614); none
    /// from older agents, or while it withholds its machine's readings from this agent.
    housekeeping: Option<crate::housekeeping::Report>,
    /// The tools a model's shell needs there, as its load last said (#4895); none from older
    /// agents, and only its PowerShell 7 while it withholds its machine's readings.
    tools: Option<Vec<crate::protocol::ToolReport>>,
    models: crate::models::Models,
    offers: crate::models::Offers,
    private_chat: bool,
    exact_effort: bool,
    chat_workiq: bool,
    /// It runs turns of this agent's lead sessions.
    lead_turns: bool,
    /// It runs its folders' checks on demand.
    check_runs: bool,
    /// It links a new repository this agent made, when asked.
    repo_links: bool,
    /// It clones a repository Connect a repository connects, and saves its checks and skill,
    /// for this agent when it is its owner's own (#2191).
    repo_connects: bool,
    /// Its runners take the images sent with a turn or task (#1401).
    images: bool,
    /// It starts the tasks waiting for its slots by their rank, and takes `task_rank`
    /// (#1839); older peers start them first in, first out.
    ranks: bool,
    /// It holds the webhook forward of its pull request steps' repositories and sends this
    /// agent's steps their events (#2803).
    relays_events: bool,
    /// It answers a task's cancellation only once the task's model session stopped (#4360).
    confirms_stops: bool,
    /// It gives back a task that never started there, when asked (#5226).
    withdraws: bool,
    /// This agent's tasks waiting for its slots, in the order they start, as its load last
    /// said (#1839); none from older peers.
    queue: Vec<crate::protocol::QueuedTask>,
    /// What its machine holds its queue for, as its load last said (#4247); none from older
    /// peers, or while it withholds its machine's readings.
    queue_holds: Vec<String>,
    /// What holds the checks waiting on its machine, as its load last said (#4247), likewise.
    check_holds: Vec<String>,
    /// The repositories whose pull requests it reviews for this agent (#1127).
    reviews: Vec<crate::pulls::peer_review::ReviewerInfo>,
    /// The repositories whose development lessons it says it tends (#4732).
    lessons_tended: lessons_tended::Tends,
    /// Those this agent last told it that it tends itself.
    told_lessons_tended: lessons_tended::Tends,
    /// What it last said of the lessons compactions it opened, and of this agent's that it took
    /// over (#4732): none until it says so on this connection.
    lessons_compactions: Option<lessons_repairs::Compactions>,
    /// What this agent last told it of them.
    told_lessons_compactions: Option<lessons_repairs::Compactions>,
    /// What it last said of the reviews this agent offers it (#4770); none until it does, and
    /// from older peers.
    review_standings: Option<Vec<ReviewStanding>>,
    context_conn: Option<Connection>,
    /// This agent's tasks it held as it connected, as its hello says (#2260); none from older
    /// peers.
    held: Option<Vec<u64>>,
    tx: mpsc::UnboundedSender<Message>,
    /// Waits its connection's writer ends once all that was queued in `tx` before the wait
    /// has been written and flushed; it drops them unanswered once the connection closes
    /// (#3219).
    written: mpsc::UnboundedSender<oneshot::Sender<()>>,
    close: Arc<Notify>,
}

/// Tells why a task may not be sent to its peer again, if it may not, by this agent's allowlist
/// as it is then. It reads only its owner's saved files: it is asked while the peers and pending
/// tasks are locked.
pub(crate) type SendCheck = Arc<dyn Fn(&TrustStore) -> Option<String> + Send + Sync>;

/// A task this agent delegated, waiting for `peer`'s result. Tied to the peer, not
/// a connection, so it survives a duplicate connection being replaced.
struct PendingTask {
    peer: EndpointId,
    /// Holds this agent busy (see [`Agent::work_in_progress`]) until the result comes, unless
    /// the plan run that waits for it takes it up again after a restart (see
    /// [`Agent::keep_through_restart`]).
    work: Option<Work>,
    reply: oneshot::Sender<Result<Delivered, String>>,
    /// The request, re-sent over every new connection to `peer` until answered: a
    /// request queued on a connection that is then replaced would otherwise be lost.
    request: Option<Message>,
    /// Asked before each time the request is sent again: what it holds may stay on some peers
    /// (`pin=own`, #3053).
    resend: Option<SendCheck>,
    /// Where the peer's progress reports go (none for approvals).
    progress: Option<mpsc::UnboundedSender<Progress>>,
    /// A restarted plan step has not yet been sent over a connection.
    rejoining: bool,
    /// Its peer last said it waits in its queue for a slot: for an older peer, which doesn't
    /// say where, this agent's tasks queued there are taken in the order they were sent
    /// (#1839).
    queued: bool,
    /// What its peer's lost connections did to it, for a plan step (#2260).
    outages: Outages,
    /// The pull request it follows and its round in progress, as its peer last said: what
    /// holds the peer's upgrade off (#2898).
    pull: PullSeen,
}

/// What a pull request step's peer last said of its pull request (#2898).
#[derive(Debug, Default)]
struct PullSeen {
    /// The pull request it follows, once its peer named it.
    pull: Option<crate::pulls::retry::PullRef>,
    /// Its maintenance round in progress, as its peer names it ("review round 1 of 3"); none
    /// between its looks, when it holds no work there.
    round: Option<String>,
    /// Its requester stopped it to hand it on with its round in progress (#1600), as a peer
    /// waiting to upgrade hands its rounds on (#2898): it holds that peer's upgrade off no more.
    handed: bool,
    /// Its requester waits, however long, for its peer to say it stopped, to start it again
    /// there (#4360, see [`Delegation::stopping`]).
    stops_first: bool,
    /// Only a live plan delegation can record an owner's decision. Serialize concurrent
    /// Mark handled requests for it, not the worker's normal progress or the whole plan.
    decisions: Option<Arc<tokio::sync::Mutex<crate::plan::RunPauses>>>,
    /// The head and threads for which the worker currently offers Mark handled.
    review_wait: Option<(Box<str>, Arc<[String]>)>,
    /// How its peer last said the sign-in of its rounds' provider went there (#4476), which it
    /// repeats: this agent takes each in once.
    sign_in: Option<Box<crate::protocol::RoundSignIn>>,
}

impl PullSeen {
    /// Takes in what `progress` says; whether the pull request or its round in progress
    /// changed, which changes what holds its peer's upgrade off.
    fn saw(&mut self, progress: &Progress) -> bool {
        let before = (self.pull.clone(), self.round.clone());
        if let Some(pull) = &progress.pull {
            self.pull = Some(pull.clone());
        }
        if !progress.log_only {
            self.review_wait = progress.needs.as_ref().and_then(|needs| {
                use crate::protocol::{PullAction, Waiting};
                if progress.waiting != Some(Waiting::Person)
                    || progress.pull.is_none()
                    || needs.threads.is_empty()
                    || !needs
                        .actions
                        .iter()
                        .any(|a| matches!(a, PullAction::MarkHandled { .. }))
                {
                    return None;
                }
                Some((
                    progress.head.clone()?,
                    needs.threads.iter().map(|t| t.id.clone()).collect(),
                ))
            });
        }
        let working = progress.waiting.is_none()
            && !matches!(
                progress.phase,
                Phase::Queued | Phase::Reconnecting | Phase::PeerPaused
            );
        self.round = progress
            .log
            .as_ref()
            .and_then(|log| log.round.clone())
            .filter(|_| working && progress.pull.is_some());
        before != (self.pull.clone(), self.round.clone())
    }
}

/// A plan step's waits for its peer's lost connections (#2260): its peer's time away adds up
/// toward the step's grace ([`AgentConfig::step_task_grace`]) over the drops that come close
/// together, so a peer that drops and comes back over and over doesn't hold the step forever,
/// while one that comes back and stays the whole grace gets it whole again for its next drop;
/// and a peer that comes back without the step is sent it again once (more, while those
/// sendings didn't reach it, see [`Outages::reached`]).
#[derive(Debug, Default)]
struct Outages {
    /// Its peer's connection dropped while it waited, and its peer hasn't come back since.
    lost: bool,
    /// How many times its peer's connection dropped while it waited, since its grace was last
    /// whole.
    count: u32,
    /// The awake time its peer was away in all, over those times.
    away: Duration,
    /// The awake time its peer was away while its Dev Box was being woken, which counts toward
    /// its grace only if the start fails (#886, see [`devbox_wakes`]).
    held: Duration,
    /// The connection its peer came back on with it, while its peer hasn't dropped since: once
    /// its peer stays back the whole grace, the grace is whole again.
    back_on: Option<u64>,
    /// How many times its peer came back without it and it was sent to its peer again.
    resends: u32,
    /// Its peer said something of it since it was last sent again: that sending reached it
    /// (#3219). A connection lost before then, such as the loser of a simultaneous dial as its
    /// peer comes back, didn't take it to its peer.
    reached: bool,
    /// The release its peer ran when its connection was last lost: back on a newer one, its
    /// peer restarted onto an upgrade meanwhile (#3219).
    release: Option<String>,
}

impl Outages {
    /// Why its plan step fails once its peer was away `grace` in all (#2260).
    fn gave_up(&self, grace: Duration) -> String {
        let gone = "peer disconnected before returning a result";
        if self.count < 2 {
            return gone.to_owned();
        }
        format!(
            "{gone}: its connection dropped {} times while the step waited, {} s away in all",
            self.count,
            grace.as_secs()
        )
    }
}

impl PendingTask {
    fn is_plan_step(&self) -> bool {
        matches!(&self.request, Some(Message::TaskRequest { origin, .. })
            if is_plan_step(origin.as_ref()))
    }

    /// A round of a lessons repair (#2848), which its worker keeps through this agent's
    /// absence: it waits for its worker as long (see [`Inner::fail_absent_repairs`]).
    fn is_repair(&self) -> bool {
        matches!(&self.request, Some(Message::TaskRequest { task, origin, .. })
            if is_repair(task, origin.as_ref()))
    }

    /// For a plan step taken up again after this agent restarted: tells its delegation if its
    /// peer `name`, which holds `held` of this agent's tasks (none: it doesn't say), came back
    /// without it, as after a restart of its own, and so starts it anew (#4360).
    fn tell_if_anew(&self, name: &str, task_id: u64, held: Option<&[u64]>) {
        if self.is_plan_step() && held.is_some_and(|held| !held.contains(&task_id)) {
            let text = format!("sent again to {name}, which came back without it");
            self.tell(Progress {
                starts_anew: true,
                ..Progress::new(Phase::Queued, text)
            });
        }
    }

    /// Tells its delegation `progress`, as its peer would.
    fn tell(&self, progress: Progress) {
        if let Some(tx) = &self.progress {
            let _ = tx.send(progress);
        }
    }
}

fn is_plan_step(origin: Option<&Origin>) -> bool {
    origin.is_some_and(|origin| origin.step.is_some())
}

/// Whether `task`, part of `origin`, is a round of its requester's lessons repair (#2848), which
/// this agent keeps through its requester's restart: one its requester says is, that repairs a
/// lessons pull request. A plan step never is.
fn is_repair(task: &LlmTask, origin: Option<&Origin>) -> bool {
    !is_plan_step(origin)
        && origin.is_some_and(|origin| origin.repair.is_some())
        && task
            .pull_request
            .as_ref()
            .is_some_and(|ask| ask.lessons.is_some())
}

/// How long an ordinary task's result is kept to answer a re-sent request.
const RECENT_RESULTS: Duration = Duration::from_secs(600);

/// The most alerts held for an allowlisted peer that isn't connected, and for how
/// long: they are sent when it connects.
const HELD_ALERTS: usize = 20;
const HOLD_ALERTS_FOR: Duration = Duration::from_secs(24 * 3600);

type TaskKey = (EndpointId, u64);

struct RecentResult {
    task: LlmTask,
    message: Message,
    /// The report that it started over without the work it was handed, or was given back (see
    /// [`ServedTask::refusal`]), sent before `message` each time.
    refusal: Option<Message>,
    at: tokio::time::Instant,
    plan_step: bool,
    /// A lessons repair's round (#2848): kept for its requester as long as [`REPAIR_WAIT`].
    repair: bool,
    /// For a repair's: the reconnect that started the wait for its requester to ask for it again
    /// or name it, and the reconnect it was named on (see [`ServedTask::named`]).
    awaiting_replay: Option<u64>,
    named: Option<u64>,
    /// The model sessions it ran: their logs stay while it waits for its requester.
    sessions: crate::housekeeping::SessionIds,
}

impl RecentResult {
    fn is_recent(&self, step_retention: Duration) -> bool {
        let retention = if self.plan_step {
            step_retention
        } else if self.repair {
            REPAIR_WAIT
        } else {
            RECENT_RESULTS
        };
        self.at.elapsed() < retention
    }
}

enum TaskStop {
    Requested,
    /// Its requester stops it as its step reached its timeout (#4837).
    TimedOut,
    RequesterGone,
    RequesterAbsent,
    NotReplayed,
    Standby,
    /// Upgrade now: its agent installs a release without waiting for its tasks to end.
    Upgrade,
    Shutdown,
}

struct ServedTask {
    /// Keep a stopping task (without its sender) until its result is ready.
    cancel: Option<oneshot::Sender<TaskStop>>,
    plan_step: bool,
    /// A lessons repair's round (#2848): kept through its requester's restart as a plan step
    /// is, for up to [`REPAIR_WAIT`], without being one.
    repair: bool,
    label: Option<String>,
    /// The reconnect that started the wait for the requester to ask again.
    awaiting_replay: Option<u64>,
    /// The reconnect on which the requester named it as a step its kept runs still wait for
    /// (#1991), or as a repair it still waits for (#2848): it waits for it past the grace, up to
    /// [`STEP_NAMED_WAIT`] ([`REPAIR_WAIT`] for a repair).
    named: Option<u64>,
    /// The branch it follows a pull request from, for a pull request step.
    branch: Option<String>,
    /// The model sessions its runs start (see [`crate::housekeeping`]).
    sessions: crate::housekeeping::SessionIds,
    /// The work it holds this agent busy with; a pull request step sets it aside between
    /// its looks at its pull request, so an upgrade can install meanwhile (#2782).
    work: peer_upgrade::WorkSlot,
    /// Why its model works without the checks tool (#2781): each progress it reports says so,
    /// its checks' and commit's too. A pull request step's rounds keep theirs in [`PullAsks`].
    checks_tool: Option<Box<str>>,
    /// The checks that timed out as its pull request opened, left to its CI (#3833), as a
    /// warning: each progress it reports after that says so.
    opening_warning: Option<Box<str>>,
    /// How many files a fan-in's merge left conflicted (#3830): each progress it reports after
    /// that says so.
    conflicts: Option<u32>,
    /// Why it starts over instead of going on from the work it was handed as a patch (#4837):
    /// each progress it reports after that says so.
    patch_refused: Option<Box<str>>,
    /// It never started, and was given back to its requester (#5226).
    withdrawn: bool,
    /// The activity log of the attempt it runs now, or of its pull request step's latest
    /// round's (#2783): each progress it reports carries it.
    log: Option<crate::step_activity::AttemptLog>,
    /// What the machine's sleeps count in while it runs (#4360): its current attempt's, or one
    /// of its own while no attempt runs.
    reporter: crate::llm::ActivityReporter,
    /// What its requester said last is left of its step's `timeout=` (#4664), for a pull request
    /// step's round to end before it.
    time_left: Option<moved_rounds::StepTime>,
}

impl ServedTask {
    /// Its report, as task `task_id`, that it started over without the work it was handed, if it
    /// did, or that it was given back unstarted (#5226): sent with its result, as its requester
    /// may have missed those before (#4837).
    fn refusal(&self, task_id: u64) -> Option<Message> {
        if self.withdrawn {
            let progress = Progress::given_back();
            return Some(Message::TaskProgress { task_id, progress });
        }
        let why = self.patch_refused.as_ref()?;
        let text = format!("the patch it was handed doesn't apply here: {why}");
        let progress = Progress {
            patch_refused: Some(why.clone()),
            ..Progress::new(Phase::Running, &text)
        };
        Some(Message::TaskProgress { task_id, progress })
    }

    fn stop(&mut self, reason: TaskStop) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(reason);
        }
    }
}

/// Shared by all connections: deciding whether to start a task or replay its result
/// must be atomic, since old and new readers may handle the same request at once.
#[derive(Default)]
struct ServedTasks {
    running: HashMap<TaskKey, ServedTask>,
    recent: HashMap<TaskKey, RecentResult>,
    // Only the requester of a currently open pull request step can wake it, or ask it to
    // merge its base in or to start its CI again.
    pulls: HashMap<TaskKey, (crate::pulls::retry::PullRef, Arc<Notify>, Arc<PullAsks>)>,
    // Whether the requester paused a pull request step it runs here (#1035).
    paused_pulls: HashMap<TaskKey, watch::Sender<bool>>,
}

/// What the requester of an open pull request step asked of it, for its next poll.
#[derive(Default)]
struct PullAsks {
    /// Merge the base branch in, though GitHub reports no conflict.
    update: AtomicBool,
    /// Retry or Run CI again, with the offer the boss accepted (#4022).
    action: Mutex<Option<(crate::pulls::reviews::Ask, Option<u64>)>>,
    /// The offer of the last ask the step took up, and of the last one it acted on or said it
    /// can't: each progress it reports says the latter.
    taken: AtomicU64,
    answered: AtomicU64,
    /// Run a review round now on every open thread, the declined ones included (#1388).
    /// `Some` holds that round's grants (empty for an ordinary ask).
    address_reviews: Mutex<Option<Vec<String>>>,
    /// Taken on acquiring the first slot, or returned after cancellation, never both.
    pending_round: Mutex<Option<crate::pulls::RoundRequest>>,
    /// How the sign-in of its rounds' model provider last went, once one failed (#4476): each
    /// progress it reports says so.
    sign_in: Mutex<Option<crate::protocol::RoundSignIn>>,
    /// When the failed sign-in its requester says works again failed (#4476), and whether a
    /// look of the step has taken that in.
    signed_in: Mutex<Option<(u64, bool)>>,
    /// Report only, never permissions: the grants to include in the step's signed output.
    round_grants: Mutex<Vec<String>>,
    /// Whether `round_grants` has those of the rounds before this step moved here or its agent
    /// restarted, as their signed records on the pull request say.
    grants_restored: AtomicBool,
    /// How CI stands on its head as of its last poll: each progress it reports says so (#1399).
    ci: Mutex<Option<crate::protocol::Ci>>,
    /// Includes waiting for the slot for this CI fix.
    fixing_ci: AtomicBool,
    /// Its pull request's head as of its last poll: each progress it reports says so, for the
    /// boss that relays its events (#2803).
    head: Mutex<Option<Box<str>>>,
    /// The repository skills its pull request would make too large once merged, as of its last
    /// poll: each progress it reports says so (#5014).
    skill_sizes: Mutex<Option<Box<str>>>,
    /// The rustc release its CI last reported, in a CI fix or on a head with none left: each
    /// progress it reports says so, for the boss's CI history (#3935).
    ci_rustc: Mutex<Option<Box<str>>>,
    /// Wakes the step's poll for an update or an ask to address reviews.
    wake: Notify,
    /// The review or CI-fix round it runs now, which hands on its work if its requester stops
    /// the step to move it meanwhile (#1600).
    round: Mutex<Option<moved_rounds::RoundHere>>,
    /// That round's last try stopped at a time limit and kept its edits (#4664): they stay here
    /// if the step ends before its next try takes them.
    limited: AtomicBool,
    /// The round the peer the step moved from was in, handed on with the takeover, and that
    /// peer's name (#1600): this step's round on the same head goes on with it.
    handed: Mutex<Option<(String, crate::pulls::MovedRound)>>,
    /// A round merges the base branch in, resolving its conflicts: each progress it reports
    /// says so, as its requester's timeout leaves that time out (#1943).
    merging: AtomicBool,
    /// Why the model of its latest round works, or worked, without the checks tool (#2781):
    /// each progress it reports says so, until a round with the tool.
    checks_tool: Mutex<Option<String>>,
    /// The boss's lessons pull request it repairs (#2816): each round's change is checked
    /// against its lessons before it is pushed.
    lessons: Mutex<Option<crate::pulls::LessonsRepair>>,
    /// Why a round of that repair was refused before it pushed: the step stops with it.
    lessons_stopped: Mutex<Option<String>>,
    /// Why the change its round's model made last was refused for a lesson line rule: the
    /// round's model runs again, told it (#3032).
    lessons_told: Mutex<Option<String>>,
    /// Why an earlier round of that repair was refused and not pushed, as that round's own
    /// comment says (#3188): its rounds' models are told it when the boss sent no refusal.
    lessons_read: Mutex<Option<String>>,
    /// A round of it acted (#3188): it posted its report or its ready comment on the pull
    /// request, or re-ran or started its CI. A lessons repair that ends with none, at the head
    /// the boss verified, whether it waits or is ready, says it acted on nothing.
    acted: AtomicBool,
    /// Whether only someone else's approval is missing, as of its last look (#4783): each
    /// progress it reports says so.
    approval: Mutex<crate::pulls::approval_need::ApprovalReport>,
    /// What its last progress said of that.
    approval_sent: Mutex<crate::pulls::approval_need::ApprovalReport>,
    /// The events its requester's forward hears for it (#2803).
    relay: pull_requests::Relay,
    /// The reviews its requester says the peers it asked posted (#4770).
    peer_reviews: Mutex<Vec<crate::pulls::peer_review::PostedReview>>,
    /// The peers its requester says check the fixes of their own findings (#4770).
    fix_checkers: Mutex<Vec<crate::pulls::peer_review::FixChecker>>,
}

/// The most reviews by peers that a pull request step keeps.
const MAX_PEER_REVIEWS: usize = 200;

impl PullAsks {
    /// Takes in what its requester recorded of its reviewers' reviews: a new one is looked at
    /// now. One it was told before stays, as a requester that restarted may not know it.
    fn hear_peer_reviews(&self, reviews: Vec<crate::pulls::peer_review::PostedReview>) {
        let mut known = self.peer_reviews.lock().unwrap();
        let before = known.len();
        for review in reviews {
            if known.len() < MAX_PEER_REVIEWS && !known.contains(&review) {
                known.push(review);
            }
        }
        if known.len() > before {
            self.wake.notify_one();
        }
    }

    fn peer_reviews(&self) -> Vec<crate::pulls::peer_review::PostedReview> {
        self.peer_reviews.lock().unwrap().clone()
    }

    /// Takes in which peers check the fixes of their own findings, as its requester says now: a
    /// change is looked at now.
    fn hear_fix_checkers(&self, checkers: Vec<crate::pulls::peer_review::FixChecker>) {
        let mut known = self.fix_checkers.lock().unwrap();
        if *known != checkers {
            *known = checkers;
            self.wake.notify_one();
        }
    }

    fn fix_checkers(&self) -> Vec<crate::pulls::peer_review::FixChecker> {
        self.fix_checkers.lock().unwrap().clone()
    }

    /// Takes in Retry or Run CI again for the step's next look. False when the step already
    /// has this ask and hasn't answered it: the boss repeats it until it does.
    fn ask(&self, ask: crate::pulls::reviews::Ask, offer: Option<u64>) -> bool {
        let has = offer.is_some_and(|offer| {
            offer == self.taken.load(Ordering::SeqCst)
                && offer != self.answered.load(Ordering::SeqCst)
        });
        if !has {
            *self.action.lock().unwrap() = Some((ask, offer));
        }
        !has
    }

    /// The step acted on the ask it took up last, or says why it can't.
    fn answer(&self) {
        let taken = self.taken.load(Ordering::SeqCst);
        self.answered.store(taken, Ordering::SeqCst);
    }

    /// Adds what `earlier` says of the grants of the rounds before this step, once.
    fn restore_grants(&self, earlier: impl FnOnce() -> Vec<String>) {
        if self.grants_restored.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut grants = self.round_grants.lock().unwrap();
        let mut all = earlier();
        for grant in grants.drain(..) {
            if !all.contains(&grant) {
                all.push(grant);
            }
        }
        *grants = all;
    }
}

struct TaskRun {
    granted: Option<Access>,
    leftovers: workspace::Leftovers,
    /// The task's place in its requester's usage of this agent's accounts: recorded once it
    /// has run (see [`crate::peer_usage`]).
    counted: Option<crate::peer_usage::Admitted>,
    /// Told the model sessions its runs start, so their logs stay while it runs and while its
    /// result waits for its requester (see [`crate::housekeeping`]).
    sessions: Option<crate::housekeeping::SessionIds>,
    /// The pull request step it is, whose rounds count once toward its requester's hourly
    /// quota (see [`quota::StepKey`]).
    step: Option<quota::StepKey>,
    /// The allowlist entry whose hourly quota it counted toward, and when: none for a round of a
    /// step counted before (see [`Inner::uncount`]).
    in_quota: Option<(EndpointId, Instant)>,
    /// What its worktree hands on of the work it keeps once its requester stops it (#4837).
    left: Arc<crate::worktree::Handover>,
}

/// What a task its requester stopped hands on to it.
#[derive(Debug)]
enum HandedOn {
    /// A pull request step's review or CI-fix round in progress (#1600).
    Round(crate::pulls::MovedRound),
    /// The work its branch keeps (#4837).
    Work(delegation::LeftWork),
}

/// What serving a peer's task produced.
struct Served {
    output: String,
    evidence: Evidence,
    patch: Option<String>,
    /// It did what was asked: every check passed (or the team run passed).
    ok: bool,
    stopped: Option<String>,
    /// The model that did the work, if the provider said (none for a team step).
    model: Option<String>,
    fallback: Option<Fallback>,
    /// The providers whose sign-in failed as it ran (#4476), once one did.
    failed_sign_ins: Option<crate::model_refusals::FailedSignIns>,
    /// What its model runs used, as the provider reported it (all its attempts').
    usage: Option<Usage>,
    /// What each of its model attempts spent its time on (#2470).
    timing: Vec<crate::llm::timing::AttemptTiming>,
    /// Where in `output` its model's own answer is (see [`Delivered::answer`]).
    answer: Option<std::ops::Range<usize>>,
}

struct Inner {
    name: String,
    upgrades: peer_upgrade::Upgrades,
    controls: peer_control::Controls,
    /// How it proves its account and checks peers' (see [`peer_accounts`]).
    accounts: Option<crate::account_proof::AccountChecks>,
    /// The account challenges it sent and when it last checked each peer's account.
    account_checks: Mutex<peer_accounts::Challenges>,
    service: bool,
    endpoint: Endpoint,
    trust: Mutex<TrustStore>,
    /// See [`Agent::trust_edit`].
    trust_edits: Mutex<()>,
    squads: saved_changes::Squads,
    refusals: Mutex<HashMap<EndpointId, Refusals>>,
    peers: Mutex<HashMap<EndpointId, PeerHandle>>,
    /// Peers being dialed, until the connection's handshake ends (see [`Dialing`]).
    dialing: Mutex<HashSet<EndpointId>>,
    /// Connections in their handshake (the hello each way), how many by peer: each is
    /// registered in `peers`, refused or closed once it ends (see [`Handshake`]).
    handshaking: Mutex<HashMap<EndpointId, usize>>,
    events: mpsc::UnboundedSender<Event>,
    private_chat: bool,
    chat_context_profile: Option<crate::profile::Profile>,
    /// The stand-in allowlisted peers ask in peer chat (see [`Inner::ask_standin`]).
    standin: Option<Arc<crate::standin::peers::InChat>>,
    context_serve_timeout: Duration,
    context_slots: Arc<Semaphore>,
    #[cfg(test)]
    context_before_release: Mutex<Option<ContextReleasePause>>,
    /// Its hello leaves out that it runs lead turns, as an older Proofkin's does.
    #[cfg(test)]
    hello_without_lead_turns: AtomicBool,
    next_conn_id: AtomicU64,
    shutdown: watch::Sender<bool>,
    paused: AtomicBool,
    /// Keep the work of this boss's plans off its own machine (see [`Agent::work_off`]).
    work_off: AtomicBool,
    keep_awake: Option<crate::keep_awake::Keeper>,
    workspaces: workspace::Workspaces,
    executor: Option<Arc<dyn Executor>>,
    serve_checks: bool,
    audit: Option<Arc<AuditLog>>,
    shares: Mutex<ShareStore>,
    /// Held while the shared folders are read to become [`Inner::shares`] (see
    /// [`Agent::publish_shares`]).
    publishing: Mutex<()>,
    /// See [`AgentConfig::offers_profile`].
    offers_profile: Option<crate::profile::Profile>,
    repos_path: Option<PathBuf>,
    /// The owner's own besides the allowlist's marks (see [`AgentConfig::own`]).
    owners_own: crate::trust::Own,
    squads_path: Option<PathBuf>,
    /// What other people's peers may do in its linked repositories (see
    /// [`AgentConfig::repo_access`]).
    repo_access: Option<Arc<crate::repo_access::RepoAccess>>,
    /// Whom its tasks' commits are by (see [`AgentConfig::commit_author`]).
    commit_author: Option<Arc<dyn crate::authorship::OwnerAccount>>,
    /// Measures the toolchains of its Cargo folders (see [`Inner::watch_toolchains`]).
    rust_tools: Option<Arc<dyn crate::setup::RustTools + Send + Sync>>,
    toolchains: Mutex<crate::setup::Toolchains>,
    /// Where the other tools its folders' checks need are looked up (see
    /// [`Inner::watch_toolchains`]), and what was last found of them, by folder.
    tool_path: Option<std::ffi::OsString>,
    share_tools: Mutex<BTreeMap<String, Vec<crate::protocol::ShareTool>>>,
    /// See [`AgentConfig::shell_tools`], held while it looks so that what an earlier look found
    /// never replaces what a later one did.
    shell_tools: Option<tokio::sync::Mutex<ShellToolsProbe>>,
    /// Whether it checks them in the sandbox (see [`AgentConfig::tool_check`]).
    checks_tools: bool,
    /// See [`AgentConfig::work_drive`], and why it takes no work while that isn't there.
    work_drive: Option<WorkDrive>,
    drive_away: watch::Sender<Option<work_drive::Away>>,
    /// Held while its tools are measured, so that what an earlier measure found never replaces
    /// what a later one did.
    measuring: tokio::sync::Mutex<()>,
    /// Asks GitHub about its linked repositories (see [`Inner::watch_github_policy`]).
    github_policy: Option<Arc<dyn crate::github_policy::GithubPolicy>>,
    /// What GitHub last answered, by folder: the repository checked, when it was asked, and
    /// the answer.
    repo_checks: Mutex<BTreeMap<String, (String, Instant, crate::github_policy::RepoCheck)>>,
    /// See [`AgentConfig::github_recheck`].
    github_recheck: Duration,
    /// When a connection to a peer was last made: a GitHub check that failed for a moment is
    /// made again then, as the network may be back (see [`Inner::watch_github_policy`]).
    peer_connected: watch::Sender<Option<Instant>>,
    /// Wakes [`Agent::watch_lessons_tended`] when a peer says something else of the lessons
    /// compactions (#4732).
    lessons_heard: Arc<Notify>,
    /// Wakes [`Inner::watch_toolchains`] when the shared folders change.
    shares_changed: Notify,
    owner: Option<String>,
    role: Option<String>,
    /// Its owner's name as people read it, told to peers (see [`Agent::set_display_name`]).
    display_name: Mutex<Option<String>>,
    /// Its providers' models, as now set (see [`Agent::set_models`]).
    models: Mutex<crate::models::Models>,
    /// The models its accounts offer, as last listed (see [`Agent::set_offers`]).
    offers: Mutex<crate::models::Offers>,
    offer_listings: Mutex<OfferListings>,
    /// The models peers' providers refused when sessions of this agent's tasks started there
    /// (#1963), by peer, until each runs the model again: see [`PeerInfo::refusals`].
    model_refusals: Mutex<HashMap<EndpointId, Vec<crate::model_refusals::Refusal>>>,
    /// The work of rounds a failed sign-in stopped here, whose steps then left (#4476).
    rounds_left: Mutex<moved_rounds::RoundsLeft>,
    /// How long placement skips a peer for a model its provider refused (see
    /// [`AgentConfig::model_refusal_wait`]); its profile's setting once it changes.
    model_refusal_wait: Mutex<Duration>,
    /// The tasks it admitted from each requester in the last hour, against its hourly quota
    /// (see [`quota`]).
    task_log: Mutex<HashMap<EndpointId, quota::TaskWindow>>,
    /// The hourly quotas peers give this agent, as it knows them (#2205, see
    /// [`member_quotas`]).
    member_quotas: Mutex<member_quotas::MemberQuotas>,
    pending: Mutex<HashMap<u64, PendingTask>>,
    served: Mutex<ServedTasks>,
    served_finished: Notify,
    /// Wakes its housekeeping when one of its tasks ends (see [`AgentConfig::housekeeping`]).
    housekeeping_due: Notify,
    /// Wakes [`Inner::watch_tools`] when the tools need another check.
    tools_due: Notify,
    /// What its bosses' runs still need of its tasks' branches (#4182).
    heard: branch_needs::Heard,
    /// Its runs going on that resume others, but the web UI's (see
    /// [`Agent::resume_in_progress`]).
    resuming: watch::Sender<branch_needs::Resuming>,
    /// Peers reported via `PeerConnected` and not yet via `PeerDisconnected`.
    announced: Mutex<HashSet<EndpointId>>,
    /// Alerts for allowlisted peers that weren't connected, with when they were
    /// raised; sent when the peer connects (see [`Agent::alert`]).
    held: Mutex<HashMap<EndpointId, VecDeque<(Instant, String)>>>,
    next_task_id: AtomicU64,
    /// Where `next_task_id` is kept (see [`AgentConfig::task_ids`]), and a lock so the
    /// file always ends up with the latest value.
    task_ids: Option<PathBuf>,
    task_ids_write: Mutex<()>,
    pull_retries: Option<crate::profile::Profile>,
    /// See [`AgentConfig::github_events`].
    github_events: Option<crate::github_events::Hub>,
    /// Tasks (and approval requests) left running when this agent stops (see
    /// [`Agent::keep_on_exit`]).
    kept: Mutex<HashSet<u64>>,
    /// A run's steps this agent told their peers to stop, by task id, until each peer answers
    /// that it stopped (see [`Agent::stops_confirmed`], #2620).
    stopping: Mutex<HashMap<u64, delegation::Stopping>>,
    /// What the peers of the stopped tasks this agent waits for hand on of their work, by
    /// task (see [`Agent::watch_left`], #4837).
    left_work: Mutex<HashMap<u64, delegation::LeftWork>>,
    /// Wakes [`Agent::stops_confirmed`] when a peer answers a stop.
    stops: watch::Sender<()>,
    worktrees_dir: PathBuf,
    /// Approval requests waiting for this agent's user, by local id.
    approvals: Mutex<BTreeMap<u64, IncomingApproval>>,
    /// The answers this agent gave to peers' approval requests, by requester and request, and
    /// when: a request sent again, by a requester back from a restart, gets the same answer
    /// (#1800).
    answered: Mutex<HashMap<(EndpointId, u64), (tokio::time::Instant, Message)>>,
    /// Serializes reading and publishing this profile setting to open sign-offs.
    delegate_signoffs: Mutex<watch::Sender<bool>>,
    /// Peers' tasks waiting for a slot and holding one.
    slots: Mutex<Slots>,
    machine: Option<Machine>,
    /// The last hour of each peer's machine, as their agents report it (issue #1112).
    machine_history: Mutex<crate::telemetry::MachineHistory>,
    /// When each peer connected and went away, and the times it is usually away (#1943).
    presence: Arc<crate::presence::PresenceBook>,
    /// What each served task last reported, by (peer, task id): sent again when its
    /// requester asks again after a reconnect.
    last_progress: Mutex<HashMap<(EndpointId, u64), Progress>>,
    team: Option<Arc<crate::team::TeamRunner>>,
    pulls: Option<Arc<dyn crate::pulls::PullRequests>>,
    task_checks: Option<PathBuf>,
    workiq_gateway: Option<Arc<crate::workiq::gateway::Gateway>>,
    task_grace: Duration,
    step_retention: Duration,
    step_replay_grace: Duration,
    step_named_wait: Duration,
    /// The plan steps its kept runs still wait for at each peer, named to the peer as it
    /// connects until a run sends the step again or lets it go (see
    /// [`AgentConfig::kept_steps`]).
    named_steps: Mutex<HashMap<u64, EndpointId>>,
    /// The lessons repair rounds its lessons pull requests still wait for at each peer, named
    /// to the peer as it connects until the boss rejoins them or lets them go (see
    /// [`AgentConfig::kept_repairs`]).
    named_repairs: Mutex<HashMap<u64, EndpointId>>,
    /// When this agent started: a step a kept run sent again that its peer stopped soon after
    /// is sent again (see [`Agent::restarted_within`]).
    started: tokio::time::Instant,
    loopback_only: bool,
    step_task_grace: Duration,
    /// The connection whose loss started each peer's grace. Updated with `peers` locked
    /// first. Grace timers hold this lock through their effects so a reconnect cannot
    /// slip in between checking the lost connection and acting on it.
    left: Mutex<HashMap<EndpointId, Outage>>,
    /// Peers gone on purpose, with their name, until they connect again (see [`Departure`]).
    departed: Mutex<HashMap<EndpointId, (String, Departure)>>,
    memory: Option<Arc<crate::factory::memory::WorkerMemory>>,
    owner_id: Option<EndpointId>,
    deployed: Option<Arc<crate::factory::deploy::Deployed>>,
    publisher: Option<Arc<dyn crate::factory::catalog::Publisher>>,
    /// What each peer was last sent of this agent's catalog.
    catalog_sent: Mutex<HashMap<EndpointId, Vec<crate::protocol::CatalogItem>>>,
    /// What peers publish to this agent, by publisher.
    catalogs: Mutex<BTreeMap<EndpointId, Published>>,
    /// Bundles asked of peers and not received yet, by request id.
    bundles: Mutex<HashMap<u64, BundleWait>>,
    /// Reviews pull requests for peers its owner opts in for (#1127).
    reviewer: Option<Arc<dyn crate::pulls::peer_review::PeerReviewer>>,
    /// Pull request reviews asked of peers and not answered yet, by request id.
    review_waits: Mutex<HashMap<u64, peer_reviews::ReviewWait>>,
    /// The reviews this agent runs, or posted, for peers, by what they review (#1800).
    reviewed: Mutex<HashMap<peer_reviews::ReviewKey, peer_reviews::Reviewed>>,
    /// Pull request approvals asked of peers and not answered yet, by request id.
    approve_waits: Mutex<HashMap<u64, peer_approvals::ApproveWait>>,
    /// See [`AgentConfig::repo_link_profile`].
    repo_link_profile: Option<crate::profile::Profile>,
    /// New repositories asked of peers to link and not answered yet, by request id.
    repo_link_waits: Mutex<HashMap<u64, repo_links::LinkWait>>,
    /// Connect a repository's asks of the owner's own peers not answered yet, by request id.
    repo_connect_waits: Mutex<HashMap<u64, repo_connects::ConnectWait>>,
    /// Approvals peers asked of this agent that wait for its owner, by approval id.
    pull_approvals: Mutex<BTreeMap<u64, peer_approvals::PendingPull>>,
    /// Approvals its plans wait for to share the owner's knowledge beyond its scope (#1551).
    knowledge_asks: Mutex<knowledge_shares::KnowledgeAsks>,
    /// Knowledge of other people's that tasks from their agents carried, waiting for its
    /// owner to keep it or not (#1551).
    received: Mutex<knowledge_shares::ReceivedStore>,
    /// Lessons from plan steps whose bosses haven't taken their answers yet (#4569).
    unaccepted: Mutex<Vec<knowledge_shares::Unaccepted>>,
    /// When it approved a pull request for a peer: (requester, host/owner/repo, Unix ms),
    /// for the hourly limit.
    approved_at: Mutex<Vec<(String, String, u64)>>,
    /// Lead turns sent to peers, and run for them.
    lead: lead::LeadTurns,
    /// What peers' tasks use of its owner's model accounts, and their caps (#1212).
    peer_usage: Option<Arc<crate::peer_usage::UsageBook>>,
    /// See [`AgentConfig::key_profile`].
    key_profile: Option<crate::profile::Profile>,
    /// See [`AgentConfig::key_successors`].
    key_successors: Vec<crate::keys::KeySuccessor>,
    /// The peers that took this agent's successor statements since it started.
    successors_presented: Mutex<HashSet<EndpointId>>,
    /// See [`AgentConfig::recovery`].
    recovery: Option<EndpointId>,
    /// See [`AgentConfig::device`].
    device: crate::device::Facts,
    /// Its wakes of its members' Dev Boxes (see [`AgentConfig::devbox_waker`]).
    wakes: devbox_wakes::Wakes,
    /// Limits the key requests ([`crate::keys::ALPN`]) each key may send.
    key_rate: crate::keys::RateLimit,
    /// What each requester usually delegates, if its owner is warned of the unusual.
    delegation_watch: Option<Mutex<crate::unusual::Watch>>,
}

struct Refusals {
    next_report: tokio::time::Instant,
    pending: u64,
}

struct Outage {
    conn_id: u64,
    /// Dropped on reconnect to end the old outage's timers.
    _end: oneshot::Sender<()>,
}

/// A bundle asked of `peer`, waiting for its answer.
struct BundleWait {
    peer: EndpointId,
    reply: oneshot::Sender<Result<crate::protocol::Bundle, String>>,
}

/// A peer-to-peer agent on an iroh QUIC endpoint. Cheap to clone; all clones
/// share the same node.
#[derive(Clone)]
pub struct Agent {
    inner: Arc<Inner>,
}

type Bound = (Agent, mpsc::UnboundedReceiver<Event>);

impl Agent {
    /// Boxed, as is [`Agent::bind_with_invites`]: the future holds the whole [`AgentConfig`],
    /// which would otherwise be on the stack of every caller that awaits it (#4477).
    pub fn bind(config: AgentConfig) -> BoxFuture<'static, Result<Bound>> {
        Box::pin(Self::bind_accepting(config, None, context::TIMEOUT))
    }

    /// Also listens for single-use machine invites, apart from ordinary peer connections.
    pub fn bind_with_invites(
        config: AgentConfig,
        invites: crate::invite::Acceptor,
    ) -> BoxFuture<'static, Result<Bound>> {
        Box::pin(Self::bind_accepting(
            config,
            Some(invites),
            context::TIMEOUT,
        ))
    }

    async fn bind_accepting(
        mut config: AgentConfig,
        invites: Option<crate::invite::Acceptor>,
        context_serve_timeout: Duration,
    ) -> Result<Bound> {
        let builder = crate::network::endpoint_builder(
            config.network,
            &config.services,
            config.dns_resolver,
        )?;
        let mut alpns = vec![ALPN.to_vec(), crate::keys::ALPN.to_vec()];
        if invites.is_some() {
            alpns.push(crate::invite::ALPN.to_vec());
        }
        let mut builder = builder.secret_key(config.secret_key).alpns(alpns);
        if let Some(addr) = config.bind {
            builder = builder
                .bind_addr(addr)
                .map_err(|e| anyhow!("invalid bind address {addr}: {e}"))?;
        }
        let endpoint = builder.bind().await.context("starting the iroh endpoint")?;
        let pause_profile = config
            .pause_profile
            .as_ref()
            .map(crate::profile::Profile::reload)
            .transpose()?;
        let paused = pause_profile
            .as_ref()
            .is_some_and(|p| p.config.paused || p.config.standby);
        let machine_host = config.machine_host.take();
        let machine = config
            .machine_home
            .as_deref()
            .and_then(|home| match Machine::open(home) {
                Ok(machine) => {
                    // A link to its own machine is none (#2268).
                    let host = machine_host.filter(|link| link.id != machine.id());
                    let machine = machine
                        .with_worktrees(config.worktrees_dir.clone())
                        .with_host(host);
                    // Its reported disk use counts the session logs it cleans (#1614).
                    Some(match &config.housekeeping {
                        Some(profile) => {
                            machine.with_session_logs(crate::housekeeping::session_logs(profile))
                        }
                        None => machine,
                    })
                }
                Err(error) => {
                    eprintln!("could not set up machine load reports: {error:#}");
                    None
                }
            });
        let (events, rx) = mpsc::unbounded_channel();
        let known_own = config.owner_id.into_iter().collect::<Vec<_>>();
        config.trust.upgrade_peer_owners(&config.shares, &known_own);
        // The profile's setting, as its plans' placement goes by it (#1963).
        let model_refusal_wait = config
            .upgrade_profile
            .as_ref()
            .filter(|profile| profile.config.plan_model_refusal_minutes.is_some())
            .map_or(config.model_refusal_wait, |profile| {
                profile.config.model_refusal_wait()
            });
        let away = (config.work_drive.as_ref())
            .and_then(|drive| drive.missing.clone())
            .map(work_drive::Away::new);
        let inner = Arc::new(Inner {
            name: config.name,
            upgrades: peer_upgrade::Upgrades::new(
                config.version,
                config.upgrade_profile,
                config.updater,
            ),
            controls: peer_control::Controls::new(pause_profile.clone()),
            accounts: config.accounts,
            account_checks: Mutex::default(),
            service: config.service,
            endpoint,
            trust: Mutex::new(config.trust),
            trust_edits: Mutex::default(),
            squads: saved_changes::Squads::saved_at(config.squads_path.as_deref()),
            refusals: Mutex::new(HashMap::new()),
            peers: Mutex::new(HashMap::new()),
            dialing: Mutex::new(HashSet::new()),
            handshaking: Mutex::new(HashMap::new()),
            events,
            private_chat: config.private_chat,
            chat_context_profile: config.chat_context_profile,
            standin: config.standin,
            context_serve_timeout,
            context_slots: Arc::new(Semaphore::new(8)),
            #[cfg(test)]
            context_before_release: Mutex::new(None),
            #[cfg(test)]
            hello_without_lead_turns: AtomicBool::new(false),
            next_conn_id: AtomicU64::new(0),
            shutdown: watch::Sender::new(false),
            paused: AtomicBool::new(paused),
            work_off: AtomicBool::new(pause_profile.as_ref().is_some_and(|p| p.config.work_off)),
            keep_awake: config.keep_awake_profile.and_then(|profile| {
                match crate::keep_awake::Keeper::start(profile) {
                    Ok(keeper) => Some(keeper),
                    Err(error) => {
                        eprintln!("could not watch the keep-awake setting: {error}");
                        None
                    }
                }
            }),
            workspaces: {
                let executor = config.executor.clone();
                workspace::Workspaces::new(move || executor.as_ref()?.bridge_pid())
            },
            serve_checks: config.serve_checks || config.executor.is_some() || config.team.is_some(),
            executor: config.executor,
            audit: config.audit,
            shares: Mutex::new(config.shares),
            publishing: Mutex::default(),
            offers_profile: config.offers_profile,
            repos_path: config.repos_path,
            owners_own: config.own,
            squads_path: config.squads_path,
            repo_access: config.repo_access,
            commit_author: config.commit_author,
            rust_tools: config.rust_tools,
            toolchains: Mutex::default(),
            tool_path: config.tool_path,
            share_tools: Mutex::default(),
            shell_tools: config.shell_tools.map(tokio::sync::Mutex::new),
            checks_tools: config.tool_check.is_some(),
            work_drive: config.work_drive,
            drive_away: watch::Sender::new(away.clone()),
            measuring: Default::default(),
            github_policy: config.github_policy,
            repo_checks: Mutex::default(),
            github_recheck: config.github_recheck,
            peer_connected: watch::Sender::new(None),
            lessons_heard: Arc::new(Notify::new()),
            shares_changed: Notify::new(),
            owner: config.owner,
            role: config.role,
            display_name: Mutex::new(config.display_name),
            models: Mutex::new(config.models),
            offers: Mutex::new(crate::models::Offers::new()),
            offer_listings: Mutex::new(OfferListings::default()),
            model_refusals: Mutex::default(),
            rounds_left: Mutex::default(),
            model_refusal_wait: Mutex::new(model_refusal_wait),
            task_log: Mutex::new(HashMap::new()),
            member_quotas: Mutex::default(),
            pending: Mutex::new(HashMap::new()),
            served: Mutex::default(),
            served_finished: Notify::new(),
            housekeeping_due: Notify::new(),
            tools_due: Notify::new(),
            heard: branch_needs::Heard::new(config.housekeeping.clone()),
            resuming: watch::Sender::default(),
            announced: Mutex::new(HashSet::new()),
            held: Mutex::new(HashMap::new()),
            next_task_id: AtomicU64::new(first_task_id(config.task_ids.as_deref())),
            task_ids: config.task_ids,
            task_ids_write: Mutex::new(()),
            pull_retries: config.pull_retries,
            github_events: config.github_events,
            kept: Mutex::new(HashSet::new()),
            stopping: Mutex::new(HashMap::new()),
            left_work: Mutex::new(HashMap::new()),
            stops: watch::Sender::new(()),
            worktrees_dir: config.worktrees_dir,
            approvals: Mutex::new(BTreeMap::new()),
            answered: Mutex::new(HashMap::new()),
            delegate_signoffs: Mutex::new(watch::Sender::new(false)),
            slots: Mutex::new(Slots::default()),
            machine,
            machine_history: Mutex::default(),
            presence: Arc::new(crate::presence::PresenceBook::open(
                config
                    .key_profile
                    .as_ref()
                    .map(crate::profile::Profile::peer_presence_path),
            )),
            last_progress: Mutex::new(HashMap::new()),
            team: config.team,
            pulls: config.pulls,
            task_checks: config.task_checks,
            workiq_gateway: config.workiq_gateway,
            task_grace: config.task_grace,
            step_retention: config.step_retention,
            step_replay_grace: config.step_replay_grace,
            step_named_wait: config.step_named_wait,
            named_steps: Mutex::new(
                config
                    .kept_steps
                    .iter()
                    .map(|(peer, task_id)| (*task_id, *peer))
                    .collect(),
            ),
            named_repairs: Mutex::new(
                config
                    .kept_repairs
                    .iter()
                    .map(|(peer, task_id)| (*task_id, *peer))
                    .collect(),
            ),
            started: tokio::time::Instant::now(),
            loopback_only: config.network == Network::Local
                && config.bind.is_some_and(|addr| addr.ip().is_loopback()),
            step_task_grace: config.step_task_grace,
            left: Mutex::new(HashMap::new()),
            departed: Mutex::new(HashMap::new()),
            memory: config.memory,
            owner_id: config.owner_id,
            deployed: config.deployed,
            publisher: config.publisher,
            catalog_sent: Mutex::new(HashMap::new()),
            catalogs: Mutex::new(BTreeMap::new()),
            bundles: Mutex::new(HashMap::new()),
            reviewer: config.reviewer,
            review_waits: Mutex::new(HashMap::new()),
            reviewed: Mutex::new(HashMap::new()),
            approve_waits: Mutex::new(HashMap::new()),
            repo_link_profile: config.repo_link_profile,
            repo_link_waits: Mutex::new(HashMap::new()),
            repo_connect_waits: Mutex::new(HashMap::new()),
            pull_approvals: Mutex::new(BTreeMap::new()),
            knowledge_asks: Mutex::default(),
            received: Mutex::default(),
            unaccepted: Mutex::default(),
            approved_at: Mutex::new(Vec::new()),
            lead: lead::LeadTurns::default(),
            peer_usage: config.peer_usage,
            key_profile: config.key_profile,
            key_successors: config.key_successors,
            successors_presented: Mutex::new(HashSet::new()),
            recovery: config.recovery,
            device: config.device,
            wakes: devbox_wakes::Wakes::new(config.devbox_waker),
            key_rate: crate::keys::RateLimit::default(),
            delegation_watch: config
                .watch_delegation
                .then(|| Mutex::new(crate::unusual::Watch::default())),
        });
        inner.slots.lock().unwrap().tools.set_drive(away);
        if inner.machine.is_some() {
            tokio::spawn(inner.clone().watch_machine());
        }
        if inner.upgrades.managed() {
            tokio::spawn(inner.clone().watch_peer_upgrades());
        }
        if inner.rust_tools.is_some() || inner.tool_path.is_some() {
            tokio::spawn(inner.clone().watch_toolchains());
        }
        tokio::spawn(inner.clone().watch_work_drive(config.tool_check.clone()));
        if let Some(tools) = config.tool_check {
            tokio::spawn(inner.clone().watch_tools(tools));
        }
        if inner.shell_tools.is_some() {
            tokio::spawn(inner.clone().watch_shell_tools());
        }
        if inner.github_policy.is_some() && inner.repos_path.is_some() {
            tokio::spawn(inner.clone().watch_github_policy());
        }
        if inner.accounts.as_ref().is_some_and(|a| a.lookup.is_some()) {
            tokio::spawn(inner.clone().watch_accounts());
        }
        if inner.repo_access.is_some() {
            tokio::spawn(inner.clone().check_shares_after_upgrade());
        }
        if inner.peer_usage.is_some() {
            tokio::spawn(inner.clone().watch_usage_summary());
        }
        if let Some(profile) = config.housekeeping {
            tokio::spawn(inner.clone().watch_housekeeping(profile));
            tokio::spawn(inner.clone().keep_branch_needs());
        }
        if let Some(profile) = config.branch_needs {
            tokio::spawn(inner.clone().watch_branch_needs(profile));
        }
        // When it is up, and the allowlisted peers that don't connect once it starts (#1943).
        let started = inner.presence.start();
        tokio::spawn(inner.clone().watch_presence(started));
        let agent = Self {
            inner: inner.clone(),
        };
        if let Some(profile) = pause_profile {
            agent.watch_pause(profile);
        }
        tokio::spawn(inner.clone().watch_controls());
        // Keys a successor statement replaced stop working when their grace periods end.
        let retiring: Vec<(EndpointId, u64)> = inner
            .trust
            .lock()
            .unwrap()
            .retiring
            .iter()
            .filter_map(|(old, r)| Some((old.parse().ok()?, r.until)))
            .collect();
        for (old, until) in retiring {
            inner.retire_at(old, until);
        }
        tokio::spawn(accept_loop(inner, invites));
        Ok((agent, rx))
    }

    pub fn name(&self) -> &str {
        &self.inner.name
    }

    pub fn service(&self) -> bool {
        self.inner.service
    }

    /// The factory release this agent runs as a deployed worker, if it runs one.
    pub fn deployed(&self) -> Option<Arc<crate::factory::deploy::Deployed>> {
        self.inner.deployed.clone()
    }

    /// This agent's public key; how peers identify and allowlist it.
    pub fn id(&self) -> EndpointId {
        self.inner.endpoint.id()
    }

    /// A digital worker's boss, identified by configuration, not a peer's claimed name.
    pub fn owner_id(&self) -> Option<EndpointId> {
        self.inner.owner_id
    }

    /// What other people's peers may do in its linked repositories, if it checks (see
    /// [`AgentConfig::repo_access`]).
    pub fn repo_access(&self) -> Option<Arc<crate::repo_access::RepoAccess>> {
        self.inner.repo_access.clone()
    }

    /// Current addresses (relay URL and/or IPs) other agents can dial.
    pub fn addr(&self) -> EndpointAddr {
        self.inner.endpoint.addr()
    }

    /// Waits until the endpoint is reachable through a relay (internet mode).
    pub async fn online(&self, timeout: Duration) -> bool {
        tokio::time::timeout(timeout, self.inner.endpoint.online())
            .await
            .is_ok()
    }

    /// The local model executor, if the agent has one. This never delegates to a peer.
    pub fn local_executor(&self) -> Option<&dyn Executor> {
        self.inner.executor.as_deref()
    }

    /// Providers this agent serves to peers (empty without an executor).
    pub fn capabilities(&self) -> Vec<Provider> {
        self.inner.capabilities()
    }

    /// What its machine had left when it last read it, if it reads it.
    pub fn machine_resources(&self) -> Option<crate::protocol::MachineResources> {
        self.inner
            .slots
            .lock()
            .unwrap()
            .machine
            .as_ref()
            .and_then(|machine| machine.resources.clone())
    }

    /// How far a controlling boss may set each of this agent's limits, from its owner's
    /// `limits` and `ranges`, the default floors from the machine's `resources`.
    pub fn limit_bounds(
        &self,
        limits: &ResourceLimits,
        ranges: &crate::protocol::LimitRanges,
        resources: Option<&crate::protocol::MachineResources>,
    ) -> crate::protocol::Bounds {
        self.inner.limit_bounds(limits, ranges, resources)
    }

    /// From now on its hello leaves out that it runs lead turns, as an older Proofkin's does.
    #[cfg(test)]
    pub(crate) fn hello_like_an_older_proofkin(&self) {
        self.inner
            .hello_without_lead_turns
            .store(true, Ordering::Relaxed);
    }

    /// Folders this agent shares (peers see only those granted to them).
    pub fn shares(&self) -> ShareStore {
        self.inner.shares.lock().unwrap().clone()
    }

    /// Dials an allowlisted peer. Returns once the connection is established;
    /// the handshake completes asynchronously and is reported via [`Event::PeerConnected`].
    /// A peer connected already, or being dialed (until that handshake ends), isn't dialed.
    pub async fn connect(&self, addr: impl Into<EndpointAddr>) -> Result<()> {
        dial(self.inner.clone(), addr.into()).await
    }

    /// Opens a fresh connection to a connected peer (e.g. after a network change).
    /// Tasks in flight either way carry on over whichever connection is kept.
    pub async fn reconnect(&self, peer: EndpointId) -> Result<()> {
        let addr = self
            .inner
            .peers
            .lock()
            .unwrap()
            .get(&peer)
            .map(|p| p.addr.clone())
            .ok_or_else(|| anyhow!("not connected to {}", peer.fmt_short()))?;
        dial_with(self.inner.clone(), addr, true).await
    }

    /// Waits while a peer is reconnecting, up to 10 seconds: one whose connection is in
    /// its handshake, or that dropped moments ago and may be back within the disconnect
    /// grace. A plan checked then ([`Agent::peers`]) sees it, not *not connected*: right
    /// after peers connect, or while a simultaneous dial's duplicate connection is
    /// replaced. Returns at once when none is.
    pub async fn settle_peers(&self) {
        let deadline = Instant::now() + SETTLE_WAIT;
        while self.inner.reconnecting() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Dials every allowlisted peer that isn't connected, now and then every
    /// `interval`, so the mesh heals after restarts and network changes.
    pub fn keep_connected(&self, interval: Duration) {
        let inner = self.inner.clone();
        let restart_boss = inner.upgrades.boss_to_reconnect();
        tokio::spawn(async move {
            let mut shutdown = inner.shutdown.subscribe();
            loop {
                let trusted: Vec<TrustedPeer> = inner.trust.lock().unwrap().peers.clone();
                for peer in trusted {
                    let mut addr = peer.addr();
                    if let Some(boss) = &restart_boss
                        && boss.id == addr.id
                    {
                        addr.addrs.extend(boss.addrs.iter().cloned());
                    }
                    let inner = inner.clone();
                    tokio::spawn(async move {
                        let _ = dial(inner, addr).await;
                    });
                }
                tokio::select! {
                    _ = tokio::time::sleep(interval) => {}
                    _ = shutdown.wait_for(|stopped| *stopped) => return,
                }
            }
        });
    }

    /// The ID of the machine this agent runs on (see [`MachineInfo`]), if it reports one.
    pub fn machine_id(&self) -> Option<String> {
        self.inner
            .machine
            .as_ref()
            .map(|machine| machine.id().to_owned())
    }

    /// The ID of the Windows that hosts this agent in WSL, while an agent connected from there
    /// confirms it (see [`crate::machine_link::confirmed_host`]).
    pub(crate) fn host_machine_id(&self) -> Option<String> {
        let own = self.inner.slots.lock().unwrap().machine.clone()?;
        crate::machine_link::confirmed_host(&self.reported_peers(), &own, &self.id())
    }

    /// Whether its plans keep work off this machine: no squad, `#any` or fallback step goes
    /// to an agent with its machine ID, even when no member elsewhere can run it. Its
    /// profile's setting (`proofkin machine work off`), read again as it changes.
    pub fn work_off(&self) -> bool {
        self.inner.work_off.load(Ordering::Relaxed)
    }

    /// Keeps work off this machine, or lets it run here, until its profile says otherwise.
    pub fn set_work_off(&self, off: bool) {
        self.inner.work_off.store(off, Ordering::Relaxed);
    }

    /// How long a plan step waits for its peer to come back: after a lost connection, or
    /// while it installs an upgrade (#1264).
    pub fn step_task_grace(&self) -> Duration {
        self.inner.step_task_grace
    }

    /// Why peer `name` is gone on purpose, if it is (#1309): removed from the allowlist, or it
    /// said it was stopping. None once it connects again, or once the allowlist has the name
    /// under another key and the removed peer's connection has closed.
    pub fn departure(&self, name: &str) -> Option<Departure> {
        let now = {
            let trust = self.inner.trust.lock().unwrap();
            trust.get_by_name(name).map(|peer| peer.id)
        };
        // Locked in the order `drop_peers` locks them.
        let peers = self.inner.peers.lock().unwrap();
        let departed = self.inner.departed.lock().unwrap();
        departed
            .iter()
            .filter(|(_, (peer, _))| peer == name)
            .find(|(id, (_, departure))| {
                let replaced = now.is_some_and(|now| now != **id);
                !(departure.removed && replaced && !peers.contains_key(*id))
            })
            .map(|(_, (_, departure))| departure.clone())
    }

    /// Whether connected peer `name` answers a stopped task only once its model session stopped,
    /// so that a step may start again there after that answer (#4360). Older peers answer sooner.
    pub(crate) fn confirms_stops(&self, name: &str) -> bool {
        let peers = self.inner.peers.lock().unwrap();
        peers
            .values()
            .any(|peer| peer.name == name && peer.confirms_stops)
    }

    /// Whether a peer named `name` is connected, without waiting: None while the peers are
    /// locked, as what holds them may be stuck.
    pub(crate) fn connected_now(&self, name: &str) -> Option<bool> {
        let peers = self.inner.peers.try_lock().ok()?;
        Some(peers.values().any(|peer| peer.name == name))
    }

    #[cfg(test)]
    pub(crate) fn with_peers_locked(&self, work: impl FnOnce()) {
        let _peers = self.inner.peers.lock().unwrap();
        work();
    }

    pub fn peers(&self) -> Vec<PeerInfo> {
        let mut peers = self.reported_peers();
        // Where each one's hourly quota for this agent stands now (#2205).
        for peer in &mut peers {
            if let Some(load) = &mut peer.load {
                load.quota = self.inner.quota_stand(&peer.id);
            }
        }
        // One machine's reports, its homes' and its WSL guests' (#2268), as one machine, with the
        // least task budget its agents enforce and each peer's own limits (#2408).
        let own = self.inner.slots.lock().unwrap().machine.clone();
        crate::machine_link::merge(&mut peers, own.as_ref());
        peers.sort_by(|a, b| a.name.cmp(&b.name));
        peers
    }

    /// Keeps the machine each connected peer is on now, for when it is offline (#4448), and
    /// has the page show each whose machine changed.
    fn keep_machines(&self) {
        let moved = self.inner.presence.note_machines(|kept| {
            let peers = self.reported_peers();
            let own = self.inner.slots.lock().unwrap().machine.clone();
            crate::machine_link::machines_to_keep(peers, own.as_ref(), kept)
        });
        for id in moved {
            let _ = self.inner.events.send(Event::PeerBusy { id });
        }
    }

    /// The connected peers, each with its machine as it reported it itself.
    fn reported_peers(&self) -> Vec<PeerInfo> {
        let trust = self.inner.trust.lock().unwrap();
        let refusals = self.inner.model_refusals.lock().unwrap();
        let wait = *self.inner.model_refusal_wait.lock().unwrap();
        self.inner
            .peers
            .lock()
            .unwrap()
            .iter()
            .map(|(id, p)| PeerInfo {
                name: p.name.clone(),
                version: p.version.clone(),
                id: *id,
                capabilities: p.capabilities.clone(),
                shares: crate::shares::with_tasks(&p.shares, p.folders.as_ref()),
                owner: p.owner.clone(),
                role: p.role.clone(),
                agent: p.agent.clone(),
                load: p.load,
                paused: trust.get(id).is_some_and(|entry| entry.paused),
                can_control: p.can_control,
                control_scope: p.control_scope,
                availability: p.work_availability(),
                machine: p.machine.clone(),
                models: p.models.clone(),
                offers: p.offers.clone(),
                // Skipped for as long as the boss's setting says now.
                refusals: refusals
                    .get(id)
                    .into_iter()
                    .flatten()
                    .map(|refusal| crate::model_refusals::Refusal {
                        until: refusal.at.saturating_add(wait.as_secs()),
                        ..refusal.clone()
                    })
                    .collect(),
            })
            .collect()
    }

    /// The last hour of each connected peer's machine, by machine ID, oldest first: a machine
    /// with WSL guests counts their tasks and checks too (#2268).
    pub fn machine_history(&self) -> BTreeMap<String, Vec<crate::protocol::MachineSample>> {
        let peers = self.peers();
        let now_ms = crate::check_history::now_ms();
        let mut history = self.inner.machine_history.lock().unwrap().snapshot(now_ms);
        crate::machine_link::join_history(&mut history, &peers);
        history
    }

    /// The times each peer is usually away, as this agent learned them from when it saw them
    /// connect and go away (#1943), by endpoint ID: see [`crate::presence::usual_absences`].
    pub fn usual_absences(&self) -> BTreeMap<String, Vec<crate::presence::UsualAbsence>> {
        self.inner.presence.usual()
    }

    /// Since when peer `id` has been away, as this agent saw it (Unix seconds): also from
    /// before it last started, if the peer hasn't connected since.
    pub(crate) fn away_since(&self, id: &EndpointId) -> Option<u64> {
        self.inner.presence.away_since(&id.to_string())
    }

    /// The machine peer `id` last reported and when it was last connected (#4448), also from
    /// before this agent last started: neither for a peer it never saw connect.
    pub(crate) fn last_seen(&self, id: &EndpointId) -> crate::presence::LastSeen {
        self.inner.presence.last_seen(&id.to_string())
    }

    /// The connected peers with their machines and the last hour of each, for
    /// `proofkin machines` (each check's typical costs are left for the caller to fill in
    /// from the profile's runs).
    pub fn machines_report(&self) -> crate::telemetry::MachinesReport {
        let peers = self.peers();
        let ci = self
            .inner
            .pull_retries
            .as_ref()
            .map(crate::toolchain::CiHistory::for_display)
            .unwrap_or_default();
        let mut history = self.machine_history();
        let ids: HashSet<&str> = peers
            .iter()
            .filter_map(|peer| Some(peer.machine.as_ref()?.id.as_str()))
            .collect();
        history.retain(|id, _| ids.contains(id.as_str()));
        crate::telemetry::MachinesReport {
            peers: peers
                .into_iter()
                .map(|peer| crate::telemetry::MachinePeer {
                    name: peer.name,
                    rust: ci.peer(&peer.shares),
                    version: peer.version,
                    machine: peer.machine,
                    running: peer.load.map_or(0, |load| load.running),
                    slots: peer.load.map_or(0, |load| load.slots),
                    withheld: peer.load.is_some_and(|load| load.machine_withheld),
                    costs: Vec::new(),
                })
                .collect(),
            history,
        }
    }

    /// Plan steps this agent sent `peer` and is still waiting for.
    pub fn pending_steps_to(&self, peer: EndpointId) -> usize {
        self.inner
            .pending
            .lock()
            .unwrap()
            .values()
            .filter(|p| p.peer == peer && p.is_plan_step())
            .count()
    }

    /// Tasks (and approvals) this agent sent `peer` and is still waiting for.
    pub fn pending_to(&self, peer: EndpointId) -> usize {
        self.inner
            .pending
            .lock()
            .unwrap()
            .values()
            .filter(|p| p.peer == peer)
            .count()
    }

    /// What the tasks this agent sent `peer` to work in its folder `folder`, still waiting
    /// for them, are part of (#1286): its own tasks there, by what each is part of.
    pub fn tasks_in_folder(&self, peer: EndpointId, folder: &str) -> Vec<Origin> {
        self.inner
            .pending
            .lock()
            .unwrap()
            .values()
            .filter(|p| p.peer == peer)
            .filter_map(|p| match &p.request {
                Some(Message::TaskRequest { task, origin, .. })
                    if task.share.as_deref() == Some(folder)
                        && task.pull_request.is_none()
                        && task.team.is_none()
                        && !task.question_only =>
                {
                    Some(origin.clone().unwrap_or_default())
                }
                _ => None,
            })
            .collect()
    }

    /// Whether a task this agent runs works in folder `path` itself now, rather than in a
    /// worktree of its own: what is in the folder mustn't change under it, so the boss
    /// doesn't bring a linked repository's clone up to date then (see
    /// [`crate::github::clones`]).
    pub fn works_in(&self, path: &Path) -> bool {
        self.inner.workspaces.in_folder(path)
    }

    /// Closes the connection to `peer` without forgetting it: tasks in flight wait
    /// for it to reconnect according to their grace. For tools and tests.
    pub fn disconnect(&self, peer: EndpointId) -> bool {
        match self.inner.peers.lock().unwrap().get(&peer) {
            Some(handle) => {
                handle.close.notify_one();
                true
            }
            None => false,
        }
    }

    /// First connected peer (by name) that serves `provider`, preferring one not paused, then
    /// one whose sign-in to it hasn't failed, then, for Copilot, one that doesn't say it has no
    /// PowerShell 7 for its models' shell (#4895).
    pub fn find_peer(&self, provider: Provider) -> Option<PeerInfo> {
        let no_shell = |p: &PeerInfo| {
            provider == Provider::Copilot && p.load.is_some_and(|load| load.no_powershell.is_some())
        };
        self.peers()
            .into_iter()
            .filter(|p| p.capabilities.contains(&provider))
            .min_by_key(|p| (p.pause().is_some(), p.signed_out(provider), no_shell(p)))
    }

    /// The current allowlist.
    pub fn trusted(&self) -> TrustStore {
        self.inner.trust.lock().unwrap().clone()
    }

    /// Which repositories its profile's accounts make work repositories, as saved now (#2311,
    /// see [`crate::work_guard::WorkAccounts::or_strict`]). Without a profile, only those on
    /// Azure Repos and GitHub Enterprise hosts are.
    pub fn work_accounts(&self) -> crate::work_guard::WorkAccounts {
        self.inner
            .key_profile
            .as_ref()
            .map(crate::work_guard::WorkAccounts::or_strict)
            .unwrap_or_default()
    }

    /// Replaces the shared folders (e.g. a newly linked repository); connected peers
    /// learn what they may now use right away. Persisting them is up to the caller.
    pub fn set_shares(&self, shares: ShareStore) {
        self.inner.update_slots(|_| {
            *self.inner.shares.lock().unwrap() = shares;
        });
        self.inner.shares_changed.notify_one();
        self.inner.send_shares();
        // Turning approving off declines the approval requests waiting for the owner.
        self.inner.decline_revoked();
    }

    /// Gives the agent the shared folders saved for `profile`, its own, after a change of them.
    /// It takes them as they are saved now, so of two changes at once, the earlier one never
    /// replaces the later one.
    pub fn publish_shares(&self, profile: &crate::profile::Profile) {
        if let Err(e) = self.publish(|| profile.shares(), true) {
            // [`Agent::watch_shares`] tries again.
            eprintln!("could not reload the shared folders: {e:#}");
        }
    }

    /// Reads the shared folders with `load` and gives them to the agent, one at a time; those it
    /// has already only when `always`.
    fn publish(&self, load: impl FnOnce() -> Result<ShareStore>, always: bool) -> Result<()> {
        let _one = self.inner.publishing.lock().unwrap();
        let shares = load()?;
        if always || shares != self.shares() {
            self.set_shares(shares);
        }
        Ok(())
    }

    /// Reloads the shared folders from `path` (the built-in data folder is at `data`)
    /// when the shares or repository links change, checking every `every`.
    pub fn watch_shares(&self, path: PathBuf, data: PathBuf, every: Duration) {
        let agent = self.clone();
        tokio::spawn(async move {
            let mut shutdown = agent.inner.shutdown.subscribe();
            let modified =
                |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
            let versions = || {
                (
                    modified(&path),
                    agent.inner.repos_path.as_deref().and_then(modified),
                )
            };
            let (mut seen, mut reported) = (versions(), None);
            // They may have changed since the agent was given them, before the first look.
            let _ = agent.publish(|| ShareStore::load(&path, data.clone()), false);
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(every) => {}
                    _ = shutdown.wait_for(|stopped| *stopped) => return,
                }
                let now = versions();
                if now == seen {
                    continue;
                }
                match agent.publish(|| ShareStore::load(&path, data.clone()), now.1 != seen.1) {
                    Ok(()) => seen = now,
                    // Tried again next time (a writer may hold the file for a moment).
                    Err(e) if reported != Some(now) => {
                        reported = Some(now);
                        eprintln!("could not reload the shared folders: {e:#}");
                    }
                    Err(_) => {}
                }
            }
        });
    }

    /// Adds or updates an allowlisted peer and dials it. Persisting the allowlist
    /// is up to the caller.
    pub fn allow(&self, peer: TrustedPeer) {
        let (id, addr) = (peer.id, peer.addr());
        self.inner.trust.lock().unwrap().allow(peer);
        // A connected peer learns its new folder grants right away.
        let shares = self.inner.shares_for(&id);
        let reviews = self.inner.reviews_for(&id);
        if let Some(handle) = self.inner.peers.lock().unwrap().get(&id) {
            let _ = handle.tx.send(Message::Shares { shares });
            let _ = handle.tx.send(Message::Reviews { reviews });
        }
        // And what it is published now.
        self.inner.refresh_catalog();
        let inner = self.inner.clone();
        tokio::spawn(async move {
            let _ = dial(inner, addr).await;
        });
    }

    /// Ignores a peer live, with the old keys that still worked as it. Persisting the ignore
    /// is up to the caller.
    pub fn ignore_peer(&self, id: EndpointId) {
        let (ids, name) = {
            let mut trust = self.inner.trust.lock().unwrap();
            let name = trust.get(&id).map(|peer| peer.name.clone());
            let mut ids = trust.retiring_for(&id);
            ids.push(id);
            trust.ignore(id);
            (ids, name)
        };
        self.inner.drop_peers(&ids, name.as_deref());
    }

    /// Drops the allowlisted peer `id` at once (`proofkin peers revoke`): ignores it live,
    /// closing its connections, then tells it so; gives what it answered. Persisting the
    /// ignore is up to the caller.
    pub async fn revoke_peer(&self, id: EndpointId) -> Result<String> {
        let saved = self
            .inner
            .trust
            .lock()
            .unwrap()
            .get(&id)
            .map(|p| (p.id, p.addr()));
        let (id, addr) = saved.unwrap_or_else(|| (id, EndpointAddr::new(id)));
        let addr = match self.inner.peers.lock().unwrap().get(&id) {
            Some(peer) => peer.addr.clone(),
            None => addr,
        };
        {
            // Not between another change's save and its use here.
            let _edit = self.trust_edit();
            self.ignore_peer(id);
        }
        crate::keys::ask(&self.inner.endpoint, addr, &crate::keys::Request::Dropped)
            .await?
            .into_result()
    }

    /// Marks the peer `id` live as another person's peer, or as its owner's own (see
    /// [`TrustStore::set_other_person`]), and sends the load that goes with it. Persisting it
    /// is up to the caller.
    pub fn set_other_person(&self, id: EndpointId, other_person: bool) {
        self.inner
            .trust
            .lock()
            .unwrap()
            .set_other_person(id, other_person);
        self.announce_load();
    }

    /// Shares this machine's readings live with another person's peer `id`, or stops (see
    /// [`TrustStore::set_machine_readings`]), and sends the load that goes with it.
    /// Persisting it is up to the caller.
    pub fn set_machine_readings(&self, id: EndpointId, share: bool) {
        self.inner
            .trust
            .lock()
            .unwrap()
            .set_machine_readings(id, share);
        self.announce_load();
    }

    /// Whether the owner's chat follow-ups to peer `id` carry the turns of their conversation it
    /// answered (#2061, see [`TrustStore::follow_ups_carry_turns`]).
    pub fn follow_ups_carry_turns(&self, id: &EndpointId) -> bool {
        self.inner.trust.lock().unwrap().follow_ups_carry_turns(id)
    }

    /// Lets the owner's chat follow-ups to peer `id` carry the turns it answered, or turns that
    /// off, live (see [`TrustStore::set_follow_ups_carry_turns`]). Persisting it is up to the
    /// caller.
    pub fn set_follow_ups_carry_turns(&self, id: EndpointId, carry: bool) {
        self.inner
            .trust
            .lock()
            .unwrap()
            .set_follow_ups_carry_turns(id, carry);
    }

    fn announce_load(&self) {
        let slots = self.inner.slots.lock().unwrap();
        self.inner.announce_load(&slots);
    }

    /// The warnings of the last day that a requester delegated unusually, newest first
    /// (see [`crate::unusual`]).
    pub fn unusual_delegations(&self) -> Vec<crate::unusual::Warning> {
        self.inner
            .delegation_watch
            .as_ref()
            .map(|watch| watch.lock().unwrap().recent(crate::runs::unix_now()))
            .unwrap_or_default()
    }

    /// Removes a peer (by name or id) from the allowlist and disconnects it. The tasks this
    /// agent gave it are told to stop and fail at once, so a plan's steps there move (#1309).
    /// Returns whether it was on the allowlist.
    pub fn remove_trusted(&self, name_or_id: &str) -> bool {
        let (ids, name) = {
            let mut trust = self.inner.trust.lock().unwrap();
            let matching: Vec<(EndpointId, String)> = trust
                .peers
                .iter()
                .filter(|p| p.name == name_or_id || p.id.to_string() == name_or_id)
                .map(|p| (p.id, p.name.clone()))
                .collect();
            let name = matching.first().map(|(_, name)| name.clone());
            // The old keys that still worked as them go with them.
            let mut all: Vec<EndpointId> = matching
                .iter()
                .flat_map(|(id, _)| trust.retiring_for(id))
                .collect();
            all.extend(matching.iter().map(|(id, _)| *id));
            trust.remove(name_or_id);
            (all, name)
        };
        self.inner.drop_peers(&ids, name.as_deref());
        name.is_some()
    }

    /// The name its owner is read by, told to its peers (see [`AgentConfig::display_name`]).
    pub fn display_name(&self) -> Option<String> {
        self.inner.display_name.lock().unwrap().clone()
    }

    /// Its owner's name as people read it is now `name` (none: they cleared it): tells its
    /// connected peers, which read it from then on (#1890).
    pub fn set_display_name(&self, name: Option<String>) {
        let mut current = self.inner.display_name.lock().unwrap();
        if *current == name {
            return;
        }
        current.clone_from(&name);
        let message = Message::DisplayName { display_name: name };
        for handle in self.inner.peers.lock().unwrap().values() {
            let _ = handle.tx.send(message.clone());
        }
    }

    /// The names connected peers' owners are read by, as each peer said (#1890): by peer,
    /// those that said one.
    pub fn peer_display_names(&self) -> HashMap<EndpointId, String> {
        self.inner
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, p)| Some((*id, p.display_name.clone()?)))
            .collect()
    }

    /// Connected peers that can take a task without fitting an explicit effort.
    pub(crate) fn exact_effort_peers(&self) -> HashSet<EndpointId> {
        self.inner
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, p)| p.exact_effort.then_some(*id))
            .collect()
    }

    /// Connected peers that run turns of this agent's lead sessions.
    pub(crate) fn lead_turn_peers(&self) -> HashSet<EndpointId> {
        self.inner
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, p)| p.lead_turns.then_some(*id))
            .collect()
    }

    /// Connected peers that run their folders' checks on demand.
    pub fn check_run_peers(&self) -> HashSet<EndpointId> {
        self.inner
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, p)| p.check_runs.then_some(*id))
            .collect()
    }

    /// Refuses images with a turn or task for `provider` on `model` (none: the peer's default
    /// for the provider) unless `peer` takes them: it says it does (one too old to say so
    /// can't), and its model does, as it lists it (see [`crate::llm::images::peer_takes`]).
    /// So the boss and the boxes can tell before sending any.
    pub fn takes_images(
        &self,
        peer: EndpointId,
        provider: Provider,
        model: Option<&str>,
    ) -> Result<()> {
        let peers = self.inner.peers.lock().unwrap();
        let handle = peers
            .get(&peer)
            .ok_or_else(|| anyhow!("not connected to {}", peer.fmt_short()))?;
        crate::llm::images::peer_takes(
            &handle.name,
            handle.images,
            &handle.models,
            &handle.offers,
            provider,
            model,
        )
    }

    /// A new id for a task or approval request (see [`Agent::request_approval_as`]).
    pub fn new_task_id(&self) -> u64 {
        self.inner.new_task_id()
    }

    pub(crate) fn sign_evidence(&self, evidence: Evidence, output: &str) -> Evidence {
        evidence.sign(output, self.inner.endpoint.secret_key())
    }

    /// Leaves task (or approval request) `task_id` running when this agent stops,
    /// instead of cancelling it: a plan run waits for it again after a restart (see
    /// [`Agent::rejoin_task`]). Its peer keeps a plan step for up to 24 h without this
    /// agent, or an ordinary task or approval request for the task grace.
    pub fn keep_on_exit(&self, task_id: u64) {
        self.inner.kept.lock().unwrap().insert(task_id);
    }

    /// Leaves task `task_id` running when this agent stops, as [`Agent::keep_on_exit`] does,
    /// and lets this agent restart while it waits for the task (#1800): the plan run that
    /// waits for it keeps it for a restart and takes it up again after one, so a restart
    /// loses nothing of it.
    pub(crate) fn keep_through_restart(&self, task_id: u64) {
        self.keep_on_exit(task_id);
        let work = self
            .inner
            .pending
            .lock()
            .unwrap()
            .get_mut(&task_id)
            .and_then(|task| task.work.take());
        drop(work);
    }

    /// Whether this agent started less than `window` ago: a plan step its kept run sent again
    /// that its peer stopped meanwhile is sent again within it (#1991).
    pub fn restarted_within(&self, window: Duration) -> bool {
        self.inner.started.elapsed() < window
    }

    /// The UI's test clock can run only on a local agent bound to loopback.
    pub(crate) fn loopback_only(&self) -> bool {
        self.inner.loopback_only
    }

    /// Lets go of plan steps this agent named to their peers as its kept runs' (see
    /// [`AgentConfig::kept_steps`]) that no run will send again (#1991), such as the steps of
    /// a run that doesn't go on after the restart: each one's peer, if connected, is told to
    /// stop it, rather than keep it until its wait runs out. Returns the ones it let go of.
    pub fn release_kept_steps(&self, task_ids: &[u64]) -> Vec<u64> {
        self.release_named(&self.inner.named_steps, task_ids)
    }

    /// Lets go of lessons repair rounds this agent named to their workers (see
    /// [`AgentConfig::kept_repairs`]) that its lessons pull requests no longer wait for
    /// (#2848), such as a round that ended while its worker stayed away: each one's worker, if
    /// connected, is told to stop it. Returns the ones it let go of.
    pub fn release_kept_repairs(&self, task_ids: &[u64]) -> Vec<u64> {
        self.release_named(&self.inner.named_repairs, task_ids)
    }

    fn release_named(&self, named: &Mutex<HashMap<u64, EndpointId>>, task_ids: &[u64]) -> Vec<u64> {
        let released: Vec<(u64, EndpointId)> = {
            let mut named = named.lock().unwrap();
            task_ids
                .iter()
                .filter_map(|id| named.remove(id).map(|peer| (*id, peer)))
                .collect()
        };
        if released.is_empty() {
            return Vec::new();
        }
        {
            let mut kept = self.inner.kept.lock().unwrap();
            for (task_id, _) in &released {
                kept.remove(task_id);
            }
        }
        let peers = self.inner.peers.lock().unwrap();
        for (task_id, peer) in &released {
            if let Some(handle) = peers.get(peer) {
                let _ = handle.tx.send(Message::TaskCancel { task_id: *task_id });
            }
        }
        released.into_iter().map(|(task_id, _)| task_id).collect()
    }

    pub(crate) fn report_automatic_merge(&self, text: String) {
        let _ = self.inner.events.send(Event::AutomaticMerge { text });
    }

    /// Says in the activity when GitHub's rate limit for `user`'s token on `host` runs low
    /// or out, once until it resets (see [`crate::github::rate_limit`]).
    pub(crate) fn report_github_rate(&self, host: &str, user: &str) {
        if let Some(text) = crate::github::rate_limit::low_notice(host, user) {
            let _ = self.inner.events.send(Event::GithubRateLow { text });
        }
    }

    /// Audits a merge hold or release and says it in the activity (#1125).
    pub fn report_merge_hold(
        &self,
        profile: &crate::Profile,
        record: &crate::audit::MergeHoldRecord,
    ) {
        crate::audit::AuditLog::new(profile.audit_path()).record_merge_hold(record);
        let _ = self.inner.events.send(Event::MergeHold {
            text: record.text(),
        });
    }

    pub(crate) fn review_wait(
        &self,
        task: u64,
        pull: &crate::pulls::retry::PullRef,
    ) -> Option<crate::pulls::retry::ReviewWait> {
        let pending = self.inner.pending.lock().unwrap();
        let seen = &pending.get(&task)?.pull;
        if seen.handed || seen.pull.as_ref() != Some(pull) {
            return None;
        }
        let (head, threads) = seen.review_wait.as_ref()?;
        Some(crate::pulls::retry::ReviewWait {
            head: head.to_string(),
            threads: threads.clone(),
            decisions: seen.decisions.clone()?,
        })
    }

    /// What the owner's decisions on the pull request step sent as task `task` are recorded
    /// with, while its peer follows `pull`, whether or not it waits for them.
    pub(crate) fn review_decisions(
        &self,
        task: u64,
        pull: &crate::pulls::retry::PullRef,
    ) -> Option<Arc<tokio::sync::Mutex<crate::plan::RunPauses>>> {
        let pending = self.inner.pending.lock().unwrap();
        let seen = &pending.get(&task)?.pull;
        if seen.handed || seen.pull.as_ref() != Some(pull) {
            return None;
        }
        seen.decisions.clone()
    }

    /// Asks the connected peer `peer` (its endpoint ID) to merge the base branch into the
    /// pull request of the step it runs as task `task_id`; false if it isn't connected. Public
    /// for the integration tests, which ask as the boss's merge queue does.
    #[doc(hidden)]
    pub fn ask_pull_update(&self, peer: &str, task_id: u64) -> bool {
        let Ok(id) = peer.parse::<EndpointId>() else {
            return false;
        };
        self.inner
            .peers
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|handle| handle.tx.send(Message::PullUpdate { task_id }).is_ok())
    }

    /// Tells the connected peer `peer` that the sign-in that failed there at `at` works again
    /// (#4476): the round of the pull request step it runs as task `task_id`, which waits for
    /// it, goes on now. False if it isn't connected.
    pub(crate) fn say_signed_in(&self, peer: EndpointId, task_id: u64, at: u64) -> bool {
        let peers = self.inner.peers.lock().unwrap();
        let said = Message::PullSignedIn { task_id, at };
        peers
            .get(&peer)
            .is_some_and(|handle| handle.tx.send(said).is_ok())
    }

    /// Tells the peer that signed `delivered`, a model step's result, that its plan takes the
    /// answer (#4569): what the peer's memory learns from the step waited for that.
    pub(crate) fn accept_answer(&self, delivered: &Delivered) {
        let Some(evidence) = &delivered.evidence else {
            return;
        };
        if !(delivered.ok && delivered.verified) {
            return;
        }
        let Ok(peer) = evidence.signer_id.parse::<EndpointId>() else {
            return;
        };
        if let Some(handle) = self.inner.peers.lock().unwrap().get(&peer) {
            let _ = handle.tx.send(Message::AnswerAccepted {
                task_id: evidence.task_id,
            });
        }
    }

    /// Tells the connected peer named `peer` which reviews of the pull request it follows as
    /// task `task_id` were posted by the peers this agent asked (#4770), and which of them check
    /// the fixes of their findings. False if it isn't connected.
    pub(crate) fn say_peer_reviews(
        &self,
        peer: &str,
        task_id: u64,
        reviews: Vec<crate::pulls::peer_review::PostedReview>,
        checkers: Vec<crate::pulls::peer_review::FixChecker>,
    ) -> bool {
        let peers = self.inner.peers.lock().unwrap();
        let said = Message::PullPeerReviews {
            task_id,
            reviews,
            checkers,
        };
        peers
            .values()
            .find(|handle| handle.name == peer)
            .is_some_and(|handle| handle.tx.send(said).is_ok())
    }

    pub(crate) fn keep_awake(&self) -> Option<&crate::keep_awake::Keeper> {
        self.inner.keep_awake.as_ref()
    }

    /// Tracks a plan from launch through saving its results, even while it waits on peers.
    pub fn plan_in_progress(&self) -> crate::keep_awake::WorkGuard {
        crate::keep_awake::WorkGuard::start(self.keep_awake(), crate::keep_awake::Kind::Plan)
    }

    /// Resolves when this agent stops accepting work, including in its web UI.
    pub(crate) async fn wait_stopped(&self) {
        let mut shutdown = self.inner.shutdown.subscribe();
        let _ = shutdown.wait_for(|stopped| *stopped).await;
    }

    /// Stops accepting peers, closes every connection and the endpoint. Peers learn
    /// first: the tasks this agent gave them are cancelled unless kept for restart,
    /// and those it was running for them stop (reported as not done here, so another
    /// worker may take them).
    pub async fn shutdown(&self) {
        let served = self.inner.stop_serving();
        let said = !self.standby() && self.inner.cancel_delegations_on_shutdown();
        // Served tasks publish their results only after their workspaces are clear.
        self.inner.wait_for_served_tasks().await;
        if self.inner.drains_on_stop() {
            // A restart or going offline, which may have waited for a task's result to be
            // written: its peers receive it all before the connections close (#3219).
            self.inner.drain_connections().await;
        } else if self.standby() || said || served {
            // Let the connections' writers send it before they close.
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        if let Some(keeper) = self.keep_awake() {
            keeper.stop();
        }
        for peer in self.inner.peers.lock().unwrap().values() {
            peer.close.notify_one();
        }
        self.inner.endpoint.close().await;
    }

    /// Says, when called, what a stop of this agent that doesn't end still waits for. It takes
    /// no lock that is held, as what is stuck may hold it, and doesn't keep the agent: its
    /// model programs end only once nothing does, and the process waits for their output.
    pub(crate) fn stops_on(&self) -> impl Fn() -> &'static str + Send + 'static {
        let inner = Arc::downgrade(&self.inner);
        move || {
            let Some(inner) = inner.upgrade() else {
                return "its process";
            };
            let tasks = inner.served.try_lock();
            if tasks.is_ok_and(|served| !served.running.is_empty()) {
                return "its tasks";
            }
            let peers = inner.peers.try_lock();
            if peers.is_ok_and(|peers| !peers.is_empty()) {
                return "its connection";
            }
            "its process"
        }
    }
}

impl Inner {
    /// Folders `peer` may run tasks in, by name and access (only if it may delegate
    /// and this agent serves model tasks, team plans or on-demand checks).
    fn shares_for(&self, peer: &EndpointId) -> Vec<ShareInfo> {
        if !self.serve_checks {
            return Vec::new();
        }
        let squads = self.squads();
        let own = self.own();
        let trust = self.trust.lock().unwrap();
        let Some(p) = trust
            .get(peer)
            .filter(|p| p.can_delegate && !p.shares.is_empty())
        else {
            return Vec::new();
        };
        // The allowlist the one rule of the owner's own reads, with the marks saved now.
        let now = self.trust_now(&trust);
        let mut unread = false;
        let repos = self
            .repos_path
            .as_deref()
            .map(crate::github::RepoStore::load)
            .transpose()
            .unwrap_or_else(|err| {
                eprintln!("could not read the repository links for shared folders: {err:#}");
                unread = true;
                None
            })
            .unwrap_or_default();
        let mut shares = self.shares.lock().unwrap().visible_with_repos(
            &p.shares,
            p.access,
            &repos.repos,
            |server| crate::shares::mcp_usable_by(server, p, &now, &own, &squads),
        );
        // Another person's peer gets a linked repository's folder only as far as its GitHub
        // account may read and write the repository.
        if let Some(access) = &self.repo_access {
            let trust = &now;
            let checks = access.checks();
            let folders = self.shares.lock().unwrap();
            shares.retain_mut(|info| {
                let Some(share) = folders.get(&info.name) else {
                    return true;
                };
                match access.standing(&checks, trust, peer, share, &repos.repos) {
                    crate::repo_access::Standing::Suspended(_) => false,
                    crate::repo_access::Standing::ReadOnly => {
                        let read = p.access.min(Access::ReadOnly);
                        let name = std::slice::from_ref(&info.name);
                        if let Some(capped) = folders
                            .visible_with_repos(name, read, &repos.repos, |server| {
                                crate::shares::mcp_usable_by(server, p, trust, &own, &squads)
                            })
                            .pop()
                        {
                            *info = capped;
                        }
                        info.pull_requests = false;
                        info.pull_request_approval = false;
                        info.pull_request_takeover = false;
                        info.ci_checks.clear();
                        true
                    }
                    crate::repo_access::Standing::Granted
                    | crate::repo_access::Standing::Unchecked => true,
                }
            });
        }
        drop(trust);
        let toolchains = self.toolchains.lock().unwrap();
        let share_tools = self.share_tools.lock().unwrap();
        let repo_checks = self.repo_checks.lock().unwrap();
        let away = self.drive_away.borrow().clone();
        for share in &mut shares {
            share.links_read = !unread;
            share.toolchain = toolchains.get(&share.name).cloned();
            share.tools = share_tools.get(&share.name).cloned().unwrap_or_default();
            if let Some(away) = &away {
                let folders = self.shares.lock().unwrap();
                away.clear(share, folders.get(&share.name).map(|s| s.path.as_path()));
            }
            share.github_check = repo_checks
                .get(&share.name)
                .filter(|(slug, _, _)| {
                    share
                        .repo_parts()
                        .is_some_and(|(_, linked)| linked == slug.as_str())
                })
                .map(|(_, _, check)| check.clone());
        }
        shares
    }

    /// Tells each connected peer the folders it may now use, and the repositories whose pull
    /// requests this agent reviews for it.
    fn send_shares(&self) {
        let ids: Vec<EndpointId> = self.peers.lock().unwrap().keys().copied().collect();
        for id in ids {
            let shares = self.shares_for(&id);
            let reviews = self.reviews_for(&id);
            if let Some(handle) = self.peers.lock().unwrap().get(&id) {
                let _ = handle.tx.send(Message::Shares { shares });
                let _ = handle.tx.send(Message::Reviews { reviews });
            }
        }
    }

    /// The linked repositories (none when this agent keeps no list of them). Unlike
    /// [`Inner::linked_repos`], a list it can't read is an error.
    fn read_linked_repos(&self) -> Result<Vec<crate::github::Repo>> {
        Ok(self
            .repos_path
            .as_deref()
            .map(crate::github::RepoStore::load)
            .transpose()?
            .unwrap_or_default()
            .repos)
    }

    /// The repository `share` is linked to now, for [`Evidence::repo`]: empty for none, and none
    /// when it can't be read.
    fn repo_now(&self, share: &crate::shares::Share) -> Option<String> {
        let repos = self.read_linked_repos().ok()?;
        Some(crate::shares::repo_of(share, &repos).unwrap_or_default())
    }

    /// The owner's own besides the allowlist's marks (see
    /// [`crate::trust::TrustStore::owns`]): as the profile has them now when this agent
    /// checks repository access, else as configured; for a digital worker, with its owner's
    /// agent.
    fn own(&self) -> crate::trust::Own {
        let mut own = self
            .repo_access
            .as_ref()
            .map_or_else(|| self.owners_own.clone(), |access| access.own());
        own.peers.extend(self.owner_id);
        own
    }

    /// The allowlist the one rule of the owner's own reads: `live`, with the marks and proofs
    /// the profile has saved now when this agent checks repository access (another process,
    /// like `proofkin peers own`, may have saved one since; see
    /// [`crate::repo_access::RepoAccess::trust_now`]).
    fn trust_now(&self, live: &TrustStore) -> TrustStore {
        match &self.repo_access {
            Some(access) => access.trust_now(live),
            None => live.clone(),
        }
    }

    /// Whether peer `id` is this agent's owner's own, not another person's: the one rule
    /// [`crate::trust::TrustStore::owns`] tells (#1325).
    fn owns_peer(&self, id: &EndpointId) -> bool {
        let own = self.own();
        let trust = self.trust_now(&self.trust.lock().unwrap());
        trust.owns(&own, id)
    }

    /// Before a task or pull request step from `id` runs in a folder shared with it that
    /// holds a linked repository: unless `id` is the owner's own, checks again that its
    /// GitHub account may still read the repository (and write it, for a pull request step)
    /// when the last check is more than an hour old (see
    /// [`crate::repo_access::RepoAccess::gate`]). A folder the check suspends leaves the
    /// peer's shares, with a feed item that says why.
    async fn check_repo_access(&self, id: &EndpointId, task: &LlmTask) -> Result<()> {
        let Some(access) = &self.repo_access else {
            return Ok(());
        };
        let trust = self.trust_now(&self.trust.lock().unwrap());
        let share_name = task.share.as_deref().unwrap_or(DATA_SHARE);
        // A folder not shared with it is refused when the task is admitted.
        let granted = trust
            .get(id)
            .is_some_and(|p| p.can_delegate && p.shares.iter().any(|s| s == share_name));
        if !granted || trust.owns(&self.own(), id) {
            return Ok(());
        }
        let Some(share) = self.shares.lock().unwrap().get(share_name).cloned() else {
            return Ok(());
        };
        let repos = self
            .read_linked_repos()
            .map_err(|e| anyhow!("{} couldn't read its linked repositories: {e:#}", self.name))?;
        let pull_request = task.pull_request.is_some();
        if let Err(refused) = access.gate(&trust, id, &share, &repos, pull_request).await {
            if let Some(text) = refused.suspended {
                let _ = self.events.send(Event::ShareSuspended { text });
                self.send_shares();
            }
            bail!("{}", refused.reason);
        }
        Ok(())
    }

    /// Once, after the upgrade that brought GitHub access checks: counts as the owner's own
    /// the peers that already had a linked repository's folder and that the owner hadn't
    /// marked as another person's, with a feed item that names them; then checks the folders
    /// already shared with other people's peers that hold a linked repository, and suspends
    /// those that fail with a feed item each (see
    /// [`crate::repo_access::RepoAccess::upgrade`]).
    async fn check_shares_after_upgrade(self: Arc<Self>) {
        let Some(access) = self.repo_access.clone() else {
            return;
        };
        let repos = match self.read_linked_repos() {
            Ok(repos) => repos,
            Err(e) => {
                eprintln!("could not read the linked repositories to check their shares: {e:#}");
                return;
            }
        };
        let trust = access.trust_now(&self.trust.lock().unwrap());
        let shares = self.shares.lock().unwrap().clone();
        match access.upgrade(&trust, &shares, &repos).await {
            Ok(upgraded) => {
                {
                    let _edit = self.trust_edits.lock().unwrap();
                    let mut trust = self.trust.lock().unwrap();
                    for id in access.still_own(&trust, upgraded.own) {
                        trust.set_own(&id, true);
                    }
                }
                // Peers that connected meanwhile learn what the checks left them: a folder
                // kept, suspended, or read-only.
                self.send_shares();
                if let Some(text) = upgraded.counted {
                    let _ = self.events.send(Event::PeersCountedOwn { text });
                }
                for text in upgraded.suspended {
                    let _ = self.events.send(Event::ShareSuspended { text });
                }
            }
            Err(e) => eprintln!("could not check the shared linked repositories: {e:#}"),
        }
    }

    /// Measures the Rust toolchain of each shared folder whose checks run Cargo, and the other
    /// tools its checks need as [`AgentConfig::tool_path`] finds them (#1154): at start, when
    /// the folder's path, checks or worktrees change, and at most every
    /// [`crate::setup::TOOLCHAIN_EVERY`]. Peers learn what changed with their shares.
    async fn watch_toolchains(self: Arc<Self>) {
        if self.rust_tools.is_none() && self.tool_path.is_none() {
            return;
        }
        let mut shutdown = self.shutdown.subscribe();
        loop {
            self.measure_toolchains(false).await;
            tokio::select! {
                _ = tokio::time::sleep(TOOLCHAIN_POLL) => {}
                _ = self.shares_changed.notified() => {}
                _ = shutdown.wait_for(|stopped| *stopped) => return,
            }
        }
    }

    /// Measures those of [`Inner::watch_toolchains`] that are due, or all of them `anew`, as once
    /// the work drive is back (#5056).
    async fn measure_toolchains(&self, anew: bool) {
        let _measuring = self.measuring.lock().await;
        if anew {
            *self.toolchains.lock().unwrap() = Default::default();
        }
        let shares = self.shares.lock().unwrap().shares.clone();
        let due = self.toolchains.lock().unwrap().due(&shares, Instant::now());
        if due.is_empty() {
            return;
        }
        let (rust, path) = (self.rust_tools.clone(), self.tool_path.clone());
        let root = self.worktrees_dir.clone();
        let measured = tokio::task::spawn_blocking(move || {
            due.into_iter()
                .map(|share| {
                    let toolchain = rust
                        .as_ref()
                        .and_then(|rust| crate::setup::share_toolchain(&**rust, &share, &root));
                    let tools = path
                        .as_deref()
                        .map(|path| crate::check_tools::share_tools(&share, path))
                        .unwrap_or_default();
                    (share, toolchain, tools)
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        // Before its peers hear of tools that only went with the drive.
        self.notice_missing_drive().await;
        let now = Instant::now();
        let changed = {
            let mut toolchains = self.toolchains.lock().unwrap();
            let mut share_tools = self.share_tools.lock().unwrap();
            share_tools.retain(|name, _| shares.iter().any(|s| &s.name == name));
            measured
                .into_iter()
                .fold(false, |changed, (share, toolchain, tools)| {
                    let rust_changed = toolchains.record(&share, now, toolchain);
                    let told = share_tools.insert(share.name.clone(), tools.clone());
                    rust_changed || told.unwrap_or_default() != tools || changed
                })
        };
        if changed {
            self.send_shares();
        }
    }

    /// Asks GitHub about each shared folder's linked repository with this agent's account
    /// (access, SAML single sign-on, IP allow list or conditional access, enterprise
    /// boundary): at start, within [`TOOLCHAIN_POLL`] of a folder being linked or shared,
    /// and again every [`GITHUB_CHECK_EVERY`]. Peers learn what changed with their shares,
    /// so they see what to fix before sending it work (#1205). A check that failed for a
    /// moment ([`crate::github_policy::RepoCheck::passing`]) is made again by itself until it
    /// passes: [`Inner::github_recheck`] later, as the check says, and as soon as a peer
    /// connects, as the network may be back. One that failed for signing in, a permission or
    /// a policy waits for a person (#1600).
    async fn watch_github_policy(self: Arc<Self>) {
        let (Some(policy), Some(path)) = (self.github_policy.clone(), self.repos_path.clone())
        else {
            return;
        };
        let mut shutdown = self.shutdown.subscribe();
        let mut connections = self.peer_connected.subscribe();
        loop {
            let connected = *connections.borrow_and_update();
            let repos = crate::github::RepoStore::load(&path)
                .map(|store| store.repos)
                .unwrap_or_default();
            let shares = self.shares.lock().unwrap().shares.clone();
            let linked: Vec<(String, crate::github::Repo)> = shares
                .iter()
                .filter_map(|share| {
                    let repo = repos
                        .iter()
                        .find(|r| r.name == share.name && r.path == share.path)?;
                    Some((share.name.clone(), repo.clone()))
                })
                .collect();
            self.repo_checks
                .lock()
                .unwrap()
                .retain(|name, _| shares.iter().any(|s| &s.name == name));
            let now = Instant::now();
            let mut changed = false;
            for (name, repo) in &linked {
                if self
                    .github_check_due(name, repo, connected)
                    .is_some_and(|due| now < due)
                {
                    continue;
                }
                let asked = Instant::now();
                let mut check = policy.check(repo).await;
                check.again_at_ms = check.passing().map(|_| {
                    let wait =
                        (asked + self.github_recheck).saturating_duration_since(Instant::now());
                    crate::check_history::now_ms() + wait.as_millis() as u64
                });
                let entry = (repo.slug.clone(), asked, check.clone());
                let before = self.repo_checks.lock().unwrap().insert(name.clone(), entry);
                changed |= before.is_none_or(|(slug, _, old)| slug != repo.slug || old != check);
            }
            if changed {
                self.send_shares();
            }
            // It looks again within a minute for folders linked or shared meanwhile, and when
            // a check is due if that is sooner.
            let wake = linked
                .iter()
                .filter_map(|(name, repo)| self.github_check_due(name, repo, connected))
                .fold(Instant::now() + TOOLCHAIN_POLL, Instant::min);
            tokio::select! {
                _ = tokio::time::sleep_until(wake.into()) => {}
                _ = connections.changed() => {}
                _ = shutdown.wait_for(|stopped| *stopped) => return,
            }
        }
    }

    /// When folder `name`'s GitHub check of `repo` is due again: [`GITHUB_CHECK_EVERY`] after
    /// it was asked, or, after a failure that passes in a moment, [`Inner::github_recheck`]
    /// after it or as soon as a peer connected since (`connected`), whichever is first
    /// (#1600). None when it hasn't asked about `repo` for the folder.
    fn github_check_due(
        &self,
        name: &str,
        repo: &crate::github::Repo,
        connected: Option<Instant>,
    ) -> Option<Instant> {
        let checks = self.repo_checks.lock().unwrap();
        let (_, at, check) = checks.get(name).filter(|(slug, ..)| *slug == repo.slug)?;
        if check.again_at_ms.is_none() {
            return Some(*at + GITHUB_CHECK_EVERY);
        }
        let again = *at + self.github_recheck;
        Some(match connected {
            Some(connected) if connected > *at => connected.min(again),
            _ => again,
        })
    }

    /// Tells the owner once a week who used how much of its model accounts (see
    /// [`crate::peer_usage::UsageBook::weekly_summary`]): it looks every hour.
    async fn watch_usage_summary(self: Arc<Self>) {
        let Some(book) = self.peer_usage.clone() else {
            return;
        };
        let mut shutdown = self.shutdown.subscribe();
        loop {
            let (book, today) = (book.clone(), crate::peer_usage::today());
            let summary = tokio::task::spawn_blocking(move || book.weekly_summary(today)).await;
            match summary {
                Ok(Ok(Some(text))) => {
                    let _ = self.events.send(Event::UsageSummary { text });
                }
                Ok(Err(e)) => eprintln!("could not sum up peers' usage of this agent: {e:#}"),
                _ => {}
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(3600)) => {}
                _ = shutdown.wait_for(|stopped| *stopped) => return,
            }
        }
    }

    /// Keeps in its presence book when this agent is up, noting every few minutes that it
    /// still is, and notes the allowlisted peers that haven't connected a little after it
    /// started at `started` as away since then (#1943, see [`crate::presence`]).
    async fn watch_presence(self: Arc<Self>, started: u64) {
        let mut shutdown = self.shutdown.subscribe();
        let grace = Duration::from_secs(crate::presence::CONNECT_GRACE);
        tokio::select! {
            () = tokio::time::sleep(grace) => {}
            _ = shutdown.wait_for(|stopped| *stopped) => return,
        }
        let allowlisted: Vec<EndpointId> = self
            .trust
            .lock()
            .unwrap()
            .peers
            .iter()
            .map(|peer| peer.id)
            .collect();
        {
            // Held while they are noted, so a peer that connects meanwhile ends its outage.
            let announced = self.announced.lock().unwrap();
            let missing: Vec<String> = allowlisted
                .iter()
                .filter(|id| !announced.contains(*id))
                .map(ToString::to_string)
                .collect();
            self.presence.missing(&missing, started);
        }
        let beat = Duration::from_secs(crate::presence::BEAT);
        loop {
            tokio::select! {
                () = tokio::time::sleep(beat) => {
                    // This agent's own report may confirm a guest only after it connected.
                    let inner = self.clone();
                    Agent { inner }.keep_machines();
                    self.presence.beat();
                }
                _ = shutdown.wait_for(|stopped| *stopped) => return,
            }
        }
    }

    fn is_trusted(&self, id: &EndpointId) -> bool {
        self.trust.lock().unwrap().get(id).is_some()
    }

    /// Shows the peer at `addr` the successor statements of this agent's earlier keys,
    /// until it has answered them once since this agent started, so a peer that trusts an
    /// earlier key moves that trust to this one before they connect (see [`crate::keys`]).
    async fn present_successors(&self, addr: &EndpointAddr) {
        if self.key_successors.is_empty()
            || self.successors_presented.lock().unwrap().contains(&addr.id)
        {
            return;
        }
        let request = crate::keys::Request::Successors {
            chain: self.key_successors.clone(),
        };
        // A peer that answers, even to refuse, has seen them; one that can't be reached
        // sees them on a later dial.
        if crate::keys::ask(&self.endpoint, addr.clone(), &request)
            .await
            .is_ok()
        {
            self.successors_presented.lock().unwrap().insert(addr.id);
        }
    }

    /// Closes the connection of the key `old`, which works as its successor until `until`
    /// (Unix seconds), when that grace period ends, unless it is trusted again by then (see
    /// [`TrustStore::get_at`]).
    fn retire_at(self: &Arc<Self>, old: EndpointId, until: u64) {
        let wait = Duration::from_secs(until.saturating_sub(crate::runs::unix_now()));
        let inner = Arc::downgrade(self);
        let mut shutdown = self.shutdown.subscribe();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = shutdown.wait_for(|stopped| *stopped) => return,
                () = tokio::time::sleep(wait) => {}
            }
            let Some(inner) = inner.upgrade() else {
                return;
            };
            if inner.is_trusted(&old) {
                return;
            }
            if let Some(peer) = inner.peers.lock().unwrap().get(&old) {
                peer.close.notify_one();
            }
        });
    }

    /// Applies what a key request from `from` asks (see [`crate::keys::Request`]) to the
    /// saved allowlist and the live one; says what it did, or why it refused.
    fn apply_key_request(
        self: &Arc<Self>,
        from: EndpointId,
        request: crate::keys::Request,
    ) -> Result<String> {
        let now = crate::runs::unix_now();
        // The settings history says which peer's request changed the allowlist.
        let sender = self
            .trust
            .lock()
            .unwrap()
            .get(&from)
            .map(|p| p.name.clone());
        let origin = crate::settings_history::Origin::peer(
            &sender.unwrap_or_else(|| from.fmt_short().to_string()),
        );
        match request {
            crate::keys::Request::Successors { chain } => {
                // Keys this takes off the allowlist close their connections when their grace
                // periods end; keys that already worked as another have their timers.
                let (moved, retired) = self.change_trust(&origin, |trust| {
                    let trusted: Vec<EndpointId> = chain
                        .iter()
                        .map(|s| s.old)
                        .filter(|old| trust.peers.iter().any(|p| p.id == *old))
                        .collect();
                    let moved = trust.apply_successors(&chain, now)?;
                    let retired: Vec<(EndpointId, u64)> = trusted
                        .into_iter()
                        .filter_map(|old| Some((old, trust.retiring.get(&old.to_string())?.until)))
                        .collect();
                    Ok((moved, retired))
                })?;
                let Some(last) = chain.last().filter(|_| !moved.is_empty()) else {
                    return Ok("nothing to move: this allowlist trusts the new key".to_owned());
                };
                for (old, until) in retired {
                    self.retire_at(old, until);
                }
                let old_key = match last.grace_until.saturating_sub(now).div_ceil(3600) {
                    0 => "its old key no longer works".to_owned(),
                    1 => "its old key works for 1 more hour".to_owned(),
                    hours => format!("its old key works for {hours} more hours"),
                };
                let _ = self.events.send(Event::PeerKey {
                    warn: false,
                    text: format!(
                        "{} rotated its key: it now connects as {}, with the same grants; \
                         {old_key}",
                        moved.join(", "),
                        last.new.fmt_short(),
                    ),
                });
                Ok(format!("moved {} to the new key", moved.join(", ")))
            }
            crate::keys::Request::Revoke { revocation } => {
                let dropped =
                    self.change_trust(&origin, |trust| trust.apply_revocation(&revocation, now))?;
                {
                    let peers = self.peers.lock().unwrap();
                    for id in &dropped.ids {
                        if let Some(peer) = peers.get(id) {
                            peer.close.notify_one();
                        }
                    }
                }
                let names = if dropped.names.is_empty() {
                    let ids: Vec<String> = dropped
                        .ids
                        .iter()
                        .map(|id| id.fmt_short().to_string())
                        .collect();
                    ids.join(", ")
                } else {
                    dropped.names.join(", ")
                };
                let _ = self.events.send(Event::PeerKey {
                    warn: true,
                    text: format!(
                        "{names}: its owner revoked its key with their recovery key; it is \
                         off the allowlist and ignored"
                    ),
                });
                Ok(format!("dropped {names}"))
            }
            crate::keys::Request::Dropped => {
                let name = self
                    .trust
                    .lock()
                    .unwrap()
                    .get(&from)
                    .map(|p| p.name.clone());
                let name = name.ok_or_else(|| anyhow!("not on the allowlist"))?;
                let _ = self.events.send(Event::PeerKey {
                    warn: true,
                    text: format!(
                        "{name} dropped this agent from its allowlist: it no longer takes this \
                         agent's connections"
                    ),
                });
                Ok("noted".to_owned())
            }
        }
    }

    /// Makes `change` to the saved allowlist, if this agent has one, and to the live one.
    /// Gives what the live change gave, or the saved one's when only that succeeded (the
    /// live allowlist lacks entries saved while it runs).
    fn change_trust<T>(
        &self,
        origin: &crate::settings_history::Origin,
        change: impl Fn(&mut TrustStore) -> Result<T>,
    ) -> Result<T> {
        let _edit = self.trust_edits.lock().unwrap();
        let saved = self.key_profile.as_ref().map(|profile| {
            profile
                .update_trust_from(origin, &change)
                .map(|(out, _)| out)
        });
        let live = {
            let mut trust = self.trust.lock().unwrap();
            let mut changed = trust.clone();
            let out = change(&mut changed);
            if out.is_ok() {
                *trust = changed;
            }
            out
        };
        match (live, saved) {
            (Ok(out), _) | (Err(_), Some(Ok(out))) => Ok(out),
            (Err(error), _) => Err(error),
        }
    }

    /// Keeps the recovery key an allowlisted peer's hello tells, the first time it tells
    /// one (see [`TrustStore::remember_recovery`]), live and in the saved allowlist.
    fn remember_recovery(&self, id: EndpointId, recovery: EndpointId) {
        if !self.trust.lock().unwrap().remember_recovery(&id, recovery) {
            return;
        }
        if let Some(profile) = self.key_profile.clone() {
            tokio::task::spawn_blocking(move || {
                if let Err(error) = profile.update_trust(|trust| {
                    trust.remember_recovery(&id, recovery);
                    Ok(())
                }) {
                    eprintln!("could not save a peer's recovery key: {error:#}");
                }
            });
        }
    }

    /// Keeps the operating system an allowlisted peer's hello tells, when it changed (see
    /// [`TrustStore::remember_os`]), live and in the saved allowlist (#1781).
    fn remember_os(&self, id: EndpointId, os: &str) {
        if !self.trust.lock().unwrap().remember_os(&id, os) {
            return;
        }
        if let Some(profile) = self.key_profile.clone() {
            let os = os.to_owned();
            tokio::task::spawn_blocking(move || {
                if let Err(error) = profile.update_trust(|trust| {
                    trust.remember_os(&id, &os);
                    Ok(())
                }) {
                    eprintln!("could not save a peer's operating system: {error:#}");
                }
            });
        }
    }

    /// Keeps what an allowlisted peer's hello tells of its machine, when it changed (see
    /// [`TrustStore::remember_device`]), live and in the saved allowlist (#2311, #886).
    fn remember_device(&self, id: EndpointId, facts: crate::device::Facts) {
        if !self
            .trust
            .lock()
            .unwrap()
            .remember_device(&id, facts.clone())
        {
            return;
        }
        if let Some(profile) = self.key_profile.clone() {
            tokio::task::spawn_blocking(move || {
                if let Err(error) = profile.update_trust(|trust| {
                    trust.remember_device(&id, facts);
                    Ok(())
                }) {
                    eprintln!("could not save what a peer told of its machine: {error:#}");
                }
            });
        }
    }

    /// What this agent's hello tells `peer` of its machine (see [`AgentConfig::device`]): its
    /// Dev Box only when `peer` gets its machine's readings (#1214).
    fn device_for(&self, peer: &EndpointId) -> crate::device::Facts {
        let mut facts = self.device.clone();
        if !self.trust.lock().unwrap().shares_machine_readings(peer) {
            facts.devbox = None;
        }
        facts
    }

    /// Warns this agent's owner when the requester `id` (`name`, with its limit of
    /// `per_hour` tasks an hour) delegates unusually: its tasks an hour, or the `access`
    /// they use, well above its usual (see [`crate::unusual`]).
    fn watch_delegation(&self, id: EndpointId, name: &str, access: Access, per_hour: u32) {
        let Some(watch) = &self.delegation_watch else {
            return;
        };
        let now = crate::runs::unix_now();
        let warning = watch
            .lock()
            .unwrap()
            .admitted(id, name, now, access, per_hour);
        if let Some(warning) = warning {
            let _ = self.events.send(Event::UnusualDelegation {
                name: warning.name,
                id,
                text: warning.text,
            });
        }
    }

    fn admit_connection(self: &Arc<Self>, id: EndpointId) -> bool {
        use std::collections::hash_map::Entry;

        let trust = self.trust.lock().unwrap();
        if trust.ignored.contains(&id) {
            return false;
        }
        if trust.get(&id).is_some() {
            return self.standby_admits(&trust, &id);
        }
        match self.refusals.lock().unwrap().entry(id) {
            Entry::Vacant(entry) => {
                entry.insert(Refusals {
                    next_report: tokio::time::Instant::now() + HOUR,
                    pending: 0,
                });
                let _ = self.events.send(Event::PeerRejected { id, count: None });
            }
            Entry::Occupied(mut entry) => {
                let refused = entry.get_mut();
                refused.pending = refused.pending.saturating_add(1);
                if refused.pending == 1 {
                    let deadline = refused.next_report;
                    let inner = Arc::downgrade(self);
                    let mut shutdown = self.shutdown.subscribe();
                    tokio::spawn(async move {
                        tokio::select! {
                            biased;
                            _ = shutdown.wait_for(|stopped| *stopped) => return,
                            () = tokio::time::sleep_until(deadline) => {}
                        }
                        if let Some(inner) = inner.upgrade() {
                            inner.report_refusals(id);
                        }
                    });
                }
            }
        }
        false
    }

    fn report_refusals(&self, id: EndpointId) {
        let trust = self.trust.lock().unwrap();
        let mut refusals = self.refusals.lock().unwrap();
        let Some(refused) = refusals.get_mut(&id) else {
            return;
        };
        let count = std::mem::take(&mut refused.pending);
        if count > 0 && !trust.ignored.contains(&id) && trust.get(&id).is_none() {
            refused.next_report = tokio::time::Instant::now() + HOUR;
            let _ = self.events.send(Event::PeerRejected {
                id,
                count: Some(count),
            });
        }
    }

    /// Sends `msg` to `peer` over its current connection, waiting out a brief
    /// reconnect (e.g. a duplicate connection being replaced).
    async fn deliver(&self, peer: EndpointId, msg: Message) {
        let _ = self.deliver_written(peer, &[msg], None).await;
    }

    /// [`Self::deliver`] for all of `msgs`, in order, over a connection other than `closed`,
    /// with that connection's id and a wait that ends once they have been written and flushed
    /// to it, or it has closed (#3219); none if they weren't sent.
    async fn deliver_written(
        &self,
        peer: EndpointId,
        msgs: &[Message],
        closed: Option<u64>,
    ) -> Option<(u64, oneshot::Receiver<()>)> {
        let deadline = Instant::now() + DISCONNECT_GRACE * 2;
        loop {
            let written = self
                .peers
                .lock()
                .unwrap()
                .get(&peer)
                .filter(|handle| Some(handle.conn_id) != closed)
                .and_then(|handle| Some((handle.conn_id, handle.send_written(msgs)?)));
            if written.is_some() {
                return written;
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// The folderless Work IQ session is only for the worker's authenticated owner.
    fn chat_workiq_gateway(
        &self,
        id: &EndpointId,
    ) -> Option<&Arc<crate::workiq::gateway::Gateway>> {
        if self.owner_id.as_ref() != Some(id) {
            return None;
        }
        self.workiq_gateway
            .as_ref()
            .filter(|gateway| gateway.owner_workiq_enabled())
    }

    /// The owner's squads, for MCP offers that name a `#squad` (none without a squads file).
    fn squads(&self) -> crate::plan::SquadStore {
        self.squads_path
            .as_deref()
            .map(|path| self.squads_at(path))
            .unwrap_or_default()
    }

    /// The GitHub login typed for peer `id`, which is only shown, if it is another person's
    /// peer (see [`Inner::owns_peer`]).
    fn other_person(&self, id: &EndpointId) -> Option<String> {
        if self.owns_peer(id) {
            return None;
        }
        self.trust
            .lock()
            .unwrap()
            .get(id)
            .and_then(|p| p.github.clone())
    }

    /// Who Work IQ results through the gateway are for in a task from `id` (`name` on the
    /// allowlist): its owner's own tasks see what Work IQ allows, a peer its owner granted
    /// `--m365-tools` only its labels. Anyone else is refused, with the grant that would let
    /// it. Another person's peer's calls are audited with their account.
    fn workiq_audience(
        &self,
        id: &EndpointId,
        name: &str,
    ) -> Result<crate::workiq::audit::CallContext> {
        use crate::workiq::audit::{CallContext, Purpose};
        if self.owner.as_deref() == Some(name) {
            return Ok(CallContext::local(Purpose::Gateway));
        }
        let grant = self
            .trust
            .lock()
            .unwrap()
            .get(id)
            .and_then(|p| p.m365.clone());
        match grant {
            Some(grant) if grant.tools => {
                let call = CallContext::peer(name, grant.labels, Purpose::Gateway);
                Ok(call.for_account(self.other_person(id)))
            }
            _ => bail!(
                "{} gives Work IQ (mcp=workiq) only to its owner's own tasks and to peers granted \
                 it, and {name} isn't: its owner can grant it with `proofkin peers allow {name} \
                 --m365 <labels> --m365-tools`",
                self.name
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn local_peer(name: &str) -> AgentConfig {
        let mut config = AgentConfig::new(name, SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config
    }

    pub(super) fn grant(name: &str, id: EndpointId, share: &str) -> TrustedPeer {
        TrustedPeer {
            name: name.into(),
            id,
            addrs: Default::default(),
            can_delegate: true,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: 10,
            access: Access::ReadOnly,
            shares: vec![share.into()],
            m365: None,
            own: false,
            github: None,
            agents: Vec::new(),
        }
    }

    /// The first reads the shared folders as they were before the second's change, and is slow
    /// to give them to the agent.
    #[tokio::test]
    async fn shared_folders_read_before_a_change_never_replace_those_read_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let (agent, _events) = Agent::bind(local_peer("publisher")).await.unwrap();
        let older = ShareStore::with_data(dir.path().join("older"));
        let newer = ShareStore::with_data(dir.path().join("newer"));
        let (read, was_read) = std::sync::mpsc::channel();
        let (done, was_done) = std::sync::mpsc::channel();
        std::thread::scope(|threads| {
            let first = &agent;
            threads.spawn(move || {
                let load = || {
                    read.send(()).unwrap();
                    // As long as the second takes, were it not to wait for this one.
                    let _ = was_done.recv_timeout(Duration::from_millis(300));
                    Ok(older)
                };
                first.publish(load, true).unwrap();
            });
            was_read.recv().unwrap();
            agent.publish(|| Ok(newer.clone()), true).unwrap();
            let _ = done.send(());
        });
        assert_eq!(agent.shares(), newer);
        agent.shutdown().await;
    }
}
