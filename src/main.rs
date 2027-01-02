use std::io::IsTerminal;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{ExitCode, Stdio};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args as ClapArgs, Parser, Subcommand, ValueEnum};
use proofkin::audit::{AuditLog, AuditRecord, Outcome, PauseEvent};
use proofkin::auth::{LoginMethod, ProviderTools};
use proofkin::check_history::{now_ms, progress_line};
use proofkin::llm::policy::tools::{Search, look};
use proofkin::plan::{
    ANY_SQUAD, Choice, Plan, RunCancellation, SquadStore, StepState, run_plan_with,
};
use proofkin::profile::{DEFAULT_GITHUB_HOST, WorkIqChanges};
use proofkin::protocol::ControlState;
use proofkin::trust::{DefaultGrant, SHELL_CONSENT, needs_shell_consent};
use proofkin::upgrade::{GhOnPath, Upgrade, Version, release_token_from_env, try_binary};
use proofkin::workiq::catalog::CatalogType;
use proofkin::{
    Access, Agent, AgentConfig, Event, Executor, ExecutorConfig, LlmTask, Network, Profile,
    Provider, SdkExecutor, TaskContext, Ticket, TrustedPeer,
};

#[path = "main/agent.rs"]
mod agent;
#[path = "main/audit.rs"]
mod audit;
#[path = "main/auth.rs"]
mod auth;
#[path = "main/device.rs"]
mod device;
#[path = "main/github.rs"]
mod github;
#[path = "main/idea.rs"]
mod idea;
#[path = "main/inbox.rs"]
mod inbox;
#[path = "main/kb.rs"]
mod kb;
#[path = "main/mcp.rs"]
mod mcp;
#[path = "main/models.rs"]
mod models;
#[path = "main/network.rs"]
mod network;
#[path = "main/ops.rs"]
mod ops;
#[path = "main/peers.rs"]
mod peers;
#[path = "main/plan.rs"]
mod plan;
#[path = "main/plugins.rs"]
mod plugins;
#[path = "main/release.rs"]
mod release;
#[path = "main/repo.rs"]
mod repo;
#[path = "main/repo_notify.rs"]
mod repo_notify;
#[path = "main/runs.rs"]
mod runs;
#[path = "main/service.rs"]
mod service;
#[path = "main/share.rs"]
mod share;
#[path = "main/skills.rs"]
mod skills;
#[path = "main/spec.rs"]
mod spec;
#[path = "main/squads.rs"]
mod squads;
#[path = "main/standin.rs"]
mod standin;
#[path = "main/tracker.rs"]
mod tracker;
#[path = "main/upgrade.rs"]
mod upgrade;
#[path = "main/web_ui.rs"]
mod web_ui;
#[path = "main/workers.rs"]
mod workers;
#[path = "main/workiq.rs"]
mod workiq;
#[path = "main/worktrees.rs"]
mod worktrees;

use agent::{print_step, run_agent, run_join};
use audit::run_audit;
use auth::{AuthCommand, run_auth};
use github::{GithubCommand, run_github};
use idea::{IdeaCommand, run_idea_command};
use inbox::{InboxCommand, run_inbox};
use kb::{KbCommand, run_kb};
use mcp::{McpCommand, run_mcp};
use models::{ModelsCommand, run_models};
use network::{NetworkCommand, run_network};
use ops::{
    MonitorCommand, OpsCommand, ScheduleCommand, ops_report, run_monitor, run_ops, run_schedule,
    start_monitors, start_schedules,
};
use peers::{PeersCommand, run_peers};
use plan::{PlanCommand, run_plan_command};
use plugins::{PluginCommand, run_plugin};
use release::{ReleaseCommand, run_release};
use repo::{RepoCommand, add_detected_checks, hint_detected_checks, run_repo, try_folder_checks};
use repo_notify::{NotifyArgs, run_notify};
use runs::{PrCommand, RunsCommand, run_pr, run_runs, terminal_lines};
use service::{ServiceCommand, run_service};
use share::{ShareCommand, print_followed, print_restarts, run_share, share_extras};
use skills::{
    AgentCommand, PlaybookCommand, SkillCommand, run_agent_command, run_playbook, run_skill,
};
use spec::{DesignCommand, SpecCommand, run_design, run_spec};
use squads::{ProjectCommand, SquadCommand, run_project, run_squad};
use standin::{StandinCommand, run_standin};
use tracker::{TrackerCommand, run_tracker};
use upgrade::{release_api_base, run_upgrade};
use web_ui::{UiCommand, open_browser, run_connect, run_open, run_ui, saved_ui_port};
use workers::{WorkerCommand, remove_worker, run_worker};
use workiq::{WorkiqCommand, run_workiq};
use worktrees::run_worktrees;

const COMMANDS: &str = "\
commands:
  <text>                                broadcast a chat message
  /ask <provider> [--model <name>] [--effort <level>] [--context max|default] <prompt>  run a task locally (provider: copilot|claude|codex; level: minimal|low|medium|high|xhigh|max; context: the model's largest window, the default, or its normal one)
  /ask-m365 [agent=<id>] <question>     ask Microsoft 365 with your Work IQ sign-in; follow-ups keep the conversation
  /ask-m365 --new                       start a new Microsoft 365 conversation
  /ask-standin <question>               ask your connected peers' stand-ins in chat: each that answers replies to you alone
  /delegate <provider>[@peer[:folder]] [--model <name>] [--effort <level>] [--context max|default] <prompt>  run a task on a peer, in a folder it shares with you (default: data), on a model it allows (default: its default); @#squad: the squad's least busy member that can run it; @#any: the least busy peer on your allowlist that can run it
  /tasks                                list your running tasks
  /cancel <n> [why]                     cancel your running task n (the peer stops it too)
  /plan <file>                          run a plan: steps on peers (@name) or squads (#squad, or #any: any peer on your allowlist), in dependency order
  /runs                                 list saved evidence runs (proofkin runs show <id> for a report)
  /approvals                            list approval requests waiting for you
  /approve <n> [note], /reject <n> <why>  answer approval request n (signed with your key)
  /changes <n> <what>                   ask for changes instead: the work is done again, then you are asked again
  /squads                               list your squads (first #any, built in: every peer on your allowlist) and which members are online
  /peers                                list connected peers, their versions and providers
  /pause                                finish accepted work; take no new work from peers
  /resume                               take new work from peers again
  /ticket                               print this agent's ticket (give it to peers)
  /help                                 show this help
  /quit                                 exit

Run proofkin --upgrade [VERSION] (or --update) to update a release binary in place.

Each agent has its own identity (key) and Copilot/Claude/Codex accounts from its profile
(--profile, default: --name). Peers must allowlist each other's keys:  proofkin peers --help
Sign a profile in to providers:  proofkin auth --help";

/// Proofkin: peer-to-peer agents that prove their work. Runs an agent that runs and
/// delegates LLM coding tasks (with no command), or manages its profile.
#[derive(Parser)]
#[command(version, after_help = COMMANDS, args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
struct Cli {
    /// Install the latest release (or VERSION) in place of this binary, checked against
    /// the release's SHA256SUMS and the attestation of who built it.
    #[arg(long, visible_alias = "update", exclusive = true, num_args = 0..=1, value_name = "VERSION")]
    upgrade: Option<Option<Version>>,
    /// Install VERSION, a release older than this one published before releases were
    /// attested, without checking who built it (still checked against its SHA256SUMS).
    #[arg(long, exclusive = true, value_name = "VERSION")]
    upgrade_unattested: Option<Version>,
    #[command(subcommand)]
    command: Option<Command>,
    #[command(flatten)]
    run: RunArgs,
}

#[derive(Subcommand)]
enum Command {
    /// Serves a task's checks to its model as an MCP tool, over stdio. A worker starts it
    /// for a task that asks for its folder's checks; it isn't meant to be run by hand.
    #[command(hide = true)]
    TaskChecks {
        /// The version of the agent starting it. One of another version is refused, so an
        /// agent never serves its task through another release's binary (#2781).
        #[arg(long, value_name = "VERSION")]
        agent_version: Option<String>,
        /// The task's workspace, where the checks run.
        #[arg(long)]
        dir: PathBuf,
        /// A check, as NAME=COMMAND.
        #[arg(long = "check")]
        checks: Vec<String>,
        /// In a step checked with deps: what the workspace's Cargo manifests were when deps
        /// last ran in the task, or when it started. A check after one changed runs deps first.
        #[arg(long)]
        deps: Option<String>,
        /// What it runs besides the checks: check changed, and tests the model names.
        #[command(flatten)]
        offers: proofkin::checks_mcp::Offers,
        /// The file the task's runs are counted in, with those of its earlier model runs.
        #[arg(long)]
        runs_file: Option<PathBuf>,
        /// The longest a call's runs may take, in seconds, when it is shorter than the
        /// runtime's 30 minutes. Workers don't set it; tests do.
        #[arg(long, value_name = "SECONDS", hide = true)]
        run_timeout: Option<u64>,
    },
    /// Sign agent profiles in/out of Copilot, Claude and Codex (each profile has its own accounts).
    #[command(subcommand)]
    Auth(AuthCommand),
    /// Manage which peers (public keys) a profile's agents talk to and accept tasks from.
    #[command(subcommand)]
    Peers(PeersCommand),
    /// Finish accepted work and stop taking new work from peers.
    Pause {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Take new work from peers again.
    Resume {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Bring this agent online from standby, or resume it if paused.
    Online {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Control work on this machine and whether CI fixes may install Rust here.
    #[command(subcommand)]
    Machine(MachineCommand),
    /// The connected peers' machines: what each has now, the last hour of its processor,
    /// memory and disk use, the work running there, and what each check typically costs
    /// there (asks the running agent).
    Machines {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Run an agent at sign-in and restart it after a failure (this machine only).
    #[command(subcommand)]
    Service(ServiceCommand),
    /// Invite a machine to join, or manage existing invites.
    Invite(proofkin::invite::InviteArgs),
    /// Set up this machine as a worker using an invite from its boss.
    Join(proofkin::join::JoinArgs),
    /// Manage the folders a profile shares with peers for their tasks.
    #[command(subcommand)]
    Share(ShareCommand),
    /// MCP servers (e.g. a browser, a docs or ticket system) a shared folder offers
    /// to peers' tasks: you define them, peers only learn their names.
    #[command(subcommand)]
    Mcp(McpCommand),
    /// Plugins: skills and MCP servers packaged together (GitHub Copilot CLI, Claude
    /// Code or Agent Plugins layouts, or one picked from a marketplace). Importing
    /// runs nothing: you offer a plugin's MCP servers in a folder when you choose.
    #[command(subcommand)]
    Plugin(PluginCommand),
    /// Create digital workers: agents with their own peer identity that run on
    /// their owner's accounts.
    #[command(subcommand)]
    Worker(WorkerCommand),
    /// Work IQ (Microsoft 365 work context): its call usage and budgets.
    #[command(subcommand)]
    Workiq(WorkiqCommand),
    /// Your stand-in: an AI that answers for you in Teams while you are away, labeled as an
    /// AI (docs/stand-in.md). For now, its settings and topics, and trying a question on its
    /// answer rules; nothing answers in Teams yet.
    #[command(subcommand)]
    Standin(StandinCommand),
    /// The Inbox: what people ask you for in Teams, mail, GitHub and Azure Boards, gathered
    /// into requests that wait for you and triaged; only the handlers you configure act on
    /// them. Its requests, its handlers, each connected repository's Inbox settings, and its
    /// daily digest.
    #[command(subcommand)]
    Inbox(InboxCommand),
    /// Group peers into squads that plans can assign steps to. into squads that plans can assign steps to.
    #[command(subcommand)]
    Squad(SquadCommand),
    /// Projects of one or more repositories (an app and its services): their plans are tracked
    /// in one place, and their pull requests merge in the order their changes land.
    #[command(subcommand)]
    Project(ProjectCommand),
    /// Evidence runs: saved plan runs with a verdict per claim and signed evidence.
    #[command(subcommand)]
    Runs(RunsCommand),
    /// Ask a plan's pull request step to try again.
    #[command(subcommand)]
    Pr(PrCommand),
    /// Run a peer folder's checks now, with no model: its tests, lint or end-to-end tests.
    #[command(subcommand)]
    Checks(ChecksCommand),
    /// The knowledge base: what agents learned about your systems (topics, TSGs).
    #[command(subcommand)]
    Kb(KbCommand),
    /// Ready-made plans: bootstrap, discover, sdlc, learn, spec, design, implement-spec, rehearse.
    #[command(subcommand)]
    Playbook(PlaybookCommand),
    /// Skills: instructions agents follow in plan steps (skill=name). Built-in ones
    /// ship with proofkin; a profile's own replace or add to them.
    #[command(subcommand)]
    Skill(SkillCommand),
    /// Agents: roles plan steps take (agent=name), with their instructions, the
    /// skills they follow and the MCP servers they use; a profile's own, or from plugins.
    #[command(subcommand)]
    Agent(AgentCommand),
    /// The agent factory: agents described as blueprints, checked against the profile,
    /// started from a template or drafted by its model from your words.
    #[command(subcommand)]
    Factory(proofkin::factory::cli::FactoryCommand),
    /// Spec-driven development: check a feature's spec, REST API contract and UX
    /// prototype, its design and its review pack (the checks plan steps run as
    /// verify=spec:api,design:threats,...), or import a Spec Kit or OpenSpec spec as a plan.
    #[command(subcommand)]
    Spec(SpecCommand),
    /// Draft plans and change what the boss does when they run.
    #[command(subcommand, visible_alias = "plans")]
    Plan(PlanCommand),
    /// From an idea: a guided flow from your idea to a spec and a runnable prototype, an
    /// architecture and design, and readiness with the implementation, each stage run as
    /// plans and approved by you before the next. Its plans run in the profile's web UI.
    #[command(subcommand, visible_alias = "ideas")]
    Idea(IdeaCommand),
    /// The design package (architecture, ADRs, diagrams, data dictionary, data flows,
    /// threat model, test and operations plans) and the review pack (decks per
    /// audience, customer feedback document).
    #[command(subcommand)]
    Design(DesignCommand),
    /// Sign a profile in to GitHub (an account of the GitHub CLI) for repositories, and mark
    /// its work accounts.
    #[command(subcommand)]
    Github(GithubCommand),
    /// Models: each provider's default model (tasks that name none run on it) and the
    /// models tasks may ask for. Peers learn them when they connect.
    #[command(subcommand)]
    Models(ModelsCommand),
    /// Link GitHub repositories: clone, share with peers, sync, open pull requests.
    #[command(subcommand)]
    Repo(RepoCommand),
    /// Self-hosted relays and lookup (iroh-relay and iroh-dns-server) a profile's agents use
    /// on the internet instead of n0's public ones, so they never contact n0's services.
    #[command(subcommand)]
    Network(NetworkCommand),
    /// Track plan runs on GitHub: an issue per run and a sub-issue per step, on a
    /// GitHub Project's board whose status follows the run.
    #[command(subcommand)]
    Tracker(TrackerCommand),
    /// Releases: automatic release settings, notes on what was merged, and publishing one.
    #[command(subcommand)]
    Release(ReleaseCommand),
    /// Monitors: a folder's check run on a schedule; failures open incidents that
    /// TSGs or the debugging agent try to fix.
    #[command(subcommand)]
    Monitor(MonitorCommand),
    /// Scheduled plans: plans or playbooks the agent runs on its own at set times
    /// (each run is an evidence run).
    #[command(subcommand)]
    Schedule(ScheduleCommand),
    /// Operations: health report and incidents.
    #[command(subcommand)]
    Ops(OpsCommand),
    /// Open a running agent's web UI, or sign out its tabs.
    Open {
        /// Profile of the agent.
        #[arg(long)]
        profile: String,
        /// Print the private link instead of opening a browser.
        #[arg(long)]
        print: bool,
        /// Forget every tab's sign-in, with the link or with GitHub at an allowed host, without
        /// opening a browser.
        #[arg(long, conflicts_with = "print")]
        sign_out: bool,
        /// The address through a host the web UI also answers (proofkin ui hosts), e.g. a
        /// private Dev Tunnel's: https://HOST/ where tabs sign in with GitHub, or the link
        /// https://HOST/#t=… at a host added with --no-github-sign-in.
        #[arg(long, conflicts_with = "sign_out")]
        host: Option<String>,
    },
    /// The web UI: the host names it also answers, e.g. a private Microsoft Dev Tunnel's,
    /// and the GitHub sign-in tabs need there.
    #[command(subcommand)]
    Ui(UiCommand),
    /// Let other agents (VS Code, Claude Code, any MCP or A2A client on this computer)
    /// hand work to this profile's peers: turns it on and shows the token and how to
    /// set up clients. They run tasks and plans on peers, never on this computer.
    #[command(after_help = "\
The running agent serves them with its web UI (--ui): MCP at /mcp (Streamable HTTP;
the 2026-07-28 revision and the initialize-based ones before it), A2A 1.0 at /a2a
with its agent card at /.well-known/agent-card.json. Start the agent with --ui-port
so their address stays the same. The token works only there, never for the web UI.
examples:
  proofkin connect --profile boss
  proofkin connect --profile boss --new      (a new token; the old one stops working)
  proofkin connect --profile boss --off")]
    Connect {
        #[command(flatten)]
        profile: ProfileArg,
        /// Make a new token (the old one stops working).
        #[arg(long)]
        new: bool,
        /// Turn it off: the token stops working.
        #[arg(long, conflicts_with = "new")]
        off: bool,
    },
    /// Manage profiles.
    #[command(subcommand)]
    Profile(ProfileCommand),
    /// Install the Claude/Codex bridge (Node packages) into ~/.proofkin/bridge. On Windows,
    /// first download PowerShell 7, Node.js and Python for models' shells if this machine has none
    /// that will do. Copilot-only agents don't need the bridge. `proofkin setup work-drive
    /// --profile P` puts a profile's work folders where its builds run fast.
    #[command(args_conflicts_with_subcommands = true)]
    Setup {
        #[command(subcommand)]
        command: Option<SetupCommand>,
        /// npm registry/mirror to install from (default: your npm config, usually registry.npmjs.org).
        #[arg(long)]
        registry: Option<String>,
        /// Don't download PowerShell 7, Node.js or Python: only say which this machine lacks.
        #[arg(long)]
        no_tools: bool,
    },
    /// Check this machine for everything agents need (CLIs, bridge, internet relay, profiles),
    /// say for each profile whether it is company-managed and how it knows, and its Dev Box,
    /// and where each profile's work folders are for this OS. With --profile, also the Rust
    /// toolchain of its folders whose checks run Cargo, its self-hosted relays, and GitHub's
    /// answers about its linked repositories (access, SAML single sign-on, IP allow list,
    /// enterprise boundary).
    Doctor {
        #[command(flatten)]
        bridge: BridgeArg,
        /// Also check the Rust toolchain rustup picks for this profile's shared folders and
        /// task worktrees, where their checks run Cargo (version, clippy, rustfmt), its
        /// relays, and whether GitHub lets its account push to its linked repositories; and
        /// check only this profile's work folders (its worktrees, clones and toolchain caches:
        /// on Windows off a Dev Drive, in WSL under /mnt/, on macOS indexed by Spotlight or
        /// backed up by Time Machine, and antivirus's share of the processors during its last
        /// checks).
        #[arg(long)]
        profile: Option<String>,
    },
    /// Get started: from a model sign-in to the first plan on your repository. Shows each
    /// step, done or what's missing, and asks for what's missing in a terminal; with --repo,
    /// links the repository with its checks without questions (for scripts).
    Start {
        #[command(flatten)]
        profile: ProfileArg,
        /// Repository to link without questions: owner/repo, host/owner/repo or an https URL.
        #[arg(long, value_name = "OWNER/REPO")]
        repo: Option<String>,
        /// Folder name peers use (default: the repository name).
        #[arg(long = "as", value_name = "NAME", requires = "repo")]
        name: Option<String>,
        /// A check that proves the work in the repository (repeatable).
        #[arg(long = "check", value_name = "NAME=COMMAND", requires = "repo")]
        checks: Vec<String>,
    },
    /// Show the tasks peers ran on a profile's agents (who, provider, access, outcome), and
    /// what else its audit log keeps, newest at the bottom. Prompts are not stored, only their
    /// SHA-256 and length. Search, filter and page back through the whole log with the flags
    /// below. With --export, send its audit records to a file share, syslog or an HTTPS
    /// endpoint as they're written.
    #[command(after_help = "examples:
  proofkin audit --kind task --by peer --since 7d --profile alice
  proofkin audit --search \"plan 12\" --limit 50 --profile alice
  proofkin audit --kind merge_hold --before 81234 --profile alice    (the page older than one that ended with that cursor)
  proofkin audit --export https://logs.example.com/ingest --header \"Authorization=Bearer KEY\" --profile alice
  proofkin audit --export syslog://logs.example.com:514 --profile alice
  proofkin audit --export \\\\fileserver\\audit\\ --profile alice    (a file per agent in that folder)
  proofkin audit --export off --profile alice    (stop; the enterprise default then applies)")]
    Audit {
        #[command(flatten)]
        profile: ProfileArg,
        #[command(flatten)]
        search: audit::AuditSearch,
        /// Print the raw JSON lines.
        #[arg(long)]
        json: bool,
        /// Send this agent's audit records, as they're written, to SINK: an https:// URL (such
        /// as a log ingestion API; http:// only on this machine), syslog://host[:port] (TCP),
        /// or the absolute path of a file or folder (such as on a file share). Each event
        /// carries this agent's proven account and the requester's. `off` stops it, and the
        /// enterprise default PROOFKIN_AUDIT_SINK applies again.
        #[arg(long, value_name = "SINK", conflicts_with = "json")]
        export: Option<String>,
        /// The header an HTTPS sink needs; its value is kept in the profile's secret store.
        #[arg(long, value_name = "NAME=VALUE", requires = "export")]
        header: Option<String>,
    },
    /// List a profile's numbered task worktrees (whether a task works in each, the space it
    /// and its build caches take, and when a task last used it), its folders' task branches
    /// and the model's session logs, with what they all take and the agent's last cleanup.
    /// With --clean, run the agent's housekeeping now, by your limits (`proofkin agent
    /// limits`), keeping what the running agent's tasks use; add --dry-run to list what it
    /// would remove, and why it keeps each task branch, removing nothing.
    #[command(after_help = "examples:
  proofkin worktrees --profile worker
  proofkin worktrees --clean --dry-run --profile worker
  proofkin worktrees --clean --profile worker")]
    Worktrees {
        #[command(flatten)]
        profile: ProfileArg,
        /// Run the housekeeping now: remove the model's session logs, task branches and build
        /// caches past your limits.
        #[arg(long)]
        clean: bool,
        /// With --clean: list what it would remove, and remove nothing.
        #[arg(long, requires = "clean")]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum ProfileCommand {
    /// Delete a profile: its identity key, stored credentials, allowlist and provider sign-ins.
    Delete {
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Change a profile's setting. `name`: your name, as people should read it, like "Belton
    /// Albert". The stand-in's replies, its default label, its digest and Try it call you by
    /// it. Empty clears it: then they use the display name of your Work IQ account, or else
    /// the profile's name. It doesn't rename the profile. `work-dir`: the folder the profile's
    /// worktrees and clones live in, <folder>/worktrees/<profile> and <folder>/repos/<profile>,
    /// on a Dev Drive say: an absolute path Proofkin can make and write in. It wins over
    /// PROOFKIN_WORK_DIR, which applies to the profiles that set none. Setting it moves the
    /// worktrees and clones there, and their shared folders and linked repositories follow; not
    /// while the profile's agent runs or a task or check works in them. Empty goes back to
    /// PROOFKIN_WORK_DIR, else to the folders next to the profiles folder.
    #[command(after_help = r#"examples:
  proofkin profile set name "Belton Albert" --profile boss
  proofkin profile set name "" --profile boss      (back to your Work IQ display name, or the profile's name)
  proofkin profile set work-dir D:\proofkin --profile worker
  proofkin profile set work-dir "" --profile worker      (back to PROOFKIN_WORK_DIR, or next to the profiles folder)"#)]
    Set {
        #[arg(value_enum)]
        setting: ProfileSetting,
        /// The new value; empty clears it.
        value: String,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

/// A setting `proofkin profile set` changes.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum ProfileSetting {
    /// Your name, as people should read it.
    Name,
    /// The folder the profile's worktrees and clones live in.
    WorkDir,
}

#[derive(Subcommand)]
enum SetupCommand {
    /// Put a profile's work folders (its worktrees, clones and toolchain caches) where its
    /// builds run fast, as `proofkin doctor --profile P` checks them. Windows: on a Dev Drive,
    /// which Defender scans in performance mode; it makes one (a dynamic VHDX, asking where and
    /// how large, and a scheduled task that only mounts it at start-up, asking for elevation
    /// once), points the profile's work folder at it and the caches' variables (CARGO_HOME,
    /// RUSTUP_HOME…) for your account. WSL: onto the distribution's own file system. macOS: out
    /// of Spotlight and Time Machine. Linux: it changes nothing, and says why. It shows each
    /// step and acts only once you agree; not while the profile's agent, a task or a check
    /// runs. Copies go gently (one thread, low priority, pausing while the processors are
    /// busy), are compared with their originals before the originals go, and a setup that
    /// stops goes on where it stopped when run again. It never changes antivirus exclusions.
    #[command(after_help = r#"examples:
  proofkin setup work-drive --profile worker --dry-run      (show the steps, change nothing)
  proofkin setup work-drive --profile worker
  proofkin setup work-drive --profile worker --vhdx D:\dev\work.vhdx --size 200
  proofkin setup work-drive --profile worker --to E:\proofkin      (a Dev Drive you have already)"#)]
    WorkDrive {
        #[command(flatten)]
        profile: ProfileArg,
        /// Show the steps, and change nothing.
        #[arg(long)]
        dry_run: bool,
        /// Windows: the Dev Drive's file, a VHDX (default: %ProgramData%\Proofkin\work-drive.vhdx).
        #[arg(long, value_name = "FILE")]
        vhdx: Option<PathBuf>,
        /// Windows: how large the Dev Drive may grow, in GB (default 100, at least 50).
        #[arg(long, value_name = "GB")]
        size: Option<u64>,
        /// The work folder to move to instead: in WSL, a folder on the distribution's own file
        /// system (default ~/proofkin-work); on Windows, a folder on a Dev Drive you have.
        #[arg(long, value_name = "FOLDER", conflicts_with_all = ["vhdx", "size"])]
        to: Option<PathBuf>,
    },
    /// The steps of `setup work-drive` that need elevation, in the elevated process it starts.
    #[command(hide = true)]
    WorkDriveElevated {
        /// Where it writes what each step said.
        #[arg(long)]
        report: PathBuf,
        /// The steps.
        batch: String,
    },
}

/// On or off.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Switch {
    On,
    Off,
}

#[derive(Subcommand)]
enum MachineCommand {
    /// Allow CI fixes to install CI's Rust toolchain on this worker. Off by default.
    #[command(after_help = "\
examples:
  proofkin machine install-ci-rust on --profile worker
  proofkin machine install-ci-rust off --profile worker")]
    InstallCiRust {
        #[arg(value_enum)]
        setting: Switch,
        #[command(flatten)]
        profile: ProfileArg,
    },
    /// Whether the profile's plans may send work to agents on this machine. With `off`, no
    /// squad, #any or fallback step ever goes to an agent on the boss's own machine, even
    /// when no other member can run it: such a step waits and says why. Steps pinned to a
    /// peer on this machine still run there.
    #[command(after_help = "\
examples:
  proofkin machine work off --profile boss
  proofkin machine work on --profile boss")]
    Work {
        #[arg(value_enum)]
        setting: Switch,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(Subcommand)]
enum ChecksCommand {
    /// Run checks of a peer's folder on that peer now, on its default branch or a pull
    /// request's branch: their output shows as it comes, and the result is kept as an
    /// evidence run (proofkin runs show <id>). Exits 1 if a check fails.
    #[command(after_help = "\
Through the profile's web UI if it is running, else with its agent for the time being:
  proofkin checks run alice:app test lint --profile bob
  proofkin checks run alice:app e2e --branch fix-sign-in --profile bob")]
    Run {
        /// Where: <peer>:<folder>.
        target: String,
        /// The checks to run, by name (the folder's own, or built-in ones).
        #[arg(required = true)]
        checks: Vec<String>,
        /// Run them on this branch (a pull request's), not the folder's default branch.
        #[arg(long)]
        branch: Option<String>,
        /// Seconds to wait for the peer to connect (without a running web UI).
        #[arg(long, default_value_t = 10)]
        wait: u64,
        /// How to reach the peer: over the internet or direct IPs only.
        #[arg(long, value_enum, default_value_t = Network::Internet)]
        network: Network,
        #[command(flatten)]
        profile: ProfileArg,
    },
}

#[derive(ClapArgs)]
struct ProfileArg {
    /// Agent profile (identity) to sign in.
    #[arg(long = "profile", id = "profile")]
    name: String,
}

#[derive(ClapArgs)]
struct BridgeArg {
    /// Node bridge script for the Claude and Codex SDKs (default: PROOFKIN_BRIDGE or the one
    /// `setup` installed).
    #[arg(long)]
    bridge: Option<PathBuf>,
}

impl BridgeArg {
    fn path(&self) -> PathBuf {
        proofkin::setup::resolve_bridge(
            self.bridge
                .clone()
                .or_else(|| proofkin::profile::env_setting_os("BRIDGE").map(PathBuf::from)),
        )
    }
}

#[derive(ClapArgs)]
struct RunArgs {
    /// Agent name shown to peers (required to run an agent).
    #[arg(long)]
    name: Option<String>,
    /// Profile whose provider instances and accounts this agent uses (default: --name).
    #[arg(long)]
    profile: Option<String>,
    /// Owner profile passed by the supervisor that holds this worker's stdin.
    #[arg(long, hide = true)]
    supervised_by: Option<String>,
    /// How to reach peers: over the internet (relays, NAT traversal) or direct IPs only.
    #[arg(long, value_enum, default_value_t = Network::Internet)]
    network: Network,
    /// UDP address to bind (default: any port). Required with --network local.
    #[arg(long)]
    listen: Option<SocketAddr>,
    /// Allowlisted peer to connect to on startup, as a ticket or endpoint id (repeatable).
    /// All allowlisted peers are also dialed automatically.
    #[arg(long = "peer")]
    peers: Vec<String>,
    /// LLM providers to enable on this agent (comma-separated).
    #[arg(long, value_enum, value_delimiter = ',')]
    providers: Vec<Provider>,
    /// Run tasks delegated by peers with the enabled providers.
    #[arg(long)]
    serve: bool,
    /// Folder your own tasks (/ask, "This agent" in the web UI) work in. Peers never
    /// get it: their tasks run only in folders you share (see `proofkin share`).
    #[arg(long, default_value = ".")]
    workspace: PathBuf,
    /// Most your own tasks may do in --workspace: read-only, workspace-write (edit
    /// files) or full (also shell commands). Peers' access is set per peer and folder.
    #[arg(long, value_enum, default_value_t = Access::ReadOnly)]
    access: Access,
    /// Open the web UI (served on 127.0.0.1 unless --ui-listen says otherwise) instead of the
    /// terminal prompt.
    #[arg(long)]
    ui: bool,
    /// Port for the web UI (default: reuse the profile's port; 0 picks a free port).
    #[arg(long, requires = "ui")]
    ui_port: Option<u16>,
    /// IP address the web UI listens on (default 127.0.0.1). Another, such as 0.0.0.0, only
    /// in a container whose port nothing but its reverse proxy reaches: then only requests
    /// from the container itself count as this computer's.
    #[arg(long, requires = "ui", value_name = "IP")]
    ui_listen: Option<std::net::IpAddr>,
    /// Don't open the web UI in the browser automatically.
    #[arg(long, requires = "ui")]
    no_open: bool,
    #[command(flatten)]
    bridge: BridgeArg,
}

#[derive(ClapArgs)]
struct LimitsArgs {
    /// Hold tasks and checks while available memory is under SIZE, such as 4GiB (default:
    /// the larger of a tenth of memory and 2 GiB).
    #[arg(long, value_name = "SIZE", value_parser = proofkin::resources::parse_size)]
    memory_floor: Option<u64>,
    /// Hold tasks and checks while free disk space is under SIZE, such as 20GiB, and remove
    /// idle worktrees' build caches (default: the larger of a tenth of the disk and 10 GiB).
    #[arg(long, value_name = "SIZE", value_parser = proofkin::resources::parse_size)]
    disk_floor: Option<u64>,
    /// Hold checks while the processors are busier than PERCENT over a minute (default: 90).
    #[arg(long, value_name = "PERCENT", value_parser = clap::value_parser!(u32).range(1..=100))]
    cpu_ceiling: Option<u32>,
    /// Run at most N tasks at once on this machine, counting every agent on it (default:
    /// PROOFKIN_MACHINE_TASKS, else each agent's own task slots).
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    machine_tasks: Option<u32>,
    /// Run at most N of the peers' tasks at once on this agent (default: 2).
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    tasks: Option<u32>,
    /// Let at most N tasks wait for a slot; a task past a full queue is refused (default:
    /// 10).
    #[arg(long, value_name = "N")]
    queue: Option<u32>,
    /// Whose plans' priority above normal starts their tasks ahead of other bosses' tasks
    /// waiting for a slot: only your own bosses' (own, the default; another person's boss's
    /// tasks wait as normal among the others'), or every boss's (all).
    #[arg(long, value_name = "WHOSE")]
    honor_priority: Option<proofkin::profile::HonorPriority>,
    /// Go back to the defaults first, then apply the options given.
    #[arg(long)]
    reset: bool,
}

impl LimitsArgs {
    fn change(&self) -> proofkin::protocol::ResourceLimits {
        proofkin::protocol::ResourceLimits {
            memory_floor: self.memory_floor,
            disk_floor: self.disk_floor,
            cpu_ceiling: self.cpu_ceiling,
            machine_tasks: self.machine_tasks,
            tasks: self.tasks,
            queue: self.queue,
        }
    }
}

/// How far a boss that this agent grants control may set each limit. Without one, it may
/// only lower the load: fewer tasks, a shorter queue, higher floors, a lower ceiling.
#[derive(ClapArgs)]
struct LimitRangeArgs {
    /// Let a controlling boss set up to N tasks at once.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    tasks_max: Option<u32>,
    /// Let a controlling boss set a queue of up to N tasks.
    #[arg(long, value_name = "N")]
    queue_max: Option<u32>,
    /// Let a controlling boss set the machine's task budget up to N.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    machine_tasks_max: Option<u32>,
    /// Let a controlling boss set the processor ceiling up to PERCENT.
    #[arg(long, value_name = "PERCENT", value_parser = clap::value_parser!(u32).range(1..=100))]
    cpu_ceiling_max: Option<u32>,
    /// Let a controlling boss set the memory floor down to SIZE, such as 2GiB.
    #[arg(long, value_name = "SIZE", value_parser = proofkin::resources::parse_size)]
    memory_floor_min: Option<u64>,
    /// Let a controlling boss set the disk floor down to SIZE, such as 10GiB.
    #[arg(long, value_name = "SIZE", value_parser = proofkin::resources::parse_size)]
    disk_floor_min: Option<u64>,
    /// Clear the ranges first, so a boss may only lower the load, then apply those given.
    #[arg(long)]
    reset_ranges: bool,
    /// Undo a controlling boss's changes, so your own limits are in effect again.
    #[arg(long)]
    reset_boss: bool,
}

impl LimitRangeArgs {
    fn change(&self) -> proofkin::protocol::LimitRanges {
        proofkin::protocol::LimitRanges {
            tasks_max: self.tasks_max,
            queue_max: self.queue_max,
            machine_tasks_max: self.machine_tasks_max,
            cpu_ceiling_max: self.cpu_ceiling_max,
            memory_floor_min: self.memory_floor_min,
            disk_floor_min: self.disk_floor_min,
        }
    }
}

/// How long this agent keeps what its tasks leave, and how large it lets a worktree's build
/// caches grow: yours alone to set, which no boss changes.
#[derive(ClapArgs)]
struct HousekeepingArgs {
    /// Remove the model's session logs once older than DAYS (default: 7).
    #[arg(long, value_name = "DAYS", value_parser = clap::value_parser!(u32).range(1..=365))]
    keep_session_logs: Option<u32>,
    /// Delete a task branch whose work isn't needed DAYS after its task ended (default: 14);
    /// unfinished work stays on its branch as long.
    #[arg(long, value_name = "DAYS", value_parser = clap::value_parser!(u32).range(1..=365))]
    keep_task_branches: Option<u32>,
    /// Remove an idle worktree's build caches once unused for HOURS (default: 48).
    #[arg(long, value_name = "HOURS", value_parser = clap::value_parser!(u32).range(1..=8760))]
    keep_idle_caches: Option<u32>,
    /// Clear a worktree's largest build tree before its next task once its build caches pass
    /// SIZE, such as 40GiB (default: 40 GiB; at least 1 GiB).
    #[arg(long, value_name = "SIZE", value_parser = proofkin::resources::parse_size)]
    cache_cap: Option<u64>,
}

impl HousekeepingArgs {
    fn change(&self) -> proofkin::housekeeping::Limits {
        proofkin::housekeeping::Limits {
            session_days: self.keep_session_logs,
            branch_days: self.keep_task_branches,
            idle_cache_hours: self.keep_idle_caches,
            cache_cap: self.cache_cap,
        }
    }
}

#[tokio::main]
async fn main() -> Result<ExitCode> {
    // Clap's code for the whole command tree and the frame that holds every command's future
    // each take much of a debug build's stack on Windows: they don't run on top of each other.
    let cli = Cli::parse();
    Box::pin(dispatch(cli)).await
}

async fn dispatch(cli: Cli) -> Result<ExitCode> {
    proofkin::resources::hold_work_for_resources();
    proofkin::work_folders::antivirus::watch_checks();
    if let Some(version) = cli.upgrade {
        run_upgrade(version, false).await?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(version) = cli.upgrade_unattested {
        run_upgrade(Some(version), true).await?;
        return Ok(ExitCode::SUCCESS);
    }
    match cli.command {
        Some(Command::Auth(command)) => run_auth(command).await,
        Some(Command::Peers(command)) => run_peers(command).await,
        Some(Command::Pause { profile }) => {
            Profile::open(&profile.name)?.set_paused(true)?;
            println!("Paused {}: it takes no new work from peers", profile.name);
            Ok(())
        }
        Some(Command::Resume { profile }) => {
            Profile::open(&profile.name)?.set_paused(false)?;
            println!("Resumed {}: it can take new work from peers", profile.name);
            Ok(())
        }
        Some(Command::Online { profile }) => {
            Profile::open(&profile.name)?.set_paused(false)?;
            println!("{} is set to online", profile.name);
            Ok(())
        }
        Some(Command::Machines { profile }) => {
            use proofkin::check_history::{CheckHistory, now_ms};
            let profile = Profile::open(&profile.name)?;
            let mut report = Agent::request_running_machines(&profile).await?;
            let history = CheckHistory::load(&profile.runs_dir(), proofkin::runs::unix_now());
            for peer in &mut report.peers {
                peer.costs = history.costs(&peer.name);
            }
            print!("{}", proofkin::telemetry::machines_text(&report, now_ms()));
            Ok(())
        }
        Some(Command::Machine(MachineCommand::InstallCiRust { setting, profile })) => {
            let enabled = setting == Switch::On;
            Profile::open(&profile.name)?.set_install_ci_rust(enabled)?;
            let permission = if enabled { "may" } else { "may not" };
            println!(
                "CI fixes on {} {permission} install CI's Rust toolchain",
                profile.name
            );
            Ok(())
        }
        Some(Command::Machine(MachineCommand::Work { setting, profile })) => {
            let off = setting == Switch::Off;
            Profile::open(&profile.name)?.set_work_off(off)?;
            if off {
                println!(
                    "{}'s plans keep work off this machine: squad, #any and fallback steps \
                     never go to an agent here, except pull request steps whose branch is here",
                    profile.name
                );
            } else {
                println!(
                    "{}'s plans may send work to agents on this machine",
                    profile.name
                );
            }
            Ok(())
        }
        Some(Command::Service(command)) => run_service(command).await,
        Some(Command::Invite(args)) => args.run(),
        Some(Command::Join(args)) => run_join(args).await,
        Some(Command::Share(command)) => run_share(command).await,
        Some(Command::Mcp(command)) => run_mcp(command).await,
        Some(Command::Plugin(command)) => run_plugin(command).await,
        Some(Command::Worker(command)) => run_worker(command).await,
        Some(Command::Workiq(command)) => run_workiq(command).await,
        Some(Command::Standin(command)) => run_standin(command).await,
        Some(Command::Inbox(command)) => run_inbox(command),
        Some(Command::Squad(command)) => run_squad(command).await,
        Some(Command::Project(command)) => run_project(command),
        Some(Command::Runs(command)) => run_runs(command).await,
        Some(Command::Pr(command)) => run_pr(command).await,
        Some(Command::Checks(ChecksCommand::Run {
            target,
            checks,
            branch,
            wait,
            network,
            profile,
        })) => {
            let profile = Profile::open(&profile.name)?;
            let run = proofkin::check_run::CliRun {
                target,
                checks,
                branch,
                wait,
                network,
            };
            if !proofkin::check_run::run_cli(&profile, run).await? {
                return Ok(ExitCode::FAILURE);
            }
            Ok(())
        }
        Some(Command::Kb(command)) => run_kb(command).await,
        Some(Command::Playbook(command)) => run_playbook(command),
        Some(Command::Skill(command)) => run_skill(command),
        Some(Command::Agent(command)) => run_agent_command(command).await,
        Some(Command::Factory(command)) => proofkin::factory::cli::run(command).await,
        Some(Command::Spec(command)) => run_spec(command).await,
        Some(Command::Plan(command)) => run_plan_command(command).await,
        Some(Command::Idea(command)) => run_idea_command(command).await,
        Some(Command::Design(command)) => run_design(command),
        Some(Command::Github(command)) => run_github(command).await,
        Some(Command::Models(command)) => run_models(command).await,
        Some(Command::Repo(command)) => run_repo(command).await,
        Some(Command::Network(command)) => run_network(command),
        Some(Command::Tracker(command)) => run_tracker(command).await,
        Some(Command::Release(command)) => run_release(command).await,
        Some(Command::Monitor(command)) => run_monitor(command),
        Some(Command::Schedule(command)) => run_schedule(command).await,
        Some(Command::Ops(command)) => run_ops(command),
        Some(Command::Open {
            profile,
            print,
            sign_out,
            host,
        }) => run_open(&profile, print, sign_out, host).await,
        Some(Command::Ui(command)) => run_ui(command).await,
        Some(Command::Connect { profile, new, off }) => run_connect(&profile.name, new, off),
        Some(Command::Profile(ProfileCommand::Delete { profile })) => {
            let profile = Profile::open(&profile.name)?;
            let name = profile.name.clone();
            if profile.is_running() {
                bail!("profile '{name}' is running; stop its agent first");
            }
            if profile.config.owner.is_some() {
                remove_worker(&name).await?;
                return Ok(ExitCode::SUCCESS);
            }
            profile.delete()?;
            println!("profile '{name}' deleted");
            Ok(())
        }
        Some(Command::Profile(ProfileCommand::Set {
            setting: ProfileSetting::Name,
            value,
            profile,
        })) => {
            let profile = Profile::open(&profile.name)?;
            let set = profile.set_display_name(&value)?;
            let profile = profile.reload()?;
            let name = &profile.name;
            match set {
                Some(set) => println!(
                    "profile '{name}': your name is {set:?}; the stand-in calls you that in its \
                     replies, its label, its digest and Try it"
                ),
                None => {
                    let from = match profile.workiq_name() {
                        Some(_) => "the display name of your Work IQ account",
                        None => "the profile's name",
                    };
                    println!(
                        "profile '{name}': your name is cleared; the stand-in calls you {:?}, \
                         {from}",
                        profile.display_name()
                    );
                }
            }
            Ok(())
        }
        Some(Command::Profile(ProfileCommand::Set {
            setting: ProfileSetting::WorkDir,
            value,
            profile,
        })) => {
            let profile = Profile::open(&profile.name)?;
            if !profile.exists()? {
                bail!("there is no profile '{}'", profile.name);
            }
            let value = value.trim();
            let dir = (!value.is_empty()).then(|| PathBuf::from(value));
            let change = proofkin::work_dir::set(&profile, dir.as_deref())?;
            for line in change.lines() {
                println!("{line}");
            }
            Ok(())
        }
        Some(Command::Setup {
            command:
                Some(SetupCommand::WorkDrive {
                    profile,
                    dry_run,
                    vhdx,
                    size,
                    to,
                }),
            ..
        }) => {
            let profile = Profile::open(&profile.name)?;
            if !profile.exists()? {
                bail!("there is no profile '{}'", profile.name);
            }
            let options = proofkin::work_drive::Options {
                dry_run,
                vhdx,
                size_gb: size,
                to,
            };
            proofkin::work_drive::run(&profile, &options)?;
            Ok(())
        }
        Some(Command::Setup {
            command: Some(SetupCommand::WorkDriveElevated { report, batch }),
            ..
        }) => {
            if !proofkin::work_drive::run_elevated_batch(&batch, &report)? {
                return Ok(ExitCode::FAILURE);
            }
            Ok(())
        }
        Some(Command::Setup {
            command: None,
            registry,
            no_tools,
        }) => {
            // First: they come even where npm, which the bridge needs, is missing.
            let machine = proofkin::brought_tools::missing::Machine::here();
            proofkin::setup::bring_tools(&machine, !no_tools, |line| println!("{line}")).await;
            let script = proofkin::setup::install_bridge(registry.as_deref())?;
            println!("bridge installed: {}", script.display());
            println!(
                "claude and codex providers are ready; sign a profile in with: proofkin auth login claude --profile <name>"
            );
            Ok(())
        }
        Some(Command::Doctor { bridge, profile }) => {
            if !proofkin::setup::doctor(&bridge.path(), profile.as_deref()).await? {
                std::process::exit(1);
            }
            Ok(())
        }
        Some(Command::Start {
            profile,
            repo,
            name,
            checks,
        }) => {
            // A work repository it links is cloned only on a managed machine (#2311).
            device::find_out(&Profile::open(&profile.name)?).await;
            let args = proofkin::start::StartArgs { repo, name, checks };
            proofkin::start::run(&profile.name, args).await
        }
        Some(Command::Audit {
            profile,
            search,
            json,
            export,
            header,
        }) => run_audit(
            &profile.name,
            &search,
            json,
            export.as_deref(),
            header.as_deref(),
        ),
        Some(Command::Worktrees {
            profile,
            clean,
            dry_run,
        }) => run_worktrees(&profile.name, clean, dry_run).await,
        Some(Command::TaskChecks {
            agent_version,
            dir,
            checks,
            deps,
            offers,
            runs_file,
            run_timeout,
        }) => {
            if let Some(refusal) = proofkin::checks_mcp::version_refusal(agent_version.as_deref()) {
                eprintln!("{refusal}");
                return Ok(ExitCode::from(2));
            }
            // A check it can't serve is left out, and the tool says so, rather than the task's
            // model getting no tool at all (#3052).
            let (checks, left_out) = proofkin::shares::servable_checks(&checks);
            for note in &left_out {
                eprintln!("task-checks left out {note}");
            }
            let run_timeout = run_timeout.map(std::time::Duration::from_secs);
            proofkin::checks_mcp::serve(dir, checks, left_out, deps, offers, runs_file, run_timeout)
                .await
        }
        None => {
            let ended = run_agent(cli.run).await;
            let watched = proofkin::upgrade::watch_restart().await;
            tokio::task::spawn_blocking(proofkin::gh_auth::finish_before_exit).await?;
            let ended = ended?;
            watched?;
            return Ok(ended);
        }
    }?;
    Ok(ExitCode::SUCCESS)
}

/// Asks `question` on the terminal: whether the owner answered yes. `yes` answers for them;
/// without a terminal to ask on, nothing goes ahead.
fn confirmed(yes: bool, question: &str) -> Result<bool> {
    use std::io::Write;
    if yes {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        bail!("nothing was created: there is no terminal to ask on; add --yes to confirm");
    }
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

/// Asks `question` on the terminal and returns the answer, trimmed.
fn answer_to(question: &str) -> Result<String> {
    use std::io::Write;
    print!("{question} ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(answer.trim().to_owned())
}

fn read_input(file: &std::path::Path) -> Result<String> {
    if file.as_os_str() == "-" {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)?;
        Ok(text)
    } else {
        std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))
    }
}

/// `--set NAME=VALUE` playbook values.
fn set_vars(set: &[String]) -> Result<std::collections::BTreeMap<String, String>> {
    let mut vars = std::collections::BTreeMap::new();
    for pair in set {
        let (k, v) = pair
            .split_once('=')
            .with_context(|| format!("--set {pair:?} must look like NAME=VALUE"))?;
        vars.insert(k.trim().to_owned(), v.to_owned());
    }
    Ok(vars)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_definition_is_valid() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }

    /// #2268: `proofkin setup` still installs the bridge, and `proofkin setup work-drive` is a
    /// command of its own that takes none of the bridge's options, nor --to with a VHDX's.
    #[test]
    fn setup_installs_the_bridge_or_sets_up_a_work_drive() {
        let parse = |args: &[&str]| Cli::try_parse_from(["proofkin", "setup"].iter().chain(args));
        let bridge = parse(&["--registry", "https://npm.example.com"]).unwrap();
        assert!(matches!(
            bridge.command,
            Some(Command::Setup {
                command: None,
                registry: Some(_),
                no_tools: false,
            })
        ));
        let without = parse(&["--no-tools"]).unwrap();
        assert!(matches!(
            without.command,
            Some(Command::Setup {
                command: None,
                no_tools: true,
                ..
            })
        ));
        let drive = parse(&["work-drive", "--profile", "w", "--dry-run", "--size", "60"]).unwrap();
        assert!(matches!(
            drive.command,
            Some(Command::Setup {
                command: Some(SetupCommand::WorkDrive {
                    dry_run: true,
                    size: Some(60),
                    to: None,
                    ..
                }),
                registry: None,
                no_tools: false,
            })
        ));
        assert!(parse(&["--registry", "r", "work-drive", "--profile", "w"]).is_err());
        assert!(
            parse(&[
                "work-drive",
                "--profile",
                "w",
                "--to",
                "E:\\p",
                "--size",
                "60"
            ])
            .is_err()
        );
        assert!(
            parse(&["work-drive", "--dry-run"]).is_err(),
            "it needs a profile"
        );
    }

    #[test]
    fn upgrade_accepts_an_optional_version_and_update_alias() {
        for flag in ["--upgrade", "--update"] {
            let latest = Cli::try_parse_from(["proofkin", flag]).unwrap();
            assert!(matches!(latest.upgrade, Some(None)));
            for version in ["0.32.1", "v0.32.1"] {
                let named = Cli::try_parse_from(["proofkin", flag, version]).unwrap();
                assert_eq!(named.upgrade.flatten().unwrap().to_string(), "0.32.1");
            }
        }
    }

    #[test]
    fn upgrade_rejects_subcommands_and_agent_flags() {
        for args in [
            &["--upgrade", "doctor"][..],
            &["doctor", "--upgrade"],
            &["--upgrade", "0.32.1", "doctor"],
            &["--upgrade", "--name", "boss"],
            &["--profile", "boss", "--upgrade"],
            &["--upgrade", "--ui"],
            &["--bridge", "some-bridge", "--upgrade"],
            &["--upgrade", "--update"],
            &["--upgrade-unattested"],
            &["--upgrade-unattested", "0.32.1", "doctor"],
            &["--upgrade-unattested", "0.32.1", "--name", "boss"],
            &["--upgrade", "--upgrade-unattested", "0.32.1"],
        ] {
            let args = [&["proofkin"], args].concat();
            assert!(Cli::try_parse_from(args).is_err());
        }
    }
}
